//! A foreground viewer holds a grant beside the grants of the paired viewers.
//! No hub, persisted credentials, codec download or automatic retry.
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crypto_box::aead::{OsRng, rand_core::RngCore};
use horizon_sync_protocol::{DIRECT_DESKTOP_LEASE, DIRECT_DESKTOP_RENEW_INTERVAL, is_direct_desktop_ipv4};
use horizon_sync_protocol::{MAX_DEVICE_H264_FPS, MIN_DEVICE_FPS};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::{DirectDesktopHandle, DirectGrant, DirectWatcher, Outcome};
use crate::HorizonHome;
use crate::device::{DeviceEventWaker, DeviceFrame, DeviceInputCommand, DirectOffer, DirectViewer};
use crate::sync::{DeviceMirrorConfig, device_video::library::current_target_library};

type Sink = Arc<dyn Fn(u32, u32, Vec<u8>) -> bool + Send + Sync>;
type Connect = fn(DirectOffer, u32, Sink, DeviceEventWaker) -> DirectViewer;

/// Video settings of the Home that created this share. The viewer verifies
/// the pinned file on its worker. A missing decoder selects direct JPEG.
#[derive(Clone)]
pub struct LocalDirectVideo {
    max_fps: u32,
    decoder_path: Option<PathBuf>,
}

impl LocalDirectVideo {
    #[must_use]
    pub fn new(home: &HorizonHome, config: DeviceMirrorConfig) -> Self {
        Self {
            max_fps: config.max_fps.clamp(MIN_DEVICE_FPS, MAX_DEVICE_H264_FPS),
            decoder_path: if config.video_codec.allows_h264() {
                current_target_library().map(|entry| entry.install_path(home.root()))
            } else {
                None
            },
        }
    }
}

/// One explicit local watch. The panel must close this when the image leaves the screen.
pub struct LocalDirectDesktop(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    control: bool,
    worker: OnceLock<thread::Thread>,
    wake: DeviceEventWaker,
}

#[derive(Default)]
struct State {
    closed: bool,
    grant: Option<DirectGrant>,
    viewer: Option<DirectViewer>,
    frame: Option<Arc<DeviceFrame>>,
}

impl State {
    fn live(&self) -> Option<&DirectViewer> {
        let viewer = self.viewer.as_ref()?;
        let grant = self.grant.as_ref()?;
        // The helper can revoke before the management thread processes the wake.
        let live = grant.session.lock().grant(grant.id).is_some_and(|lease| lease.live());
        (live && !viewer.stopped()).then_some(viewer)
    }
}

impl LocalDirectDesktop {
    #[must_use]
    pub fn start(handle: DirectDesktopHandle, control: bool, video: LocalDirectVideo, wake: DeviceEventWaker) -> Self {
        Self::spawn(
            handle,
            control,
            video,
            wake,
            DirectViewer::connect,
            DIRECT_DESKTOP_RENEW_INTERVAL,
        )
    }

    fn spawn(
        handle: DirectDesktopHandle,
        control: bool,
        video: LocalDirectVideo,
        wake: DeviceEventWaker,
        connect: Connect,
        renew_interval: Duration,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            control,
            worker: OnceLock::new(),
            wake,
        });
        let worker = Arc::clone(&shared);
        if thread::Builder::new()
            .name("local-direct-desktop".into())
            .spawn(move || {
                worker.run(&handle, video, connect, renew_interval);
                worker.close();
            })
            .is_err()
        {
            shared.close();
        }
        Self(shared)
    }

    #[must_use]
    pub fn stopped(&self) -> bool {
        let state = self.0.lock();
        state.closed || (state.viewer.is_some() && state.live().is_none())
    }

    pub fn close(&self) {
        self.0.close();
    }

    #[must_use]
    pub fn latest_frame(&self) -> Option<Arc<DeviceFrame>> {
        let state = self.0.lock();
        state.live()?;
        state.frame.clone()
    }

    #[must_use]
    pub fn input(&self, command: DeviceInputCommand) -> bool {
        let state = self.0.lock();
        self.0.control && state.frame.is_some() && state.live().is_some_and(|viewer| viewer.send_input(command))
    }
}

impl Drop for LocalDirectDesktop {
    fn drop(&mut self) {
        self.close();
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn close(&self) {
        let old = {
            let mut state = self.lock();
            if state.closed {
                return;
            }
            std::mem::replace(
                &mut *state,
                State {
                    closed: true,
                    ..Default::default()
                },
            )
        };
        // Closing the viewer or releasing the grant can wake callbacks. Do this outside the lock.
        if let Some(viewer) = old.viewer {
            viewer.close();
        }
        drop(old.grant);
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
        (self.wake)();
    }

    fn publish(&self, width: u32, height: u32, rgba: Vec<u8>) -> bool {
        let mut state = self.lock();
        if state.live().is_none() {
            return false;
        }
        let seq = state.frame.as_ref().map_or(1, |frame| frame.seq.saturating_add(1));
        let Some(frame) = DeviceFrame::new(width, height, rgba, seq) else {
            return false;
        };
        state.frame = Some(Arc::new(frame));
        drop(state);
        (self.wake)();
        true
    }

    fn run(
        self: &Arc<Self>,
        handle: &DirectDesktopHandle,
        mut video: LocalDirectVideo,
        connect: Connect,
        interval: Duration,
    ) {
        let worker = self.worker.get_or_init(thread::current).clone();
        let signal: DeviceEventWaker = Arc::new(move || worker.unpark());
        let mut proof = Zeroizing::new([0; 32]);
        if OsRng.try_fill_bytes(&mut proof[..]).is_err() {
            return;
        }
        let digest = Sha256::digest(&proof[..]);
        let mut started = Instant::now();
        {
            let mut state = self.lock();
            if state.closed {
                return;
            }
            state.grant = handle.open(&digest, self.control, DirectWatcher::Here, Arc::clone(&signal));
        }
        let mut pending = None;
        loop {
            let mut state = self.lock();
            let Some(grant) = state.grant.as_ref() else {
                return;
            };
            let now = Instant::now();
            if now >= started + DIRECT_DESKTOP_LEASE || state.viewer.as_ref().is_some_and(DirectViewer::stopped) {
                return;
            }
            if let Some(reply) = grant.take_reply() {
                match reply.outcome() {
                    Outcome::Ready if state.viewer.is_none() && reply.control == self.control => {
                        let (Ok(ipv4), Ok(certificate_sha256)) =
                            (reply.ipv4.parse(), reply.certificate_sha256.try_into())
                        else {
                            return;
                        };
                        if !is_direct_desktop_ipv4(ipv4) {
                            return;
                        }
                        let offer = DirectOffer {
                            ipv4,
                            certificate_sha256,
                            control: self.control,
                            decoder_path: video.decoder_path.take(),
                            proof: std::mem::take(&mut proof),
                            deadline: started + DIRECT_DESKTOP_LEASE,
                        };
                        let weak = Arc::downgrade(self);
                        let sink: Sink =
                            Arc::new(move |w, h, bytes| weak.upgrade().is_some_and(|s| s.publish(w, h, bytes)));
                        state.viewer = Some(connect(offer, video.max_fps, sink, Arc::clone(&signal)));
                    }
                    Outcome::Renewed => {
                        let (Some(sent), Some(viewer)) = (pending.take(), state.viewer.as_ref()) else {
                            return;
                        };
                        started = sent;
                        viewer.set_deadline(started + DIRECT_DESKTOP_LEASE);
                    }
                    _ => return,
                }
                continue;
            }
            if state.viewer.is_some() && pending.is_none() && now >= started + interval {
                if !grant.renew() {
                    return;
                }
                pending = Some(now);
            }
            let wait = if state.viewer.is_some() && pending.is_none() {
                interval
            } else {
                DIRECT_DESKTOP_LEASE
            };
            drop(state);
            thread::park_timeout((started + wait).saturating_duration_since(Instant::now()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::DirectDesktop;
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;

    fn fake(offer: DirectOffer, rate: u32, _frame: Sink, _wake: DeviceEventWaker) -> DirectViewer {
        let DirectOffer {
            decoder_path,
            certificate_sha256,
            control,
            ..
        } = offer;
        assert!(decoder_path.is_none());
        assert_eq!(certificate_sha256, [12; 32]);
        assert_eq!(rate, 23);
        DirectViewer::test_session(control)
    }

    #[test]
    fn sync_direct_desktop_local_video_uses_only_the_configured_home_and_codec() {
        let home = HorizonHome::from_root(PathBuf::from("isolated-home"));
        let mut settings = DeviceMirrorConfig {
            max_fps: 80,
            ..Default::default()
        };
        let video = LocalDirectVideo::new(&home, settings);
        assert_eq!(video.max_fps, 60);
        assert_eq!(
            video.decoder_path,
            current_target_library().map(|entry| entry.install_path(home.root()))
        );
        settings.video_codec = crate::sync::DeviceMirrorVideoCodec::Jpeg;
        settings.max_fps = 12;
        let jpeg = LocalDirectVideo::new(&home, settings);
        assert!(jpeg.decoder_path.is_none());
        assert_eq!(jpeg.max_fps, 12);
    }

    struct Fixture {
        owner: DirectDesktop,
        local: LocalDirectDesktop,
        peer: BufReader<UnixStream>,
        worker: thread::JoinHandle<()>,
    }

    impl Fixture {
        fn open(control: bool) -> Self {
            let (channel, mut peer) = UnixStream::pair().unwrap();
            let timeout = Duration::from_secs(3);
            peer.set_read_timeout(Some(timeout)).unwrap();
            let (tx, rx) = mpsc::channel();
            let (owner, worker) = DirectDesktop::test_channel(
                false,
                true,
                channel,
                Arc::new(move || {
                    let _ = tx.send(());
                }),
            );
            writeln!(peer, "READY direct-v1 control").unwrap();
            rx.recv_timeout(timeout).unwrap();
            let local = LocalDirectDesktop::spawn(
                owner.handle(),
                control,
                LocalDirectVideo {
                    max_fps: 23,
                    decoder_path: None,
                },
                Arc::new(|| {}),
                fake,
                Duration::from_millis(10),
            );
            let mut f = Self {
                owner,
                local,
                peer: BufReader::new(peer),
                worker,
            };
            let line = f.read();
            let mode = if control { "control" } else { "view" };
            let proof = line.strip_prefix(&format!("OPEN 1 {mode} ")).unwrap();
            assert_eq!(proof.len(), 64);
            assert!(proof.bytes().all(|b| b.is_ascii_hexdigit()));
            f
        }
        fn read(&mut self) -> String {
            let mut line = String::new();
            self.peer.read_line(&mut line).unwrap();
            line.trim_end().to_owned()
        }
        fn stop(self) {
            self.owner.close();
            self.worker.join().unwrap();
        }
    }

    #[test]
    fn sync_direct_desktop_local_watch_requires_picture_and_leaves_room_for_other_viewers() {
        for control in [true, false] {
            let mut f = Fixture::open(control);
            let device = DirectWatcher::Device("Laptop".into());
            let other = f.owner.handle().open(&[2; 32], false, device, Arc::new(|| {})).unwrap();
            assert_eq!(f.read(), format!("OPEN 2 view {}", "02".repeat(32)));
            let mode = if control { "control" } else { "view" };
            writeln!(f.peer.get_mut(), "OFFER 1 100.64.0.2 {mode} {}", "0c".repeat(32)).unwrap();
            assert_eq!(f.read(), "RENEW 1");
            assert!(f.owner.handle().watched_here());
            assert!(f.owner.viewers().is_empty(), "the other device waits for the helper");
            let input = || DeviceInputCommand::Text("sample".into());
            assert!(!f.local.input(input()));
            assert!(f.local.0.publish(2, 2, vec![255; 16]));
            assert_eq!(f.local.latest_frame().unwrap().seq, 1);
            assert_eq!(f.local.input(input()), control);
            writeln!(f.peer.get_mut(), "RENEWED 1").unwrap();
            assert_eq!(f.read(), "RENEW 1");
            f.local.close();
            assert!(f.local.stopped());
            assert!(f.local.latest_frame().is_none());
            assert!(!f.local.input(input()));
            assert!(!f.local.0.publish(2, 2, vec![255; 16]));
            assert_eq!(f.read(), "CLOSE 1");
            assert!(!f.owner.handle().watched_here());
            assert!(other.take_reply().is_none(), "the grant of the other device continues");
            f.stop();
        }
    }

    #[test]
    fn sync_direct_desktop_local_cancel_before_offer_drops_the_grant() {
        let mut f = Fixture::open(false);
        f.local.close();
        assert_eq!(f.read(), "CLOSE 1");
        assert!(f.local.latest_frame().is_none());
        f.stop();
    }
}
