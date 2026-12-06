//! Persistent profile identity and host membership for shared browser panels.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use browserctl_core::session::{SharedBrowserSession, SharedSessionGroup};

use super::{BackendKind, BrowserConfig, BrowserPanelState, BrowserStatus};
use crate::panel::{PanelKind, PanelOptions};

pub(super) type ProfileSession = SharedSessionGroup;

struct RegisteredSession {
    session: Weak<ProfileSession>,
    ever_shared: bool,
    /// The proxy that the browser of this profile runs behind. One browser
    /// process serves every page of the profile, so a page cannot join it
    /// with another route.
    egress: Option<browserctl_core::Egress>,
}

type Registry = Mutex<HashMap<PathBuf, RegisteredSession>>;

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

pub(super) fn has_shared_members(config: &BrowserConfig, group: &Arc<ProfileSession>) -> bool {
    registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&config.profile_dir(group.profile_id()))
        .is_some_and(|entry| entry.ever_shared && Weak::ptr_eq(&entry.session, &Arc::downgrade(group)))
}

impl BrowserPanelState {
    /// Whether this panel shares a persistent browser profile with another panel,
    /// preventing independent backend switching.
    #[must_use]
    pub fn is_shared_session(&self) -> bool {
        self.shared_session.as_ref().is_some_and(|session| {
            has_shared_members(&self.config, session) || session.profile_id() != self.panel_local_id
        })
    }

    /// Driver-less shared-session browser panel for tests that exercise
    /// shared-session guards without spawning a browser process.
    #[doc(hidden)]
    #[must_use]
    pub fn inert_shared_session(panel_local_id: &str, shared_profile_id: &str) -> Self {
        let mut state = Self::inert();
        state.panel_local_id = panel_local_id.to_string();
        state.status = BrowserStatus::Ready;
        state.shared_session = Some(Arc::new(new_group(state.config.backend, shared_profile_id)));
        state
    }
}

pub(super) fn acquire(
    config: &BrowserConfig,
    profile_id: &str,
) -> Result<Arc<ProfileSession>, super::route::RouteError> {
    let key = config.profile_dir(profile_id);
    let mut sessions = registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    sessions.retain(|_, entry| entry.session.strong_count() > 0);
    if let Some(entry) = sessions.get_mut(&key)
        && let Some(session) = entry.session.upgrade()
    {
        // One browser process serves every page of the profile, so a page
        // with another route would go out through the route of that browser.
        if entry.egress != config.egress {
            return Err(super::route::RouteError::SharedProfile);
        }
        // Closed siblings may still be shutting down after their host handles
        // disappear. Keep a shared profile on one backend for this lifetime.
        entry.ever_shared = true;
        return Ok(session);
    }
    let session = Arc::new(new_group(config.backend, profile_id));
    sessions.insert(
        key,
        RegisteredSession {
            session: Arc::downgrade(&session),
            ever_shared: false,
            egress: config.egress.clone(),
        },
    );
    Ok(session)
}

/// Give the only panel of a profile a new browser group behind the route of
/// `config`. The old group pinned the launch settings of its browser, proxy
/// included, so a browser behind another route cannot start in it. The panel
/// relaunch waits until the old browser is gone before the new group starts
/// one in the same profile.
///
/// # Errors
/// Another group holds the profile.
pub(super) fn renew(
    config: &BrowserConfig,
    group: &Arc<ProfileSession>,
) -> Result<Arc<ProfileSession>, super::route::RouteError> {
    let key = config.profile_dir(group.profile_id());
    let mut sessions = registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if sessions
        .get(&key)
        .is_some_and(|entry| entry.session.strong_count() > 0 && !Weak::ptr_eq(&entry.session, &Arc::downgrade(group)))
    {
        return Err(super::route::RouteError::SharedProfile);
    }
    let session = Arc::new(new_group(config.backend, group.profile_id()));
    sessions.insert(
        key,
        RegisteredSession {
            session: Arc::downgrade(&session),
            ever_shared: false,
            egress: config.egress.clone(),
        },
    );
    Ok(session)
}

fn new_group(backend: BackendKind, profile_id: &str) -> ProfileSession {
    if backend == BackendKind::FirefoxBidi {
        SharedSessionGroup::new_firefox(profile_id.to_string())
    } else {
        SharedSessionGroup::Chromium(SharedBrowserSession::new(profile_id.to_string()))
    }
}

impl BrowserPanelState {
    pub(super) fn capture_directory(&self, home: &crate::horizon_home::HorizonHome) -> PathBuf {
        let profile_id = self.shared_profile_id().unwrap_or(&self.panel_local_id);
        let mut directory = super::profile_dir_for_home(&self.config, home, profile_id);
        if profile_id != self.panel_local_id {
            directory = directory
                .join("panels")
                .join(browserctl_control::paths::safe_local_id(&self.panel_local_id));
        }
        directory.join("captures")
    }

    #[must_use]
    pub fn shared_profile_id(&self) -> Option<&str> {
        self.shared_session.as_ref().map(|session| session.profile_id())
    }

    #[must_use]
    pub fn can_duplicate(&self) -> bool {
        !self.is_remote()
            && matches!(self.backend(), BackendKind::ChromiumCdp | BackendKind::FirefoxBidi)
            && matches!(self.status, BrowserStatus::Ready)
            // A local profile shares one session group. A page of a browser host
            // shares one profile of that host instead, and the host limits the
            // pages of a profile.
            && (self.is_remote_host() || self.shared_session.is_some())
    }

    /// Construct a new page's launch options without copying profile files.
    ///
    /// # Errors
    /// The source must be a ready local Chromium or Firefox page, or a ready page
    /// of a browser host.
    pub fn duplicate_options(&self) -> crate::error::Result<PanelOptions> {
        if !self.can_duplicate() {
            return Err(crate::error::Error::State(
                "duplicate panel requires a ready local Chromium or Firefox panel, or a ready page of a browser host"
                    .into(),
            ));
        }
        Ok(PanelOptions {
            kind: PanelKind::Browser,
            command: self.url.clone().or_else(|| self.requested_url.clone()),
            browser_config: Some(self.config.clone()),
            // A page of a browser host comes back on that host and in that
            // profile: one profile is one sign-in, and the host serves up to
            // `MAX_PAGES` pages of it, `MAX_ACTOR_PAGES` for each actor.
            browser_host: self
                .remote_host_target()
                .map(|ssh_target| crate::runtime_state::BrowserHostState {
                    ssh_target: ssh_target.to_string(),
                    profile: self.remote_host_profile().map(str::to_string),
                }),
            browser_session_id: self.shared_profile_id().map(str::to_string),
            ..PanelOptions::default()
        })
    }
}

impl crate::board::Board {
    /// Open another page in the source panel's session and workspace.
    ///
    /// # Errors
    /// The source is absent, unsupported, or not ready, or creation fails.
    pub fn duplicate_browser_panel(
        &mut self,
        source: crate::panel::PanelId,
    ) -> crate::error::Result<crate::panel::PanelId> {
        let panel = self
            .panel(source)
            .ok_or_else(|| crate::error::Error::State("browser panel no longer exists".into()))?;
        let workspace = panel.workspace_id;
        let mut options = panel
            .browser()
            .ok_or_else(|| crate::error::Error::State("source is not a browser panel".into()))?
            .duplicate_options()?;
        options.size = Some(panel.layout.size);
        self.create_panel(options, workspace)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn panel(root: &std::path::Path, id: &str, profile: &str) -> BrowserPanelState {
        let mut state = BrowserPanelState::inert();
        state.config.profile_root = Some(root.to_path_buf());
        state.panel_local_id = id.to_string();
        state.shared_session = Some(acquire(&state.config, profile).expect("profile group"));
        state.status = BrowserStatus::Ready;
        state.url = Some("https://example.test/current".into());
        state
    }

    /// A page of a browser host, as the settings name it.
    fn host_panel(target: &str, profile: &str) -> BrowserPanelState {
        let backend =
            crate::browser::RemoteHostBackend::new(target, Some(profile.to_string())).expect("the host target");
        let mut state = BrowserPanelState::start_remote_host(
            "host-page",
            &BrowserConfig::default(),
            Some("https://example.test/current".to_string()),
            &backend,
        );
        state.status = BrowserStatus::Ready;
        state
    }

    #[test]
    fn a_page_of_a_browser_host_duplicates_onto_that_host_and_profile() {
        let source = host_panel("browser-vm", "signed-in");
        assert!(
            source.can_duplicate(),
            "a ready page of a browser host opens a second page"
        );
        let options = source.duplicate_options().expect("the duplicate options");
        let host = options.browser_host.expect("the host of the source page");
        assert_eq!(host.ssh_target, "browser-vm");
        assert_eq!(host.profile.as_deref(), Some("signed-in"));
        assert_eq!(
            options.browser_session_id, None,
            "a host panel holds no local shared profile"
        );
        assert_eq!(
            options.command.as_deref(),
            Some("https://example.test/current"),
            "the second page opens at the page of the source"
        );
        let mut source = source;
        source.stop();
    }

    #[test]
    fn a_page_of_a_browser_host_that_is_not_ready_does_not_duplicate() {
        let mut source = host_panel("browser-vm", "signed-in");
        source.status = BrowserStatus::Starting;
        assert!(!source.can_duplicate());
        assert!(source.duplicate_options().is_err());
        source.stop();
    }

    #[test]
    fn closing_original_preserves_shared_profile_until_last_panel_closes() {
        let root = tempfile::tempdir().expect("profiles");
        let mut source = panel(root.path(), "source", "source");
        let mut duplicate = panel(root.path(), "duplicate", "source");
        let profile = source.config.profile_dir("source");
        std::fs::create_dir_all(&profile).expect("profile");
        std::fs::write(profile.join("fixture"), "session").expect("fixture");
        assert!(source.close_permanently().wait(Duration::from_secs(2)));
        assert!(profile.join("fixture").exists());
        assert_eq!(duplicate.shared_profile_id(), Some("source"));
        assert!(duplicate.close_permanently().wait(Duration::from_secs(2)));
        assert!(!profile.exists());
    }

    #[test]
    fn pending_cleanup_keeps_the_registered_group_alive() {
        let root = tempfile::tempdir().expect("profiles");
        let config = BrowserConfig {
            profile_root: Some(root.path().to_path_buf()),
            ..BrowserConfig::default()
        };
        let group = acquire(&config, "source").expect("profile group");
        let weak = Arc::downgrade(&group);
        let signal = browserctl_core::session::BrowserShutdownSignal::completed().with_shared_profile_cleanup(group);
        let reacquired = acquire(&config, "source").expect("profile group");
        assert!(Arc::ptr_eq(
            &weak.upgrade().expect("cleanup retains group"),
            &reacquired
        ));
        drop(reacquired);
        drop(signal);
        assert!(weak.upgrade().is_none());
    }

    fn fintermac() -> crate::browser::route::PanelRoute {
        crate::browser::route::PanelRoute {
            name: "fintermac".into(),
            egress: browserctl_core::Egress::parse("socks5://127.0.0.1:1080").expect("proxy"),
        }
    }

    #[test]
    fn a_page_cannot_join_a_profile_browser_that_runs_behind_another_route() {
        let root = tempfile::tempdir().expect("profiles");
        let direct = BrowserConfig {
            profile_root: Some(root.path().to_path_buf()),
            ..BrowserConfig::default()
        };
        let mut routed = direct.clone();
        crate::browser::route::apply(&mut routed, Some(&fintermac())).expect("chromium applies a route");
        let group = acquire(&direct, "source").expect("profile group");
        let error = acquire(&routed, "source").expect_err("another route");
        assert_eq!(error.code(), "shared_profile");
        assert!(Arc::ptr_eq(&group, &acquire(&direct, "source").expect("same route")));
    }

    #[test]
    fn a_standalone_profile_switches_route_and_restarts_behind_it() {
        let root = tempfile::tempdir().expect("profiles");
        let mut source = panel(root.path(), "source", "source");
        let (completion, receiver) = std::sync::mpsc::channel();
        source.teardown_signal = Some(Box::new(browserctl_core::session::BrowserShutdownSignal::for_test(
            receiver,
        )));
        let direct_group = source.shared_session.clone().expect("standalone group");
        source.switch_route(Some(&fintermac())).expect("switch");
        assert_eq!(source.route_name(), Some("fintermac"));
        let routed_group = source.shared_session.clone().expect("renewed group");
        assert!(
            !Arc::ptr_eq(&direct_group, &routed_group),
            "the old group pinned the direct launch settings of its browser"
        );
        assert!(source.config.egress_managed);
        assert!(source.persisted_config_changed);
        assert!(
            source.pending_relaunch.is_some(),
            "the old browser stops before the new one starts"
        );
        // A duplicate copies the panel's config, so it joins the same browser.
        assert!(Arc::ptr_eq(
            &acquire(&source.config, "source").expect("same route"),
            &routed_group
        ));
        assert!(
            acquire(
                &BrowserConfig {
                    profile_root: Some(root.path().to_path_buf()),
                    ..BrowserConfig::default()
                },
                "source"
            )
            .is_err()
        );
        completion.send(()).expect("finish old driver");
    }

    #[test]
    fn a_shared_profile_keeps_its_route() {
        let root = tempfile::tempdir().expect("profiles");
        let mut source = panel(root.path(), "source", "source");
        let _sibling = panel(root.path(), "sibling", "source");
        let error = source.switch_route(Some(&fintermac())).expect_err("shared browser");
        assert_eq!(error.code(), "shared_profile");
        assert_eq!(source.route_name(), None);
        assert!(source.pending_relaunch.is_none());
    }

    #[test]
    fn standalone_profile_can_still_switch_backend() {
        let root = tempfile::tempdir().expect("profiles");
        let mut source = panel(root.path(), "source", "source");
        let (completion, receiver) = std::sync::mpsc::channel();
        source.teardown_signal = Some(Box::new(browserctl_core::session::BrowserShutdownSignal::for_test(
            receiver,
        )));
        source.switch_backend(BackendKind::FirefoxBidi);
        assert_eq!(source.backend(), BackendKind::FirefoxBidi);
        assert!(source.navigation_error.is_none());
        assert!(source.pending_relaunch.is_some());
        completion.send(()).expect("finish old driver");
    }

    #[test]
    fn closing_sibling_keeps_backend_fixed_through_pending_shutdown() {
        for backend in [BackendKind::ChromiumCdp, BackendKind::FirefoxBidi] {
            let root = tempfile::tempdir().expect("profiles");
            let mut source = BrowserPanelState::inert();
            source.config.profile_root = Some(root.path().to_path_buf());
            source.config.backend = backend;
            source.panel_local_id = "source".into();
            source.status = BrowserStatus::Ready;
            source.shared_session = Some(acquire(&source.config, "source").expect("source group"));
            assert!(!has_shared_members(
                &source.config,
                source.shared_session.as_ref().expect("standalone")
            ));
            let mut duplicate = BrowserPanelState::inert();
            duplicate.config = source.config.clone();
            duplicate.panel_local_id = "duplicate".into();
            duplicate.shared_session = Some(acquire(&duplicate.config, "source").expect("duplicate group"));
            let (completion, receiver) = std::sync::mpsc::channel();
            duplicate.teardown_signal = Some(Box::new(browserctl_core::session::BrowserShutdownSignal::for_test(
                receiver,
            )));
            let shutdown = duplicate.close_permanently();
            drop(duplicate);
            assert!(!shutdown.is_complete());
            let group = Arc::downgrade(source.shared_session.as_ref().expect("source group"));
            assert_eq!(
                Arc::strong_count(source.shared_session.as_ref().expect("sole panel")),
                1
            );
            let other = if backend == BackendKind::ChromiumCdp {
                BackendKind::FirefoxBidi
            } else {
                BackendKind::ChromiumCdp
            };
            source.switch_backend(other);
            assert_eq!(source.backend(), backend);
            assert!(source.navigation_error.is_some());
            assert!(Weak::ptr_eq(
                &Arc::downgrade(source.shared_session.as_ref().expect("unchanged group")),
                &group
            ));
            completion.send(()).expect("finish sibling");
            assert!(shutdown.wait(Duration::from_secs(2)));
            drop(shutdown);
            // Membership is sticky because an absent host handle alone does
            // not establish that every sibling has released the profile.
            source.switch_backend(other);
            assert_eq!(source.backend(), backend);
            drop(group);
            let profile = source.config.profile_dir("source");
            std::fs::create_dir_all(&profile).expect("profile");
            assert!(source.close_permanently().wait(Duration::from_secs(2)));
            assert!(!profile.exists());
        }
    }

    #[test]
    fn closing_duplicate_first_preserves_original_profile() {
        let root = tempfile::tempdir().expect("profiles");
        let mut source = panel(root.path(), "source", "source");
        let mut duplicate = panel(root.path(), "duplicate", "source");
        let profile = source.config.profile_dir("source");
        std::fs::create_dir_all(&profile).expect("profile");
        assert!(duplicate.close_permanently().wait(Duration::from_secs(2)));
        assert!(profile.exists());
        assert!(source.close_permanently().wait(Duration::from_secs(2)));
        assert!(!profile.exists());
    }

    #[test]
    fn duplicate_options_use_current_url_and_group_but_a_new_panel_identity() {
        let root = tempfile::tempdir().expect("profiles");
        let source = panel(root.path(), "duplicate", "original");
        let options = source.duplicate_options().expect("options");
        assert_eq!(options.command.as_deref(), Some("https://example.test/current"));
        assert_eq!(options.browser_session_id.as_deref(), Some("original"));
        assert!(options.local_id.is_none());
    }

    #[test]
    fn independent_panels_and_profile_roots_remain_isolated() {
        let root = tempfile::tempdir().expect("profiles");
        let left = panel(root.path(), "left", "left");
        let right = panel(root.path(), "right", "right");
        assert!(!Arc::ptr_eq(
            left.shared_session.as_ref().expect("left"),
            right.shared_session.as_ref().expect("right")
        ));
        let other = panel(&root.path().join("other"), "left", "left");
        assert!(!Arc::ptr_eq(
            left.shared_session.as_ref().expect("left"),
            other.shared_session.as_ref().expect("other")
        ));
    }

    #[test]
    fn unsupported_or_stopped_panels_cannot_duplicate() {
        let root = tempfile::tempdir().expect("profiles");
        let mut source = panel(root.path(), "source", "source");
        source.status = BrowserStatus::Stopped { code: None };
        assert!(source.duplicate_options().is_err());
        source.status = BrowserStatus::Ready;
        source.config.backend = BackendKind::SafariWebDriver;
        assert!(source.duplicate_options().is_err());
    }

    #[test]
    fn capture_exports_keep_panel_scoping_and_legacy_paths_with_shared_cleanup() {
        let root = tempfile::tempdir().expect("profiles");
        let home = crate::horizon_home::HorizonHome::from_root(root.path().join("home"));
        let mut original = panel(root.path(), "original", "original");
        let duplicate = panel(root.path(), "duplicate", "original");
        let profile = super::super::profile_dir_for_home(&original.config, &home, "original");
        let old_path = profile.join("captures");
        assert_eq!(original.capture_directory(&home), old_path);
        let shared_path = duplicate.capture_directory(&home);
        assert!(shared_path.starts_with(&profile));
        assert_ne!(shared_path, old_path);
        assert_eq!(shared_path.file_name().expect("capture name"), "captures");
        assert_eq!(
            shared_path.parent().expect("panel").file_name().expect("id"),
            browserctl_control::paths::safe_local_id("duplicate").as_str()
        );
        original.shared_session = None;
        original.config.backend = BackendKind::FirefoxBidi;
        assert_eq!(original.capture_directory(&home), old_path);
    }
}
