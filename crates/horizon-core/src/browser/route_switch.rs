//! The network route of a live browser panel, and the switch to another one.

use std::sync::Arc;

use super::{BackendKind, BrowserConfig, BrowserPanelState, route, shared_session};

impl BrowserPanelState {
    /// The launch config and profile group of this panel on another backend.
    /// The route stays with the panel: a backend that cannot apply it keeps
    /// the panel on its current backend instead of sending it direct.
    pub(super) fn config_for_backend(
        &self,
        backend: BackendKind,
    ) -> Result<(BrowserConfig, Option<Arc<shared_session::ProfileSession>>), route::RouteError> {
        let mut config = self.config.clone();
        config.backend = backend;
        route::apply(&mut config, self.route().as_ref())?;
        let profile_id = self.shared_profile_id().unwrap_or(&self.panel_local_id);
        let group = matches!(backend, BackendKind::ChromiumCdp | BackendKind::FirefoxBidi)
            .then(|| shared_session::acquire_for_panel(&config, profile_id, &self.panel_local_id))
            .transpose()?;
        Ok((config, group))
    }

    /// The network route of this panel, when it has one.
    #[must_use]
    pub fn route(&self) -> Option<route::PanelRoute> {
        route::of_config(&self.config)
    }

    /// The name of the network route of this panel, when it has one.
    #[must_use]
    pub fn route_name(&self) -> Option<&str> {
        self.config.egress_route.as_deref()
    }

    /// Why the route of this panel cannot change now, or `None` when it can:
    /// the panel runs elsewhere (a remote target, a browser host or a mirror),
    /// is in teach mode, or shares its browser with other panels.
    #[must_use]
    pub fn route_lock(&self) -> Option<route::RouteError> {
        if self.is_remote() || self.is_remote_host() || self.is_sync_mirror() {
            return Some(route::RouteError::UnsupportedBackend(
                "this page runs at a remote target or on another machine",
            ));
        }
        if self.teach.is_some() {
            return Some(route::RouteError::TeachMode);
        }
        self.is_shared_session().then_some(route::RouteError::SharedProfile)
    }

    /// Stop the exact current driver and start a replacement behind `route`,
    /// or direct when `route` is `None`. The browser reads its proxy at start,
    /// so the page reloads at the same URL. The old browser is gone before the
    /// replacement starts, so no request of the replacement leaves before its
    /// proxy applies.
    ///
    /// # Errors
    /// The panel runs elsewhere (a remote target, a browser host or a mirror),
    /// shares its browser with other panels, is in teach mode, or its backend
    /// cannot apply the route. The panel then keeps its current route.
    pub fn switch_route(&mut self, route: Option<&route::PanelRoute>) -> Result<(), route::RouteError> {
        match self.route_lock() {
            // A shared panel that keeps its route changes nothing.
            Some(route::RouteError::SharedProfile) if self.route().as_ref() == route => return Ok(()),
            Some(lock) => return Err(lock),
            None => {}
        }
        if self.route().as_ref() == route {
            return Ok(());
        }
        let mut config = self.config.clone();
        route::apply(&mut config, route)?;
        let next_session = match &self.shared_session {
            Some(session) if shared_session::is_persistent_profile(session.profile_id()) => {
                // Detach from the shared direct persistent profile into an
                // isolated panel-owned profile behind the requested route so
                // sibling direct panels stay undisturbed and one browser
                // process never mixes routes.
                Some(shared_session::acquire(&config, &self.panel_local_id)?)
            }
            Some(session) => Some(shared_session::renew(&config, session)?),
            None => None,
        };
        let target = self.relaunch_target();
        let old_config = std::mem::replace(&mut self.config, config);
        let old_group = std::mem::replace(&mut self.shared_session, next_session);
        self.persisted_config_changed = true;
        self.frame_slot.clear();
        self.frame_slot.clear_backend_capabilities();
        self.launch_session(target);
        if let Some(group) = old_group
            && shared_session::is_persistent_profile(group.profile_id())
            && Arc::strong_count(&group) == 1
        {
            let hold_guard = self
                .teardown_signal
                .as_ref()
                .is_some_and(|signal| !signal.is_complete());
            self.retiring_profile_guard = shared_session::register_closing(&old_config, group, hold_guard);
        }
        Ok(())
    }
}
