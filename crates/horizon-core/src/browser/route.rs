//! Network routes of browser panels: the named proxies that a panel can send its
//! traffic through instead of the direct network of this computer.
//!
//! The settings name each route once (`browser_routes`). A panel stores the name
//! and the proxy it started with, and this module is the one place that turns a
//! name into the egress of a launch, for the UI, the agent create queue and the
//! `browser_route` tool alike. A route never falls back to the direct network: a
//! name that is not configured, a backend that cannot apply a proxy, and a
//! profile whose browser already runs with another route are refused.

use serde::{Deserialize, Serialize};

pub use browserctl_core::{Egress, EgressError};

use super::{BackendKind, BrowserConfig};

/// The name that stands for the direct network in the UI and in tool answers.
/// No configured route may take it.
pub const DIRECT: &str = "direct";

/// Most routes that the settings hold.
pub const MAX_ROUTES: usize = 32;

/// One named route: a proxy that holds no credential.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BrowserRoute {
    /// Lowercase letters, digits, `.`, `_` and `-`, at most 64 characters.
    pub name: String,
    /// `socks5://host:port` (names resolve at the proxy), `http://host:port`
    /// or, for Chromium only, `https://host:port`.
    pub proxy: String,
    /// New local panels use this route when they do not specify a route.
    #[serde(default, rename = "default", skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
}

impl BrowserRoute {
    /// Capture the proxy of a validated settings row. A new workspace
    /// template saves this choice before it follows the restore path.
    pub(crate) fn for_panel(&self) -> PanelRoute {
        PanelRoute {
            name: self.name.clone(),
            egress: Egress {
                proxy: self.proxy.clone(),
            },
        }
    }
}

/// The routes of the settings, in the order that a person wrote them.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct BrowserRoutes(pub Vec<BrowserRoute>);

/// The route of one panel: its name and the proxy it starts with.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PanelRoute {
    pub name: String,
    pub egress: Egress,
}

/// Why a route cannot apply.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RouteError {
    #[error("route `{name}` is not configured; configured routes: {configured}")]
    Unknown { name: String, configured: String },
    #[error("{0}")]
    Invalid(String),
    #[error("a route applies to a local Chromium or Firefox panel; {0}")]
    UnsupportedBackend(&'static str),
    #[error("Firefox reads a socks5:// or an http:// proxy; route `{0}` names an https:// proxy")]
    FirefoxScheme(String),
    #[error("this panel shares its browser profile with other panels, which keep the route of that browser")]
    SharedProfile,
    #[error("end teach mode before you change the route")]
    TeachMode,
}

impl RouteError {
    /// The typed code that tool answers carry.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Unknown { .. } => "unknown_route",
            Self::Invalid(_) => "invalid_route",
            Self::UnsupportedBackend(_) | Self::FirefoxScheme(_) => "unsupported_backend",
            Self::SharedProfile => "shared_profile",
            Self::TeachMode => "teach_mode",
        }
    }
}

impl From<RouteError> for crate::error::Error {
    fn from(error: RouteError) -> Self {
        Self::Config(error.to_string())
    }
}

impl BrowserRoutes {
    /// Whether the settings name no route.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The route to use for a new local panel without an explicit choice.
    #[must_use]
    pub fn default_route(&self) -> Option<&BrowserRoute> {
        self.0.iter().find(|route| route.is_default)
    }

    #[must_use]
    pub fn default_name(&self) -> &str {
        self.default_route().map_or(DIRECT, |route| route.name.as_str())
    }

    /// Keep the selection on the row, so a rename cannot change the route.
    ///
    /// # Errors
    /// The selected route no longer exists.
    pub fn select_default(&mut self, name: &str) -> Result<(), RouteError> {
        if name != DIRECT && !self.0.iter().any(|route| route.name == name) {
            return Err(self.unknown(name));
        }
        for route in &mut self.0 {
            route.is_default = name != DIRECT && route.name == name;
        }
        Ok(())
    }

    fn unknown(&self, name: &str) -> RouteError {
        RouteError::Unknown {
            name: name.to_string(),
            configured: self.names(),
        }
    }

    /// Apply the choice before a new local panel selects its profile or starts a browser.
    ///
    /// # Errors
    /// The route is missing, invalid or incompatible with the selected engine.
    pub fn apply_to_new_panel(&self, config: &mut BrowserConfig, choice: Option<&str>) -> Result<(), RouteError> {
        let name = choice.unwrap_or_else(|| self.default_name());
        let route = self.resolve_choice(name)?;
        apply(config, route.as_ref())
    }

    /// Apply the default to a panel from the local UI or a home board action.
    /// A duplicate, a restore and a remote browser keep their own network.
    ///
    /// # Errors
    /// The selected proxy cannot serve the new local panel.
    pub fn apply_to_panel_options(&self, options: &mut crate::PanelOptions) -> Result<(), RouteError> {
        if options.kind != crate::PanelKind::Browser
            || options.is_restore
            || options.browser_session_id.is_some()
            || options.browser_host.is_some()
            || options.remote_session.is_some()
            || options.remote_target.is_some()
            || (options.follows_browser_host
                && !options.browser_isolated
                && crate::browser_host().is_some_and(crate::BrowserHostConfig::names_host))
        {
            return Ok(());
        }
        let config = options.browser_config.get_or_insert_with(BrowserConfig::default);
        if !config.egress_managed && config.egress_route.is_none() {
            self.apply_to_new_panel(config, None)?;
        }
        Ok(())
    }

    /// # Errors
    /// The name is neither the direct network nor a configured, valid route.
    pub fn resolve_choice(&self, name: &str) -> Result<Option<PanelRoute>, RouteError> {
        if name == DIRECT {
            return Ok(None);
        }
        self.resolve(name).map(Some)
    }

    /// Check every route: a valid unique name and a proxy that the engines read.
    ///
    /// # Errors
    /// Names the first route that is not valid.
    pub fn validate(&self) -> Result<(), RouteError> {
        if self.0.len() > MAX_ROUTES {
            return Err(RouteError::Invalid(format!("at most {MAX_ROUTES} browser routes")));
        }
        if self.0.iter().filter(|route| route.is_default).nth(1).is_some() {
            return Err(RouteError::Invalid("Select only one default browser route".into()));
        }
        for (index, route) in self.0.iter().enumerate() {
            if !valid_name(&route.name) || route.name == DIRECT {
                return Err(RouteError::Invalid(format!(
                    "browser route name `{}`: use lowercase letters, digits, '.', '_' and '-' (at most 64 characters), and not `{DIRECT}`",
                    route.name
                )));
            }
            if self.0[..index].iter().any(|earlier| earlier.name == route.name) {
                return Err(RouteError::Invalid(format!(
                    "browser route `{}` is named twice",
                    route.name
                )));
            }
            Egress::parse(&route.proxy)
                .map_err(|error| RouteError::Invalid(format!("browser route `{}`: {error}", route.name)))?;
        }
        Ok(())
    }

    /// The route of `name`, with its checked proxy.
    ///
    /// # Errors
    /// The name is not configured, or its proxy is not valid.
    pub fn resolve(&self, name: &str) -> Result<PanelRoute, RouteError> {
        let route = self
            .0
            .iter()
            .find(|route| route.name == name)
            .ok_or_else(|| self.unknown(name))?;
        let egress = Egress::parse(&route.proxy)
            .map_err(|error| RouteError::Invalid(format!("browser route `{name}`: {error}")))?;
        Ok(PanelRoute {
            name: route.name.clone(),
            egress,
        })
    }

    /// The configured names, for a refusal that a person or an agent reads.
    #[must_use]
    pub fn names(&self) -> String {
        if self.0.is_empty() {
            return "none (add one under browser_routes in the settings)".to_string();
        }
        self.0
            .iter()
            .map(|route| route.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The configured routes without their proxy addresses.
    #[must_use]
    pub fn summaries(&self) -> Vec<RouteSummary> {
        self.0
            .iter()
            .map(|route| RouteSummary {
                name: route.name.clone(),
                kind: Egress::parse(&route.proxy).map_or_else(|_| "invalid".to_string(), |egress| egress.scheme()),
            })
            .collect()
    }
}

/// A configured route as an agent sees it: its name and its proxy kind.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct RouteSummary {
    pub name: String,
    /// `socks5`, `http` or `https`.
    pub kind: String,
}

/// Whether `name` is a well-formed route name.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    browserctl_control::manifest::valid_route_name(name)
}

/// Set the egress of a local launch to `route`, or to the direct network.
///
/// Horizon decides the egress of every local panel: an egress that the settings
/// name outside a route does not apply, and a direct Firefox panel states the
/// direct proxy preferences, so a profile that ran behind a proxy goes direct
/// again.
///
/// # Errors
/// The backend cannot apply the route.
pub fn apply(config: &mut BrowserConfig, route: Option<&PanelRoute>) -> Result<(), RouteError> {
    config.egress_managed = true;
    let Some(route) = route else {
        config.egress = None;
        config.egress_route = None;
        return Ok(());
    };
    match config.backend {
        BackendKind::ChromiumCdp => {}
        BackendKind::FirefoxBidi if route.egress.applies_to_firefox() => {}
        BackendKind::FirefoxBidi => return Err(RouteError::FirefoxScheme(route.name.clone())),
        BackendKind::SafariWebDriver => {
            return Err(RouteError::UnsupportedBackend("Safari uses the proxy of the system"));
        }
    }
    config.egress = Some(
        Egress::parse(&route.egress.proxy)
            .map_err(|error| RouteError::Invalid(format!("browser route `{}`: {error}", route.name)))?,
    );
    config.egress_route = Some(route.name.clone());
    Ok(())
}

/// `config` with the egress that Horizon allows a local launch: the route it
/// carries, or the direct network.
///
/// # Errors
/// The backend cannot apply the route that the config carries.
pub fn managed(config: &BrowserConfig) -> Result<BrowserConfig, RouteError> {
    let mut managed = config.clone();
    apply(&mut managed, of_config(config).as_ref())?;
    Ok(managed)
}

/// The route of a launch config, when it has one.
#[must_use]
pub fn of_config(config: &BrowserConfig) -> Option<PanelRoute> {
    Some(PanelRoute {
        name: config.egress_route.clone()?,
        egress: config.egress.clone()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routes() -> BrowserRoutes {
        BrowserRoutes(vec![
            BrowserRoute {
                name: "fintermac".into(),
                proxy: "socks5://127.0.0.1:1080".into(),
                is_default: false,
            },
            BrowserRoute {
                name: "office-tls".into(),
                proxy: "https://proxy.example:8443".into(),
                is_default: false,
            },
        ])
    }

    #[test]
    fn a_configured_route_resolves_to_its_checked_proxy() {
        let route = routes().resolve("fintermac").unwrap();
        assert_eq!(route.name, "fintermac");
        assert_eq!(route.egress.proxy, "socks5://127.0.0.1:1080");
    }

    #[test]
    fn an_unknown_route_is_refused_with_the_configured_names() {
        let error = routes().resolve("home").unwrap_err();
        assert_eq!(error.code(), "unknown_route");
        assert!(error.to_string().contains("fintermac, office-tls"), "{error}");
        let none = BrowserRoutes::default().resolve("home").unwrap_err();
        assert!(none.to_string().contains("browser_routes"), "{none}");
    }

    #[test]
    fn settings_refuse_a_route_that_could_send_pages_around_the_proxy() {
        assert!(routes().validate().is_ok());
        for (name, proxy) in [
            ("direct", "socks5://127.0.0.1:1080"),
            ("Home", "socks5://127.0.0.1:1080"),
            ("home", "socks5h://127.0.0.1:1080"),
            ("home", "socks5://person:secret@127.0.0.1:1080"),
            ("home", "127.0.0.1:1080"),
        ] {
            let routes = BrowserRoutes(vec![BrowserRoute {
                name: name.into(),
                proxy: proxy.into(),
                is_default: false,
            }]);
            assert_eq!(routes.validate().unwrap_err().code(), "invalid_route", "{name} {proxy}");
        }
        let mut twice = routes();
        twice.0.push(twice.0[0].clone());
        assert!(twice.validate().unwrap_err().to_string().contains("named twice"));
    }

    #[test]
    fn a_route_sets_the_egress_and_direct_clears_any_other() {
        let route = routes().resolve("fintermac").unwrap();
        let mut config = BrowserConfig::default();
        apply(&mut config, Some(&route)).unwrap();
        assert_eq!(of_config(&config), Some(route.clone()));
        assert!(config.egress_managed);
        assert!(config.check_egress().is_ok());

        let mut firefox = BrowserConfig {
            backend: BackendKind::FirefoxBidi,
            ..BrowserConfig::default()
        };
        apply(&mut firefox, Some(&route)).unwrap();
        assert_eq!(firefox.egress_route.as_deref(), Some("fintermac"));

        // An egress that the settings carry outside a route does not apply.
        let mut stray = BrowserConfig {
            egress: Some(route.egress.clone()),
            ..BrowserConfig::default()
        };
        apply(&mut stray, None).unwrap();
        assert_eq!(stray.egress, None);
        assert_eq!(of_config(&stray), None);
        assert!(stray.egress_managed);
    }

    #[test]
    fn safari_and_a_tls_proxy_in_firefox_refuse_a_route() {
        let mut safari = BrowserConfig {
            backend: BackendKind::SafariWebDriver,
            ..BrowserConfig::default()
        };
        let route = routes().resolve("fintermac").unwrap();
        assert_eq!(
            apply(&mut safari, Some(&route)).unwrap_err().code(),
            "unsupported_backend"
        );
        assert_eq!(safari.egress, None);
        let mut firefox = BrowserConfig {
            backend: BackendKind::FirefoxBidi,
            ..BrowserConfig::default()
        };
        let tls = routes().resolve("office-tls").unwrap();
        assert_eq!(
            apply(&mut firefox, Some(&tls)).unwrap_err().code(),
            "unsupported_backend"
        );
        assert_eq!(firefox.egress, None);
    }

    #[test]
    fn browser_routes_default_yields_to_an_explicit_choice_and_follows_a_rename() {
        let mut routes = routes();
        let mut config = BrowserConfig::default();
        assert_eq!(routes.default_name(), DIRECT);
        routes.select_default("fintermac").expect("select");
        routes.0[0].name = "renamed".into();
        assert_eq!(routes.default_name(), "renamed");
        assert!(routes.select_default("deleted").is_err());
        routes.apply_to_new_panel(&mut config, None).expect("implicit");
        assert_eq!(of_config(&config), Some(routes.resolve("renamed").expect("route")));
        routes
            .apply_to_new_panel(&mut config, Some("office-tls"))
            .expect("explicit");
        assert_eq!(config.egress_route.as_deref(), Some("office-tls"));
        routes.apply_to_new_panel(&mut config, Some(DIRECT)).expect("direct");
        assert_eq!(config.egress, None);
        assert!(routes.apply_to_new_panel(&mut config, Some("deleted")).is_err());
        routes.select_default(DIRECT).expect("clear");
        assert_eq!(routes.default_name(), DIRECT);
        routes.apply_to_new_panel(&mut config, None).expect("direct");
        assert_eq!(config.egress, None);
    }

    #[test]
    fn browser_routes_refuse_two_defaults_and_incompatible_default_proxies() {
        let mut routes = routes();
        routes.select_default("office-tls").expect("select");
        let mut firefox = BrowserConfig {
            backend: BackendKind::FirefoxBidi,
            ..BrowserConfig::default()
        };
        let error = routes.apply_to_new_panel(&mut firefox, None).expect_err("no fallback");
        assert_eq!(error.code(), "unsupported_backend");
        routes
            .apply_to_new_panel(&mut firefox, Some("fintermac"))
            .expect("compatible override");
        routes.0[0].is_default = true;
        assert!(routes.validate().is_err());
    }

    #[test]
    fn browser_routes_only_apply_to_fresh_local_panel_options() {
        let mut routes = routes();
        routes.select_default("fintermac").expect("select");
        let browser = || crate::PanelOptions {
            kind: crate::PanelKind::Browser,
            ..Default::default()
        };
        for mut skipped in [
            crate::PanelOptions::default(),
            crate::PanelOptions {
                is_restore: true,
                ..browser()
            },
            crate::PanelOptions {
                browser_session_id: Some("duplicate".into()),
                ..browser()
            },
        ] {
            routes.apply_to_panel_options(&mut skipped).expect("unchanged");
            assert!(skipped.browser_config.is_none());
        }
        let mut direct = BrowserConfig::default();
        apply(&mut direct, None).expect("direct");
        let mut options = crate::PanelOptions {
            browser_config: Some(direct),
            ..browser()
        };
        routes.apply_to_panel_options(&mut options).expect("explicit");
        assert!(options.browser_config.expect("config").egress.is_none());
        for browser_isolated in [false, true] {
            let mut options = crate::PanelOptions {
                browser_isolated,
                ..browser()
            };
            routes.apply_to_panel_options(&mut options).expect("default");
            assert_eq!(
                options.browser_config.expect("config").egress_route.as_deref(),
                Some("fintermac")
            );
        }
    }

    #[test]
    fn summaries_carry_no_proxy_address() {
        let text = serde_json::to_string(&routes().summaries()).unwrap();
        assert!(!text.contains("127.0.0.1") && !text.contains("proxy.example"), "{text}");
        assert!(text.contains(r#""kind":"socks5""#), "{text}");
    }
}
