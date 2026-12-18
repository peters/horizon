//! Persistent profile identity and host membership for shared browser panels.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use browserctl_core::session::{SharedBrowserSession, SharedSessionGroup};

use super::{BackendKind, BrowserConfig, BrowserPanelState, BrowserStatus};
use crate::panel::{PanelKind, PanelOptions};

/// Default persistent browser profile shared across local direct browser panels
/// and workspaces unless a panel opts into isolation or a network route.
pub const DEFAULT_BROWSER_PROFILE_ID: &str = "default";

/// Whether `profile_id` names a persistent browser profile whose on-disk
/// directory is preserved across panel close and Horizon session deletion.
#[must_use]
pub fn is_persistent_profile(profile_id: &str) -> bool {
    profile_id == DEFAULT_BROWSER_PROFILE_ID
}

/// Launch options that choose a local Chromium or Firefox panel's profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LocalBrowserSessionOptions<'a> {
    pub session_id: Option<&'a str>,
    pub isolated: bool,
    pub is_restore: bool,
}

/// Choose the local Chromium/Firefox profile identity for a panel launch.
pub(super) fn resolve_profile_id<'a>(
    config: &BrowserConfig,
    home: &crate::horizon_home::HorizonHome,
    panel_local_id: &'a str,
    options: LocalBrowserSessionOptions<'a>,
) -> &'a str {
    if let Some(session_id) = options.session_id {
        // Routed panels never claim a persistent profile: one browser process
        // serves one route, and persistent profiles stay on the direct network.
        if config.egress.is_some() && is_persistent_profile(session_id) {
            return panel_local_id;
        }
        return session_id;
    }
    if options.isolated || config.egress.is_some() {
        return panel_local_id;
    }
    if options.is_restore {
        // Legacy saved panels from before persistent default profiles may have
        // cookies on disk under their per-panel directory; keep that directory
        // if it exists so restore never strands existing sign-ins.
        let legacy_dir = super::profile_dir_for_home(config, home, panel_local_id);
        if legacy_dir.exists() {
            return panel_local_id;
        }
    }
    DEFAULT_BROWSER_PROFILE_ID
}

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

#[derive(Default)]
struct ClosingProfileState {
    groups: Vec<Arc<ProfileSession>>,
    guards: usize,
}

type ClosingRegistry = Mutex<HashMap<PathBuf, ClosingProfileState>>;

fn closing_registry() -> &'static ClosingRegistry {
    static CLOSING: OnceLock<ClosingRegistry> = OnceLock::new();
    CLOSING.get_or_init(Mutex::default)
}

/// RAII reservation held while the last panel on a persistent profile finishes
/// shutting down, so a newly opened panel on that profile defers via
/// `PendingRelaunch` instead of racing Chrome or Firefox profile locks.
#[derive(Debug)]
pub(crate) struct PersistentProfileShutdownGuard {
    key: PathBuf,
}

impl Drop for PersistentProfileShutdownGuard {
    fn drop(&mut self) {
        let mut closing = closing_registry()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = closing.get_mut(&self.key) {
            entry.guards = entry.guards.saturating_sub(1);
            entry.groups.retain(|group| !group.is_idle());
            if entry.guards == 0 && entry.groups.is_empty() {
                closing.remove(&self.key);
            }
        }
    }
}

/// Evict a retiring persistent-profile group from the active registry and track
/// its teardown until its browser process becomes idle. When `hold_guard` is
/// `true`, also returns an RAII guard for callers tracking external shutdown
/// signal completion.
pub(super) fn register_closing(
    config: &BrowserConfig,
    group: Arc<ProfileSession>,
    hold_guard: bool,
) -> Option<PersistentProfileShutdownGuard> {
    let key = config.profile_dir(group.profile_id());
    {
        let mut sessions = registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if sessions
            .get(&key)
            .is_some_and(|entry| Weak::ptr_eq(&entry.session, &Arc::downgrade(&group)))
        {
            sessions.remove(&key);
        }
    }
    let mut closing = closing_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = closing.entry(key.clone()).or_default();
    entry.groups.retain(|existing| !existing.is_idle());
    if !group.is_idle() {
        entry.groups.push(group);
    }
    let guard = hold_guard.then(|| {
        entry.guards += 1;
        PersistentProfileShutdownGuard { key: key.clone() }
    });
    if entry.guards == 0 && entry.groups.is_empty() {
        closing.remove(&key);
    }
    guard
}

/// Non-blocking check for whether the last panel on `profile_id` for
/// `config`'s engine is still shutting down its browser process.
pub(super) fn is_profile_closing(config: &BrowserConfig, profile_id: &str) -> bool {
    if !is_persistent_profile(profile_id) {
        return false;
    }
    let key = config.profile_dir(profile_id);
    let mut closing = closing_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(entry) = closing.get_mut(&key) else {
        return false;
    };
    entry.groups.retain(|group| !group.is_idle());
    let active = entry.guards > 0 || !entry.groups.is_empty();
    if !active {
        closing.remove(&key);
    }
    active
}

/// Non-blocking check for whether any engine inside `profile_dir` (the parent
/// profile directory without `<backend>`) has an in-flight persistent-profile
/// browser shutdown.
pub(in crate::browser) fn is_profile_dir_closing(profile_dir: &std::path::Path) -> bool {
    let mut closing = closing_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut any_active = false;
    closing.retain(|key, entry| {
        entry.groups.retain(|group| !group.is_idle());
        let active = entry.guards > 0 || !entry.groups.is_empty();
        if active && key.parent() == Some(profile_dir) {
            any_active = true;
        }
        active
    });
    any_active
}

pub(super) fn has_shared_members(config: &BrowserConfig, group: &Arc<ProfileSession>) -> bool {
    registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&config.profile_dir(group.profile_id()))
        .is_some_and(|entry| entry.ever_shared && Weak::ptr_eq(&entry.session, &Arc::downgrade(group)))
}

impl BrowserPanelState {
    /// Whether this panel shares a non-persistent browser profile with another
    /// panel, preventing independent backend or route switching.
    #[must_use]
    pub fn is_shared_session(&self) -> bool {
        self.shared_session.as_ref().is_some_and(|session| {
            !is_persistent_profile(session.profile_id())
                && (has_shared_members(&self.config, session) || session.profile_id() != self.panel_local_id)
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

    /// Permanently close this panel, removing its browser profile only when it
    /// is non-persistent and this was the last panel using it. Persistent
    /// profiles keep their on-disk state and guard against immediate-reopen
    /// profile lock races while the last browser process shuts down.
    ///
    /// The returned signal is what actually starts non-persistent profile
    /// deletion: it must be polled or waited on (see [`super::BrowserShutdownSignal`]).
    #[must_use = "profile cleanup only starts when the returned signal is polled or waited on"]
    pub(crate) fn close_permanently(&mut self) -> super::BrowserShutdownSignal {
        self.close_permanently_inner(false).0
    }

    /// Close this panel like [`Self::close_permanently`] and, for the last
    /// panel on a persistent profile with an unfinished teardown signal, return
    /// an RAII guard that keeps reopen deferred until the caller drops it on
    /// teardown completion.
    pub(crate) fn close_permanently_tracked(
        &mut self,
    ) -> (super::BrowserShutdownSignal, Option<PersistentProfileShutdownGuard>) {
        self.close_permanently_inner(true)
    }

    fn close_permanently_inner(
        &mut self,
        track_signal: bool,
    ) -> (super::BrowserShutdownSignal, Option<PersistentProfileShutdownGuard>) {
        self.request_shutdown();
        let profile_id = self.shared_profile_id().unwrap_or(&self.panel_local_id).to_string();
        let group = self.shared_session.take();
        let last_panel = group.as_ref().is_none_or(|group| Arc::strong_count(group) == 1);
        let signal = self
            .take_shutdown_signal()
            .unwrap_or_else(super::BrowserShutdownSignal::completed);
        if is_persistent_profile(&profile_id) {
            let guard = if last_panel {
                let hold_guard = track_signal && !signal.is_complete();
                group.and_then(|group| register_closing(&self.config, group, hold_guard))
            } else {
                None
            };
            return (signal, guard);
        }
        if !last_panel {
            return (signal, None);
        }
        let profile_dir =
            super::profile_dir_for_home(&self.config, &crate::horizon_home::HorizonHome::resolve(), &profile_id);
        let signal = signal.with_profile_cleanup(profile_dir);
        let signal = if let Some(group) = group {
            signal.with_shared_profile_cleanup(group)
        } else {
            signal
        };
        (signal, None)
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

    fn local_test_config(root: &std::path::Path) -> BrowserConfig {
        BrowserConfig {
            command: Some(root.join("missing-chrome").to_string_lossy().into_owned()),
            profile_root: Some(root.join("profiles")),
            ..BrowserConfig::default()
        }
    }

    #[test]
    fn browser_panels_in_different_workspaces_share_default_persistent_profile() {
        let root = tempfile::tempdir().expect("profiles");
        let config = local_test_config(root.path());
        let mut board = crate::Board::new();
        let ws_a = board.create_workspace("alpha");
        let ws_b = board.create_workspace("beta");

        let panel_a = board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Browser,
                    local_id: Some("panel-a".into()),
                    browser_config: Some(config.clone()),
                    ..PanelOptions::default()
                },
                ws_a,
            )
            .expect("panel a");
        let panel_b = board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Browser,
                    local_id: Some("panel-b".into()),
                    browser_config: Some(config.clone()),
                    ..PanelOptions::default()
                },
                ws_b,
            )
            .expect("panel b");
        let isolated = board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Browser,
                    local_id: Some("panel-isolated".into()),
                    browser_config: Some(config),
                    browser_isolated: true,
                    ..PanelOptions::default()
                },
                ws_b,
            )
            .expect("isolated panel");

        let browser_a = board.panel(panel_a).and_then(crate::Panel::browser).expect("browser a");
        let browser_b = board.panel(panel_b).and_then(crate::Panel::browser).expect("browser b");
        let browser_iso = board
            .panel(isolated)
            .and_then(crate::Panel::browser)
            .expect("browser isolated");

        assert_eq!(browser_a.shared_profile_id(), Some(DEFAULT_BROWSER_PROFILE_ID));
        assert_eq!(browser_b.shared_profile_id(), Some(DEFAULT_BROWSER_PROFILE_ID));
        assert!(Arc::ptr_eq(
            browser_a.shared_session.as_ref().expect("group a"),
            browser_b.shared_session.as_ref().expect("group b")
        ));
        assert_eq!(browser_iso.shared_profile_id(), Some("panel-isolated"));
        assert!(!Arc::ptr_eq(
            browser_a.shared_session.as_ref().expect("group a"),
            browser_iso.shared_session.as_ref().expect("group iso")
        ));

        let progress = board.begin_async_shutdown();
        assert!(progress.wait_for_browser_shutdown(Duration::from_secs(5)));
    }

    #[test]
    fn routed_and_legacy_restore_profile_selection_follow_isolation_rules() {
        let root = tempfile::tempdir().expect("profiles");
        let home = crate::horizon_home::HorizonHome::from_root(root.path().join("home"));
        let direct = local_test_config(root.path());
        let mut routed = direct.clone();
        crate::browser::route::apply(&mut routed, Some(&fintermac())).expect("apply route");

        assert_eq!(
            resolve_profile_id(&direct, &home, "new-panel", LocalBrowserSessionOptions::default()),
            DEFAULT_BROWSER_PROFILE_ID
        );
        assert_eq!(
            resolve_profile_id(
                &direct,
                &home,
                "iso-panel",
                LocalBrowserSessionOptions {
                    isolated: true,
                    ..LocalBrowserSessionOptions::default()
                }
            ),
            "iso-panel"
        );
        assert_eq!(
            resolve_profile_id(&routed, &home, "routed-panel", LocalBrowserSessionOptions::default()),
            "routed-panel"
        );
        assert_eq!(
            resolve_profile_id(
                &routed,
                &home,
                "routed-panel",
                LocalBrowserSessionOptions {
                    session_id: Some(DEFAULT_BROWSER_PROFILE_ID),
                    ..LocalBrowserSessionOptions::default()
                }
            ),
            "routed-panel",
            "routed panels must never claim the shared persistent default profile"
        );
        assert_eq!(
            resolve_profile_id(
                &direct,
                &home,
                "legacy-without-dir",
                LocalBrowserSessionOptions {
                    is_restore: true,
                    ..LocalBrowserSessionOptions::default()
                }
            ),
            DEFAULT_BROWSER_PROFILE_ID
        );

        let legacy_dir = super::super::profile_dir_for_home(&direct, &home, "legacy-with-dir");
        std::fs::create_dir_all(&legacy_dir).expect("legacy profile dir");
        assert_eq!(
            resolve_profile_id(
                &direct,
                &home,
                "legacy-with-dir",
                LocalBrowserSessionOptions {
                    is_restore: true,
                    ..LocalBrowserSessionOptions::default()
                }
            ),
            "legacy-with-dir"
        );
    }

    #[test]
    fn closing_last_default_panel_preserves_profile_while_isolated_panel_removes_it() {
        let root = tempfile::tempdir().expect("profiles");
        let mut default_panel = panel(root.path(), "panel-default", DEFAULT_BROWSER_PROFILE_ID);
        let default_dir = default_panel.config.profile_dir(DEFAULT_BROWSER_PROFILE_ID);
        std::fs::create_dir_all(&default_dir).expect("default profile dir");
        std::fs::write(default_dir.join("Cookies"), b"signed-in").expect("default cookies");

        assert!(default_panel.close_permanently().wait(Duration::from_secs(2)));
        assert!(
            default_dir.join("Cookies").exists(),
            "closing the last panel on default must preserve persistent cookies"
        );

        let mut isolated_panel = panel(root.path(), "panel-isolated", "panel-isolated");
        let isolated_dir = isolated_panel.config.profile_dir("panel-isolated");
        std::fs::create_dir_all(&isolated_dir).expect("isolated profile dir");
        std::fs::write(isolated_dir.join("Cookies"), b"ephemeral").expect("isolated cookies");

        assert!(isolated_panel.close_permanently().wait(Duration::from_secs(2)));
        assert!(
            !isolated_dir.exists(),
            "closing an isolated panel must remove its ephemeral profile"
        );
    }

    #[test]
    fn reopening_default_defers_while_last_panel_teardown_is_in_flight() {
        let root = tempfile::tempdir().expect("profiles");
        let config = local_test_config(root.path());
        let mut board = crate::Board::new();
        let ws = board.create_workspace("web");

        let (tx, rx) = std::sync::mpsc::channel();
        let mut closing = BrowserPanelState::inert();
        closing.config = config.clone();
        closing.panel_local_id = "closing-default".into();
        closing.status = BrowserStatus::Ready;
        closing.shared_session = Some(acquire(&closing.config, DEFAULT_BROWSER_PROFILE_ID).expect("default group"));
        closing.teardown_signal = Some(Box::new(browserctl_core::session::BrowserShutdownSignal::for_test(rx)));

        let closing_id = crate::PanelId(900);
        let panel_obj = crate::Panel::from_content(
            closing_id,
            ws,
            PanelKind::Browser,
            crate::PanelContent::Browser(Box::new(closing)),
        );
        board.panels.push(panel_obj);
        board.workspace_mut(ws).expect("workspace").add_panel(closing_id);

        board.close_panel(closing_id);
        assert!(board.has_pending_browser_cleanup());
        assert!(is_profile_closing(&config, DEFAULT_BROWSER_PROFILE_ID));

        // Reopening on default while teardown is still in flight must defer cleanly.
        let reopened_id = board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Browser,
                    local_id: Some("reopened-default".into()),
                    browser_config: Some(config.clone()),
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("reopened default panel");
        {
            let reopened = board
                .panel_mut(reopened_id)
                .and_then(crate::Panel::browser_mut)
                .expect("reopened browser");
            assert_eq!(reopened.shared_profile_id(), Some(DEFAULT_BROWSER_PROFILE_ID));
            assert!(
                reopened.pending_relaunch.is_some(),
                "new default panel must defer instead of racing the closing browser lock"
            );
            assert!(reopened.session.is_none());
            assert!(!reopened.retry_ready());
        }

        // Another engine (Firefox) on default is independent and must not be blocked.
        let mut firefox_config = config.clone();
        firefox_config.backend = BackendKind::FirefoxBidi;
        assert!(!is_profile_closing(&firefox_config, DEFAULT_BROWSER_PROFILE_ID));

        // Completing the previous teardown unblocks the deferred panel on the next tick.
        tx.send(()).expect("complete previous teardown");
        let _ = board.process_output();
        assert!(!board.has_pending_browser_cleanup());
        assert!(!is_profile_closing(&config, DEFAULT_BROWSER_PROFILE_ID));
        {
            let reopened = board
                .panel(reopened_id)
                .and_then(crate::Panel::browser)
                .expect("reopened browser");
            assert!(reopened.pending_relaunch.is_none());
            assert!(reopened.session.is_some());
        }

        let progress = board.begin_async_shutdown();
        assert!(progress.wait_for_browser_shutdown(Duration::from_secs(5)));
    }

    #[test]
    fn closing_one_default_sibling_does_not_block_opening_another_default_panel() {
        let root = tempfile::tempdir().expect("profiles");
        let config = local_test_config(root.path());
        let mut board = crate::Board::new();
        let ws = board.create_workspace("web");

        let (tx, rx) = std::sync::mpsc::channel();
        let mut first = BrowserPanelState::inert();
        first.config = config.clone();
        first.panel_local_id = "default-1".into();
        first.status = BrowserStatus::Ready;
        first.shared_session = Some(acquire(&first.config, DEFAULT_BROWSER_PROFILE_ID).expect("group 1"));
        first.teardown_signal = Some(Box::new(browserctl_core::session::BrowserShutdownSignal::for_test(rx)));

        let mut second = BrowserPanelState::inert();
        second.config = config.clone();
        second.panel_local_id = "default-2".into();
        second.status = BrowserStatus::Ready;
        second.shared_session = Some(acquire(&second.config, DEFAULT_BROWSER_PROFILE_ID).expect("group 2"));

        let id1 = crate::PanelId(910);
        let id2 = crate::PanelId(911);
        board.panels.push(crate::Panel::from_content(
            id1,
            ws,
            PanelKind::Browser,
            crate::PanelContent::Browser(Box::new(first)),
        ));
        board.panels.push(crate::Panel::from_content(
            id2,
            ws,
            PanelKind::Browser,
            crate::PanelContent::Browser(Box::new(second)),
        ));
        board.workspace_mut(ws).expect("workspace").add_panel(id1);
        board.workspace_mut(ws).expect("workspace").add_panel(id2);

        board.close_panel(id1);
        assert!(
            !is_profile_closing(&config, DEFAULT_BROWSER_PROFILE_ID),
            "closing a non-last default panel must not block new default panels"
        );

        let third_id = board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Browser,
                    local_id: Some("default-3".into()),
                    browser_config: Some(config),
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("third default panel");
        let third = board.panel(third_id).and_then(crate::Panel::browser).expect("third");
        assert!(third.pending_relaunch.is_none());
        assert!(Arc::ptr_eq(
            third.shared_session.as_ref().expect("third group"),
            board
                .panel(id2)
                .and_then(crate::Panel::browser)
                .and_then(|browser| browser.shared_session.as_ref())
                .expect("second group")
        ));

        tx.send(()).expect("complete panel 1 teardown");
        let progress = board.begin_async_shutdown();
        assert!(progress.wait_for_browser_shutdown(Duration::from_secs(5)));
    }

    #[test]
    fn default_profile_panels_can_switch_backend_without_disturbing_siblings() {
        let root = tempfile::tempdir().expect("profiles");
        let mut first = panel(root.path(), "default-1", DEFAULT_BROWSER_PROFILE_ID);
        let sibling = panel(root.path(), "default-2", DEFAULT_BROWSER_PROFILE_ID);
        let sibling_group = sibling.shared_session.clone().expect("sibling group");
        assert!(!first.is_shared_session());
        assert!(!sibling.is_shared_session());

        let (completion, receiver) = std::sync::mpsc::channel();
        first.teardown_signal = Some(Box::new(browserctl_core::session::BrowserShutdownSignal::for_test(
            receiver,
        )));
        first.switch_backend(BackendKind::FirefoxBidi);

        assert_eq!(first.backend(), BackendKind::FirefoxBidi);
        assert_eq!(first.shared_profile_id(), Some(DEFAULT_BROWSER_PROFILE_ID));
        assert!(first.navigation_error.is_none());
        assert!(first.pending_relaunch.is_some());
        assert!(!Arc::ptr_eq(
            first.shared_session.as_ref().expect("firefox default group"),
            &sibling_group
        ));
        assert_eq!(sibling.backend(), BackendKind::ChromiumCdp);
        assert!(Arc::ptr_eq(
            sibling.shared_session.as_ref().expect("unchanged sibling group"),
            &sibling_group
        ));

        completion.send(()).expect("finish old driver");
    }

    #[test]
    fn default_profile_panel_detaches_to_isolated_profile_on_route_switch() {
        let root = tempfile::tempdir().expect("profiles");
        let mut first = panel(root.path(), "default-1", DEFAULT_BROWSER_PROFILE_ID);
        let sibling = panel(root.path(), "default-2", DEFAULT_BROWSER_PROFILE_ID);
        let sibling_group = sibling.shared_session.clone().expect("sibling group");
        assert!(first.route_lock().is_none());
        assert!(sibling.route_lock().is_none());

        // Switching direct -> direct is a no-op that stays on default.
        first.switch_route(None).expect("direct no-op");
        assert_eq!(first.shared_profile_id(), Some(DEFAULT_BROWSER_PROFILE_ID));

        let (completion, receiver) = std::sync::mpsc::channel();
        first.teardown_signal = Some(Box::new(browserctl_core::session::BrowserShutdownSignal::for_test(
            receiver,
        )));
        first.switch_route(Some(&fintermac())).expect("switch to route");

        assert_eq!(first.route_name(), Some("fintermac"));
        assert_eq!(first.shared_profile_id(), Some("default-1"));
        assert!(first.pending_relaunch.is_some());
        assert!(first.persisted_config_changed);
        assert!(!Arc::ptr_eq(
            first.shared_session.as_ref().expect("routed isolated group"),
            &sibling_group
        ));
        // Sibling stays undisturbed on direct default.
        assert_eq!(sibling.route_name(), None);
        assert_eq!(sibling.shared_profile_id(), Some(DEFAULT_BROWSER_PROFILE_ID));
        assert!(Arc::ptr_eq(
            sibling.shared_session.as_ref().expect("sibling group"),
            &sibling_group
        ));

        completion.send(()).expect("finish old driver");
        // Switching back to direct from the isolated routed profile succeeds cleanly.
        let (completion2, receiver2) = std::sync::mpsc::channel();
        first.teardown_signal = Some(Box::new(browserctl_core::session::BrowserShutdownSignal::for_test(
            receiver2,
        )));
        first.switch_route(None).expect("switch back to direct");
        assert_eq!(first.route_name(), None);
        assert_eq!(first.shared_profile_id(), Some("default-1"));
        assert!(first.pending_relaunch.is_some());
        completion2.send(()).expect("finish routed driver");
    }
}
