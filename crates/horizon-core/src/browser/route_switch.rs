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
        let group = matches!(backend, BackendKind::ChromiumCdp | BackendKind::FirefoxBidi)
            .then(|| shared_session::acquire(&config, &self.panel_local_id))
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
        if self.is_remote() || self.is_remote_host() || self.is_sync_mirror() {
            return Err(route::RouteError::UnsupportedBackend(
                "this page runs at a remote target or on another machine",
            ));
        }
        if self.teach.is_some() {
            return Err(route::RouteError::TeachMode);
        }
        if self.route().as_ref() == route {
            return Ok(());
        }
        if self.shared_session.as_ref().is_some_and(|session| {
            shared_session::has_shared_members(&self.config, session) || session.profile_id() != self.panel_local_id
        }) {
            return Err(route::RouteError::SharedProfile);
        }
        let mut config = self.config.clone();
        route::apply(&mut config, route)?;
        if let Some(session) = &self.shared_session {
            shared_session::set_egress(&config, session);
        }
        let target = self.relaunch_target();
        self.config = config;
        self.persisted_config_changed = true;
        self.frame_slot.clear();
        self.frame_slot.clear_backend_capabilities();
        self.launch_session(target);
        Ok(())
    }
}
