use super::*;
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Cursor, Read as _, Write as _};
use zip::{ZipWriter, write::SimpleFileOptions};

struct Example {
    dir: tempfile::TempDir,
    commit: String,
    signer: Ed25519KeyPair,
}

impl Example {
    fn new(env: &str) -> Self {
        let dir = tempfile::tempdir().expect("folder");
        let repo = Repository::init(dir.path()).expect("repo");
        let signer = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).expect("test signer");
        let profile = serde_json::json!({"project":"weather","environment":env,"android":"test.weather","ios":"test.weather","ios_build_key":STANDARD.encode(signer.public_key().as_ref())});
        fs::create_dir_all(dir.path().join(".horizon/test-builds")).expect("outputs");
        fs::write(dir.path().join(POLICY), profile.to_string()).expect("policy");
        let mut index = repo.index().expect("index");
        index.add_path(Path::new(POLICY)).expect("stage");
        let tree = repo.find_tree(index.write_tree().expect("id")).expect("tree");
        let who = git2::Signature::now("test", "test@example.org").expect("identity");
        let commit = repo
            .commit(Some("HEAD"), &who, &who, "profile", &tree, &[])
            .expect("commit")
            .to_string();
        Self { dir, commit, signer }
    }
    fn put(&self, file: &str, data: &[u8]) {
        fs::write(self.dir.path().join(".horizon/test-builds").join(file), data).expect("fixture");
    }
    fn open(&self, p: Platform) -> Result<CheckedBuild, BuildError> {
        CheckedBuild::open(self.dir.path(), p)
    }

    fn android(&self, kind: Package, rev: &str, env: &str) -> Vec<u8> {
        let marker = serde_json::json!({"environment":env,"identifier":"test.weather","revision":rev}).to_string();
        let data = if kind == Package::Apk {
            archive_of(&[
                ("AndroidManifest.xml", b"manifest"),
                ("classes.dex", b"dex"),
                ("assets/horizon-test.json", marker.as_bytes()),
            ])
        } else {
            archive_of(&[
                ("BundleConfig.pb", b"bundle"),
                ("base/manifest/AndroidManifest.xml", b"manifest"),
                ("base/dex/classes.dex", b"dex"),
                ("base/assets/horizon-test.json", marker.as_bytes()),
            ])
        };
        self.put(kind.file_name(), &data);
        data
    }

    fn ios(&self, platform: &str, code_resources: bool) {
        let meta = format!(
            r#"<plist version="1.0"><dict>
        <key>CFBundleSupportedPlatforms</key><array><string>{platform}</string></array>
        <key>DTPlatformName</key><string>iphoneos</string>
        <key>CFBundlePackageType</key><string>APPL</string>
        <key>CFBundleIdentifier</key><string>test.weather</string>
        <key>HorizonTestRevision</key><string>{}</string>
        <key>HorizonTestEnvironment</key><string>staging</string>
        <key>CFBundleExecutable</key><string>Weather</string></dict></plist>"#,
            self.commit
        );
        let mut files = vec![
            ("Payload/Weather.app/Info.plist", meta.as_bytes()),
            ("Payload/Weather.app/Weather", b"executable".as_slice()),
        ];
        if code_resources {
            files.push(("Payload/Weather.app/_CodeSignature/CodeResources", b"resource list"));
        }
        let data = archive_of(&files);
        self.put("app.ipa", &data);
        let digest = files::hex(&Sha256::digest(&data));
        let receipt = format!(
            "horizon-ios-device-v1\nweather\ntest.weather\nstaging\n{}\n{digest}\n",
            self.commit
        );
        self.put("app.ipa.sig", self.signer.sign(receipt.as_bytes()).as_ref());
    }
}

fn archive_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        zip.start_file(*name, SimpleFileOptions::default()).expect("entry");
        zip.write_all(data).expect("contents");
    }
    zip.finish().expect("archive").into_inner()
}

pub(super) fn apk_project() -> (tempfile::TempDir, Build) {
    let example = Example::new("test");
    example.android(Package::Apk, &example.commit, "test");
    let build = example.open(Platform::Android).expect("fixture");
    (example.dir, build.info().clone())
}

#[test]
fn android_checks_the_embedded_environment_revision_and_exact_bytes() {
    let app = Example::new("staging");
    assert_eq!(app.open(Platform::Android).err(), Some(BuildError::MissingBuild));
    let bytes = app.android(Package::Apk, &app.commit, "staging");
    let selected = app.open(Platform::Android).expect("matches");
    assert_eq!(selected.info().sha256, files::hex(&Sha256::digest(&bytes)));
    app.android(Package::Apk, "old", "staging");
    assert_eq!(app.open(Platform::Android).err(), Some(BuildError::Mismatch));
    let mut actual = Vec::new();
    selected.into_file().read_to_end(&mut actual).expect("saved bytes");
    assert_eq!(actual, bytes);
    app.android(Package::Apk, &app.commit, "production");
    assert_eq!(app.open(Platform::Android).err(), Some(BuildError::Mismatch));
    app.android(Package::Aab, &app.commit, "staging");
    assert_eq!(app.open(Platform::Android).err(), Some(BuildError::MissingBuild));
}

#[test]
fn bundle_requires_a_committed_test_profile_and_never_uses_an_untracked_edit() {
    let app = Example::new("test");
    app.android(Package::Aab, &app.commit, "test");
    fs::write(app.dir.path().join(POLICY), "{}").expect("edit");
    assert_eq!(
        app.open(Platform::Android).expect("bundle").info().package,
        Package::Aab
    );
    let live = Example::new("production");
    assert_eq!(live.open(Platform::Android).err(), Some(BuildError::NoProfile));
}

#[test]
fn ios_needs_device_metadata_and_an_attestation_for_exactly_this_package() {
    let app = Example::new("staging");
    app.ios("iPhoneSimulator", true);
    assert_eq!(app.open(Platform::Ios).err(), Some(BuildError::InvalidPackage));
    app.ios("iPhoneOS", false);
    assert_eq!(app.open(Platform::Ios).err(), Some(BuildError::InvalidPackage));
    app.ios("iPhoneOS", true);
    assert_eq!(app.open(Platform::Ios).expect("attested").info().package, Package::Ipa);
    app.put("app.ipa.sig", &[0; 64]);
    assert_eq!(app.open(Platform::Ios).err(), Some(BuildError::Unverified));
    app.ios("iPhoneOS", true);
    app.put("app.ipa", b"substitution");
    assert_eq!(app.open(Platform::Ios).err(), Some(BuildError::Unverified));
}

#[test]
fn never_follows_a_link_or_reads_from_an_archive_with_a_parent_entry() {
    let app = Example::new("test");
    let zip = archive_of(&[("../outside", b"data")]);
    app.put("app.apk", &zip);
    assert_eq!(app.open(Platform::Android).err(), Some(BuildError::InvalidPackage));
    let path = app.dir.path().join(".horizon/test-builds/app.apk");
    fs::remove_file(&path).expect("fixture");
    std::os::unix::fs::symlink(app.dir.path().join(POLICY), path).expect("link");
    assert_eq!(app.open(Platform::Android).err(), Some(BuildError::InvalidFile));
}
