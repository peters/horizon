//! One local enrollment per desktop account. Only the owner can read the key.
//! Replace all devices and the identity together to avoid partial enrollments.
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{AtFlags, Mode, OFlags, mkdirat, open, openat, renameat, unlinkat};
use rustix::io::Errno;
use rustix::process::geteuid;
use rustls::pki_types::CertificateDer;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use super::super::socket::Identity;
use super::{DigestBytes, device_id, invalid};

pub(super) const MAX_DEVICES: usize = 16;
const LIMIT: usize = 8192;
const FILE: &str = "enabled";
const TEMP: &str = ".enrolling";

pub(super) struct Enrollment {
    pub control: bool,
    pub identity: Identity,
    pub devices: Vec<DigestBytes>,
}

impl Enrollment {
    pub fn new(control: bool) -> io::Result<Self> {
        Ok(Self {
            control,
            identity: Identity::generate()?,
            devices: Vec::new(),
        })
    }

    pub fn lookup(&self, hash: &DigestBytes) -> Option<String> {
        self.devices
            .iter()
            .find(|saved| bool::from(saved.ct_eq(hash)))
            .map(device_id)
    }

    pub fn add(&mut self, hash: DigestBytes) -> io::Result<()> {
        if self.devices.len() >= MAX_DEVICES
            || hash == [0; 32]
            || self.devices.iter().any(|saved| saved[..6] == hash[..6])
        {
            return Err(invalid());
        }
        self.devices.push(hash);
        Ok(())
    }

    fn encode(&self) -> io::Result<Zeroizing<Vec<u8>>> {
        let mut buf = Zeroizing::new(Vec::with_capacity(LIMIT));
        buf.extend_from_slice(b"HDP1");
        buf.push(u8::from(self.control));
        for part in [self.identity.certificate.as_ref(), self.identity.key.as_slice()] {
            let len = u16::try_from(part.len()).map_err(|_| invalid())?;
            buf.extend_from_slice(&len.to_be_bytes());
            buf.extend_from_slice(part);
        }
        buf.push(u8::try_from(self.devices.len()).map_err(|_| invalid())?);
        for hash in &self.devices {
            buf.extend_from_slice(hash);
        }
        if buf.len() > LIMIT {
            return Err(invalid());
        }
        Ok(buf)
    }

    fn decode(mut bytes: &[u8]) -> io::Result<Self> {
        fn part<'a>(input: &mut &'a [u8]) -> io::Result<&'a [u8]> {
            let mut size = [0; 2];
            input.read_exact(&mut size)?;
            let n = usize::from(u16::from_be_bytes(size));
            if n == 0 {
                return Err(invalid());
            }
            input.split_off(..n).ok_or_else(invalid)
        }
        bytes = bytes.strip_prefix(b"HDP1").ok_or_else(invalid)?;
        let control = match bytes.split_off_first() {
            Some(0) => false,
            Some(1) => true,
            _ => return Err(invalid()),
        };
        let certificate = CertificateDer::from(part(&mut bytes)?.to_vec());
        let key = Zeroizing::new(part(&mut bytes)?.to_vec());
        let mut result = Self {
            control,
            identity: Identity { certificate, key },
            devices: vec![],
        };
        let count = usize::from(*bytes.split_off_first().ok_or_else(invalid)?);
        if bytes.len() != count * 32 {
            return Err(invalid());
        }
        for hash in bytes.as_chunks::<32>().0 {
            result.add(*hash)?;
        }
        // Detect an invalid key pair even if the network is down or the port is busy.
        result.identity.server().map_err(|_| invalid())?;
        Ok(result)
    }
}

pub(super) struct Store {
    directory: File,
    _lock: File,
}

fn private(file: &File, directory: bool) -> io::Result<()> {
    let meta = file.metadata()?;
    let correct = if directory {
        meta.is_dir() && meta.mode() & 0o7777 == 0o700
    } else {
        meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o7777 == 0o600
    };
    if !correct || meta.uid() != geteuid().as_raw() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

impl Store {
    pub fn open(home: &Path) -> io::Result<Self> {
        if !home.is_absolute() {
            return Err(invalid());
        }
        let flags = OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let dir_flags = flags | OFlags::DIRECTORY | OFlags::RDONLY;
        let mut directory = File::from(open(home, dir_flags, Mode::empty())?);
        let meta = directory.metadata()?;
        if meta.uid() != geteuid().as_raw() || meta.mode() & 0o022 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        for component in [".horizon-desktop", "personal"] {
            match mkdirat(&directory, component, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(err) => return Err(err.into()),
            }
            directory = File::from(openat(&directory, component, dir_flags, Mode::empty())?);
            private(&directory, true)?;
        }
        let lock = File::from(openat(
            &directory,
            "lock",
            flags | OFlags::RDWR | OFlags::CREATE,
            Mode::RUSR | Mode::WUSR,
        )?);
        private(&lock, false)?;
        lock.try_lock().map_err(io::Error::from)?;
        let store = Self { directory, _lock: lock };
        store.unlink(TEMP)?;
        Ok(store)
    }

    pub fn read(&self) -> io::Result<Option<Enrollment>> {
        let flags = OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::NONBLOCK;
        let file = match openat(&self.directory, FILE, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        private(&file, false)?;
        let mut data = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
        file.take((LIMIT + 1) as u64).read_to_end(&mut data)?;
        if data.len() > LIMIT {
            return Err(invalid());
        }
        Enrollment::decode(&data).map(Some)
    }

    fn unlink(&self, name: &str) -> io::Result<()> {
        match unlinkat(&self.directory, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    pub fn remove(&self) -> io::Result<()> {
        self.unlink(FILE)?;
        self.directory.sync_all()
    }

    pub fn write(&self, enrollment: &Enrollment) -> io::Result<()> {
        let data = enrollment.encode()?;
        let flags = OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL;
        let mut file = File::from(openat(&self.directory, TEMP, flags, Mode::RUSR | Mode::WUSR)?);
        private(&file, false)?;
        file.write_all(&data)?;
        file.sync_all()?;
        renameat(&self.directory, TEMP, &self.directory, FILE)?;
        self.directory.sync_all()
    }
}
