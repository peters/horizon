//! Real Secret Service regression, exclusively on the script's disposable bus.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::*;

struct Daemon(Child);

impl Daemon {
    fn start(root: &Path) -> Self {
        Self::start_with_mode(root, true)
    }

    fn start_locked(root: &Path) -> Self {
        Self::start_with_mode(root, false)
    }

    fn start_with_mode(root: &Path, unlock_on_start: bool) -> Self {
        let log = std::fs::File::create(root.join("daemon.log")).unwrap();
        let mut command = Command::new("gnome-keyring-daemon");
        command.arg("--foreground");
        if unlock_on_start {
            command.arg("--unlock");
        }
        command
            .arg("--components=secrets")
            .arg(format!("--control-directory={}", root.join("control").display()))
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        if unlock_on_start {
            command.stdin(Stdio::piped());
        } else {
            command.stdin(Stdio::null());
        }
        let mut child = command.spawn().unwrap();
        if unlock_on_start {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"synthetic-fixture-password")
                .unwrap();
        }
        let mut daemon = Self(child);
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(daemon.0.try_wait().unwrap().is_none(), "private keyring exited");
            let output = Command::new("gdbus")
                .args([
                    "call",
                    "--session",
                    "--dest",
                    "org.freedesktop.DBus",
                    "--object-path",
                    "/org/freedesktop/DBus",
                    "--method",
                    "org.freedesktop.DBus.GetConnectionUnixProcessID",
                    "org.freedesktop.secrets",
                ])
                .output()
                .unwrap();
            if output.status.success()
                && String::from_utf8_lossy(&output.stdout).trim() == format!("(uint32 {},)", daemon.0.id())
            {
                return daemon;
            }
            assert!(
                Instant::now() < deadline,
                "private keyring did not acquire the bus name"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let output = Command::new("gdbus")
                .args([
                    "call",
                    "--session",
                    "--dest",
                    "org.freedesktop.DBus",
                    "--object-path",
                    "/org/freedesktop/DBus",
                    "--method",
                    "org.freedesktop.DBus.NameHasOwner",
                    "org.freedesktop.secrets",
                ])
                .output();
            if let Ok(output) = output
                && output.status.success()
                && String::from_utf8_lossy(&output.stdout).trim() == "(false,)"
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn fixture_root() -> PathBuf {
    let root = PathBuf::from(std::env::var_os("HORIZON_CREDENTIAL_TEST_ROOT").expect("private fixture required"));
    assert!(root.is_absolute());
    assert!(
        root.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("horizon-browser-keyring.")
    );
    assert_eq!(
        std::env::var_os("XDG_DATA_HOME"),
        Some(root.join("data").into_os_string())
    );
    assert_eq!(
        std::env::var_os("XDG_RUNTIME_DIR"),
        Some(root.join("runtime").into_os_string())
    );
    assert_eq!(
        std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(),
        std::env::var("HORIZON_CREDENTIAL_TEST_BUS").unwrap()
    );
    root
}

#[test]
#[ignore = "requires scripts/browser-smoke/credentials.sh private Secret Service fixture"]
fn credentials_survive_secret_service_restart() {
    let root = fixture_root();
    let daemon = Daemon::start(&root);
    let profile = basic_profile(CredentialStoreKind::OsKeychain, CredentialStoreKind::OsKeychain);
    let user = CredentialReference::from("user");
    let key = CredentialReference::from("key");
    let user_locator = CredentialLocator::new(&profile.endpoint, &user, &profile.credential_bindings[&user]);
    let key_locator = CredentialLocator::new(&profile.endpoint, &key, &profile.credential_bindings[&key]);
    let mut store = KeyringCredentialStore::open().unwrap();
    let mut workbench = CredentialWorkbench::spawn_platform();
    wait_until(&mut workbench, |w| w.keychain_state() == &KeychainState::Available);
    for (reference, value) in [
        (&user, b"synthetic-user".as_slice()),
        (&key, b"synthetic-key".as_slice()),
    ] {
        workbench.store_in_keychain("grid", &profile, reference, value).unwrap();
    }
    wait_until(&mut workbench, |w| !w.is_busy());
    assert!(workbench.take_notices().iter().all(|notice| notice.error.is_none()));
    assert!(store.contains(&user_locator).unwrap());
    assert!(store.contains(&key_locator).unwrap());

    drop(daemon);
    let restarted = Daemon::start(&root);
    let mut capture = Capture(Vec::new());
    store
        .with_secret(&user_locator, &mut capture)
        .expect("read through the retained adapter after restart");
    assert_eq!(capture.0, b"synthetic-user");
    store
        .put(&key_locator, b"synthetic-replacement")
        .expect("save through the retained adapter after restart");
    store.with_secret(&key_locator, &mut capture).unwrap();
    assert_eq!(capture.0, b"synthetic-replacement");
    workbench
        .store_in_keychain("grid", &profile, &user, b"synthetic-replacement-user")
        .unwrap();
    wait_until(&mut workbench, |w| !w.is_busy());
    let notices = workbench.take_notices();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].error.is_none(), "{notices:?}");
    assert!(
        workbench
            .readiness(&profile)
            .iter()
            .all(|row| row.state == CredentialState::Present)
    );
    store.with_secret(&user_locator, &mut capture).unwrap();
    assert_eq!(capture.0, b"synthetic-replacement-user");
    store.delete(&user_locator).unwrap();
    store.delete(&key_locator).unwrap();
    assert!(!store.contains(&user_locator).unwrap());
    assert!(!store.contains(&key_locator).unwrap());
    wait_until(&mut workbench, |w| !w.is_busy());
    drop(workbench);
    drop(store);
    drop(restarted);
}

#[test]
#[ignore = "requires scripts/browser-smoke/credentials.sh private Secret Service fixture"]
fn locked_and_ambiguous_credentials_fail_without_unlocking() {
    use super::super::keyring_store::KEYRING_SERVICE;
    use secret_service::{EncryptionType, blocking::SecretService};
    use std::collections::HashMap;

    let root = fixture_root();
    let _daemon = Daemon::start(&root);
    let profile = basic_profile(CredentialStoreKind::OsKeychain, CredentialStoreKind::OsKeychain);
    let locator = locator(&profile, "user");
    let user = format!("{}|{}", locator.origin, locator.slot.as_deref().unwrap());
    let mut store = KeyringCredentialStore::open().unwrap();
    let mut capture = Capture(b"unchanged".to_vec());
    assert_eq!(
        store.with_secret(&locator, &mut capture),
        Err(RemoteCredentialError::Missing)
    );
    store.put(&locator, b"synthetic-original").unwrap();
    store.with_secret(&locator, &mut capture).unwrap();
    assert_eq!(capture.0, b"synthetic-original");

    let service = SecretService::connect(EncryptionType::Dh).unwrap();
    let second = service.get_collection_by_alias("session").unwrap();
    let duplicate = second
        .create_item(
            "Synthetic duplicate",
            HashMap::from([("service", KEYRING_SERVICE), ("username", user.as_str())]),
            b"synthetic-duplicate",
            false,
            "text/plain",
        )
        .unwrap();
    capture.0 = b"unchanged".to_vec();
    assert_eq!(
        store.with_secret(&locator, &mut capture),
        Err(RemoteCredentialError::Platform { kind: "ambiguous" })
    );
    assert_eq!(capture.0, b"unchanged");

    let login = service.get_default_collection().unwrap();
    login.lock().unwrap();
    assert_eq!(
        store.with_secret(&locator, &mut capture),
        Err(RemoteCredentialError::Locked)
    );
    assert!(login.is_locked().unwrap(), "mixed matches must remain locked");
    assert_eq!(capture.0, b"unchanged");
    duplicate.delete().unwrap();
    assert_eq!(
        store.with_secret(&locator, &mut capture),
        Err(RemoteCredentialError::Locked)
    );
    assert!(login.is_locked().unwrap());
    assert_eq!(capture.0, b"unchanged");
}

#[test]
#[ignore = "requires scripts/browser-smoke/credentials.sh private Secret Service fixture"]
fn daemon_restart_relocked_updates_readiness_via_name_owner_changed() {
    use browserctl_core::remote::RemoteBrowserConfig;
    use std::collections::BTreeMap;

    let root = fixture_root();
    let daemon = Daemon::start(&root);
    let mut profile = basic_profile(CredentialStoreKind::OsKeychain, CredentialStoreKind::Session);
    let user = CredentialReference::from("user");
    profile.credential_bindings.get_mut(&user).unwrap().slot = Some("relock-user".to_string());
    let remote = RemoteBrowserConfig {
        providers: BTreeMap::from([("grid".to_string(), profile.clone())]),
        targets: BTreeMap::new(),
    };
    let mut workbench = CredentialWorkbench::spawn_platform();
    workbench.track_remote_config(&remote);
    wait_until(&mut workbench, |w| w.keychain_state() == &KeychainState::Available);
    workbench
        .store_in_keychain("grid", &profile, &user, b"synthetic-user")
        .unwrap();
    wait_until(&mut workbench, |w| {
        w.readiness(&profile)[0].state == CredentialState::Present
    });
    assert!(!workbench.is_store_locked());

    // Kill the unlocked daemon and start a fresh locked daemon on the same private bus.
    // NameOwnerChanged on org.freedesktop.secrets must flip readiness to Locked
    // without calling revalidate_on_next_read() and without any allocation attempt.
    drop(daemon);
    let locked_daemon = Daemon::start_locked(&root);
    wait_until(&mut workbench, |w| {
        w.readiness(&profile)[0].state == CredentialState::Locked
    });
    assert!(workbench.is_store_locked());
    assert_eq!(workbench.locked_collection(), Some("login"));
    wait_until(&mut workbench, |w| !w.is_busy());
    drop(workbench);
    drop(locked_daemon);
}

#[derive(Clone, Copy)]
enum MockPromptMode {
    Accept,
    Dismiss,
    HangUntilDismissed,
}

struct MockSecretService {
    locked: Arc<std::sync::atomic::AtomicBool>,
    unlock_sender: Arc<std::sync::Mutex<Option<String>>>,
    prompt_path: String,
}

#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl MockSecretService {
    fn read_alias(&self, name: &str) -> zbus::zvariant::OwnedObjectPath {
        let _ = &self.prompt_path;
        if name == "default" {
            zbus::zvariant::OwnedObjectPath::try_from("/org/freedesktop/secrets/collection/login").unwrap()
        } else {
            zbus::zvariant::OwnedObjectPath::try_from("/").unwrap()
        }
    }

    fn search_items(
        &self,
        attributes: std::collections::HashMap<String, String>,
    ) -> (
        Vec<zbus::zvariant::OwnedObjectPath>,
        Vec<zbus::zvariant::OwnedObjectPath>,
    ) {
        let _ = (&self.prompt_path, attributes);
        (Vec::new(), Vec::new())
    }

    fn unlock(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        objects: Vec<zbus::zvariant::ObjectPath<'_>>,
    ) -> (Vec<zbus::zvariant::OwnedObjectPath>, zbus::zvariant::OwnedObjectPath) {
        drop(objects);
        if let Some(sender) = header.sender() {
            *self.unlock_sender.lock().unwrap() = Some(sender.to_string());
        }
        drop(header);
        if !self.locked.load(std::sync::atomic::Ordering::SeqCst) {
            return (
                vec![zbus::zvariant::OwnedObjectPath::try_from("/org/freedesktop/secrets/collection/login").unwrap()],
                zbus::zvariant::OwnedObjectPath::try_from("/").unwrap(),
            );
        }
        (
            Vec::new(),
            zbus::zvariant::OwnedObjectPath::try_from(self.prompt_path.as_str()).unwrap(),
        )
    }
}

struct MockSecretCollection {
    locked: Arc<std::sync::atomic::AtomicBool>,
}

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl MockSecretCollection {
    #[zbus(property)]
    fn locked(&self) -> bool {
        self.locked.load(std::sync::atomic::Ordering::SeqCst)
    }
}

struct MockSecretPrompt {
    locked: Arc<std::sync::atomic::AtomicBool>,
    unlock_sender: Arc<std::sync::Mutex<Option<String>>>,
    mode: Arc<std::sync::Mutex<MockPromptMode>>,
    dismissed_called: Arc<std::sync::atomic::AtomicBool>,
    same_connection: Arc<std::sync::atomic::AtomicBool>,
}

#[zbus::interface(name = "org.freedesktop.Secret.Prompt")]
impl MockSecretPrompt {
    async fn prompt(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        window_id: &str,
    ) -> zbus::fdo::Result<()> {
        let _ = window_id;
        let expected = self.unlock_sender.lock().unwrap().clone();
        let actual = header.sender().map(ToString::to_string);
        drop(header);
        if expected.is_none() || expected != actual {
            return Err(zbus::fdo::Error::UnknownObject(
                "prompt object belongs to another D-Bus connection".into(),
            ));
        }
        self.same_connection.store(true, std::sync::atomic::Ordering::SeqCst);
        let mode = *self.mode.lock().unwrap();
        match mode {
            MockPromptMode::Accept => {
                self.locked.store(false, std::sync::atomic::Ordering::SeqCst);
                let unlocked = zbus::zvariant::OwnedValue::try_from(zbus::zvariant::Value::from(vec![
                    zbus::zvariant::OwnedObjectPath::try_from("/org/freedesktop/secrets/collection/login").unwrap(),
                ]))
                .unwrap();
                Self::completed(&emitter, false, unlocked).await?;
            }
            MockPromptMode::Dismiss => {
                let empty = zbus::zvariant::OwnedValue::try_from(zbus::zvariant::Value::from(Vec::<
                    zbus::zvariant::OwnedObjectPath,
                >::new()))
                .unwrap();
                Self::completed(&emitter, true, empty).await?;
            }
            MockPromptMode::HangUntilDismissed => {}
        }
        Ok(())
    }

    fn dismiss(&self) {
        self.dismissed_called.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    #[zbus(signal)]
    async fn completed(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        dismissed: bool,
        result: zbus::zvariant::OwnedValue,
    ) -> zbus::Result<()>;
}

#[test]
#[ignore = "requires scripts/browser-smoke/credentials.sh private Secret Service fixture"]
fn unlock_and_prompt_share_one_dbus_connection_for_accept_dismiss_and_timeout() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::super::secret_service_dbus::unlock_locked_collections_on;
    use crate::remote_browser_credential::UnlockOutcome;

    let _root = fixture_root();

    async_io::block_on(async {
        let locked = Arc::new(AtomicBool::new(true));
        let unlock_sender = Arc::new(std::sync::Mutex::new(None));
        let mode = Arc::new(std::sync::Mutex::new(MockPromptMode::Accept));
        let dismissed_called = Arc::new(AtomicBool::new(false));
        let same_connection = Arc::new(AtomicBool::new(false));
        let prompt_path = "/org/freedesktop/secrets/prompt/u1";

        let _server = zbus::connection::Builder::session()
            .unwrap()
            .name("org.freedesktop.secrets")
            .unwrap()
            .serve_at(
                "/org/freedesktop/secrets",
                MockSecretService {
                    locked: Arc::clone(&locked),
                    unlock_sender: Arc::clone(&unlock_sender),
                    prompt_path: prompt_path.into(),
                },
            )
            .unwrap()
            .serve_at(
                "/org/freedesktop/secrets/collection/login",
                MockSecretCollection {
                    locked: Arc::clone(&locked),
                },
            )
            .unwrap()
            .serve_at(
                prompt_path,
                MockSecretPrompt {
                    locked: Arc::clone(&locked),
                    unlock_sender: Arc::clone(&unlock_sender),
                    mode: Arc::clone(&mode),
                    dismissed_called: Arc::clone(&dismissed_called),
                    same_connection: Arc::clone(&same_connection),
                },
            )
            .unwrap()
            .build()
            .await
            .unwrap();

        let client = zbus::Connection::session().await.unwrap();

        // 1. Accept on the same D-Bus connection unlocks the login collection.
        let outcome = unlock_locked_collections_on(&client, Duration::from_secs(5)).await;
        assert!(
            same_connection.load(Ordering::SeqCst),
            "Unlock and Prompt must share one connection"
        );
        assert_eq!(
            outcome,
            UnlockOutcome::Unlocked {
                collection: Some("login".into()),
                already_unlocked: false,
            }
        );

        // 2. Calling unlock when already unlocked returns already_unlocked = true.
        let already = unlock_locked_collections_on(&client, Duration::from_secs(5)).await;
        assert_eq!(
            already,
            UnlockOutcome::Unlocked {
                collection: Some("login".into()),
                already_unlocked: true,
            }
        );

        // 3. Relock and dismiss the prompt.
        locked.store(true, Ordering::SeqCst);
        *mode.lock().unwrap() = MockPromptMode::Dismiss;
        let dismissed = unlock_locked_collections_on(&client, Duration::from_secs(5)).await;
        assert_eq!(
            dismissed,
            UnlockOutcome::Dismissed {
                collection: Some("login".into()),
            }
        );

        // 4. Timeout calls Prompt.Dismiss() on the same connection and returns TimedOut.
        *mode.lock().unwrap() = MockPromptMode::HangUntilDismissed;
        let timed_out = unlock_locked_collections_on(&client, Duration::from_millis(150)).await;
        assert_eq!(
            timed_out,
            UnlockOutcome::TimedOut {
                collection: Some("login".into()),
            }
        );
        assert!(
            dismissed_called.load(Ordering::SeqCst),
            "timeout must call Prompt.Dismiss() so the system dialog does not stay orphaned"
        );
    });
}
