//! The sections of a configuration, and their encoding inside the store.
//!
//! One row holds one section, so a later change can write only the section that
//! changed. A section that this build does not know stays in the store and is
//! not read, so an older Horizon does not drop the settings of a newer one.

use std::collections::BTreeMap;

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::super::config::Config;
use crate::browser::route::{BrowserRoutes, DIRECT};
use crate::error::{Error, Result};

/// The format of the `data` column. A build refuses a row of another format
/// instead of guessing.
pub(super) const FORMAT: &str = "json";

pub(super) struct Row {
    pub(super) section: &'static str,
    pub(super) data: String,
}

const BROWSER_DEFAULT_ROUTE: &str = "browser_default_route";

pub(super) fn encode(config: &Config) -> Result<Vec<Row>> {
    config.browser_routes.validate()?;
    Ok(vec![
        Row {
            section: "version",
            data: json(&config.version)?,
        },
        Row {
            section: "window",
            data: json(&config.window)?,
        },
        Row {
            section: "appearance",
            data: json(&config.appearance)?,
        },
        Row {
            section: "shortcuts",
            data: json(&config.shortcuts)?,
        },
        Row {
            section: "overlays",
            data: json(&config.overlays)?,
        },
        Row {
            section: "features",
            data: json(&config.features)?,
        },
        Row {
            section: "browser",
            data: json(&config.browser)?,
        },
        Row {
            section: "remote_hosts",
            data: json(&config.remote_hosts)?,
        },
        Row {
            section: "browser_host",
            data: json(&config.browser_host)?,
        },
        Row {
            section: "browser_routes",
            data: browser_route_rows(&config.browser_routes)?,
        },
        Row {
            section: BROWSER_DEFAULT_ROUTE,
            data: json(&config.browser_routes.default_name())?,
        },
        Row {
            section: "sync",
            data: json(&config.sync)?,
        },
        Row {
            section: "secrets",
            data: json(&config.secrets)?,
        },
        Row {
            section: "presets",
            data: json(&config.presets)?,
        },
        Row {
            section: "workspaces",
            data: json(&config.workspaces)?,
        },
    ])
}

// Older readers reject unknown fields on a route but preserve unknown sections.
fn browser_route_rows(routes: &BrowserRoutes) -> Result<String> {
    #[derive(Serialize)]
    struct StoredRoute<'a> {
        name: &'a str,
        proxy: &'a str,
    }

    let rows: Vec<_> = routes
        .0
        .iter()
        .map(|route| StoredRoute {
            name: &route.name,
            proxy: &route.proxy,
        })
        .collect();
    json(&rows)
}

fn read_browser_routes(rows: &BTreeMap<String, String>, fallback: BrowserRoutes) -> Result<BrowserRoutes> {
    let mut routes = section(rows, "browser_routes")?.unwrap_or(fallback);
    if let Some(name) = section::<String>(rows, BROWSER_DEFAULT_ROUTE)?
        && routes.select_default(&name).is_err()
    {
        // An older writer can remove the selected row while preserving the new section.
        // This is a valid edit, not a damaged store to replace from a backup.
        tracing::warn!("the selected browser route was removed from the stored list; new panels will use Direct");
        routes.select_default(DIRECT)?;
    }
    Ok(routes)
}

pub(super) fn decode(rows: &BTreeMap<String, String>) -> Result<Config> {
    let Config {
        version,
        window,
        appearance,
        shortcuts,
        overlays,
        features,
        browser,
        remote_hosts,
        browser_host,
        browser_routes,
        sync,
        secrets,
        presets,
        workspaces,
    } = Config::default();
    Ok(Config {
        version: section(rows, "version")?.unwrap_or(version),
        window: section(rows, "window")?.unwrap_or(window),
        appearance: section(rows, "appearance")?.unwrap_or(appearance),
        shortcuts: section(rows, "shortcuts")?.unwrap_or(shortcuts),
        overlays: section(rows, "overlays")?.unwrap_or(overlays),
        features: section(rows, "features")?.unwrap_or(features),
        browser: section(rows, "browser")?.unwrap_or(browser),
        remote_hosts: section(rows, "remote_hosts")?.unwrap_or(remote_hosts),
        browser_host: section(rows, "browser_host")?.unwrap_or(browser_host),
        browser_routes: read_browser_routes(rows, browser_routes)?,
        sync: section(rows, "sync")?.unwrap_or(sync),
        secrets: section(rows, "secrets")?.unwrap_or(secrets),
        presets: scrubbed_section(rows, "presets")?.unwrap_or(presets),
        workspaces: scrubbed_section(rows, "workspaces")?.unwrap_or(workspaces),
    })
}

fn json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|error| Error::Config(format!("settings section: {error}")))
}

fn section<T: DeserializeOwned>(rows: &BTreeMap<String, String>, name: &str) -> Result<Option<T>> {
    let Some(data) = rows.get(name) else {
        return Ok(None);
    };
    serde_json::from_str(data)
        .map(Some)
        .map_err(|error| Error::State(format!("settings section {name} cannot be read: {error}")))
}

fn scrubbed_section<T: DeserializeOwned>(rows: &BTreeMap<String, String>, name: &str) -> Result<Option<T>> {
    let Some(data) = rows.get(name) else {
        return Ok(None);
    };
    let scrubbed = crate::retired_panel_kinds::json_without_retired(name, data);
    serde_json::from_str(&scrubbed)
        .map(Some)
        .map_err(|error| Error::State(format!("settings section {name} cannot be read: {error}")))
}

#[cfg(test)]
mod tests {
    use super::{BROWSER_DEFAULT_ROUTE, decode, encode, section};
    use crate::browser::route::{BrowserRoute, DIRECT};
    use crate::config::{Config, PresetConfig, WorkspaceConfig};
    use crate::panel::{PanelKind, PanelResume};
    use std::collections::BTreeMap;

    fn rows(config: &Config) -> BTreeMap<String, String> {
        encode(config)
            .expect("encode")
            .into_iter()
            .map(|row| (row.section.to_string(), row.data))
            .collect()
    }

    #[test]
    fn every_section_round_trips() {
        let mut config = Config::default();
        config.window.width = 1234.0;
        config.appearance.theme = crate::config::AppearanceTheme::Light;
        config.presets.push(PresetConfig {
            name: "Custom".to_string(),
            alias: Some("cu".to_string()),
            kind: PanelKind::Shell,
            command: Some("/bin/zsh".to_string()),
            args: vec!["-l".to_string()],
            resume: PanelResume::Fresh,
            ssh_connection: None,
        });
        config.workspaces.push(WorkspaceConfig {
            name: "Work".to_string(),
            color: None,
            cwd: Some("/work".to_string()),
            position: None,
            terminals: Vec::new(),
        });

        let decoded = decode(&rows(&config)).expect("decode");

        assert_eq!(decoded.to_yaml().expect("yaml"), config.to_yaml().expect("yaml"));
    }

    #[test]
    fn named_browser_routes_survive_a_store_round_trip() {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct LegacyRoute {
            name: String,
            proxy: String,
        }

        let mut config = Config::default();
        config.browser_routes.0.push(BrowserRoute {
            name: "office".into(),
            proxy: "socks5://127.0.0.1:1080".into(),
            is_default: true,
        });

        let stored = rows(&config);
        let decoded = decode(&stored).expect("decode");
        assert_eq!(decoded.browser_routes, config.browser_routes);
        assert_eq!(decoded.browser_routes.default_name(), "office");
        assert_eq!(stored[BROWSER_DEFAULT_ROUTE], r#""office""#);
        assert!(decoded.to_yaml().expect("export").contains("default: true"));

        let legacy: Vec<LegacyRoute> = serde_json::from_str(&stored["browser_routes"]).expect("older reader");
        assert_eq!(legacy.len(), 1);
        assert_eq!(legacy[0].name, "office");
        assert_eq!(legacy[0].proxy, "socks5://127.0.0.1:1080");

        config.browser_routes.select_default(DIRECT).expect("clear");
        let cleared = rows(&config);
        assert_eq!(cleared["browser_routes"], stored["browser_routes"]);
        assert_eq!(decode(&cleared).expect("decode").browser_routes.default_name(), DIRECT);
        assert_eq!(cleared[BROWSER_DEFAULT_ROUTE], r#""direct""#);
    }

    #[test]
    fn legacy_route_lists_and_removal_of_the_selected_row_keep_other_settings() {
        let mut config = Config::default();
        config.window.width = 1240.0;
        let mut stored = rows(&config);
        stored.remove(BROWSER_DEFAULT_ROUTE);
        assert!(decode(&stored).expect("no routes").browser_routes.is_empty());
        stored.insert(
            "browser_routes".into(),
            r#"[{"name":"lab","proxy":"http://proxy.test:8080"}]"#.into(),
        );
        let legacy = decode(&stored).expect("legacy route list");
        assert_eq!(legacy.browser_routes.default_name(), DIRECT);

        stored.insert(BROWSER_DEFAULT_ROUTE.into(), r#""office""#.into());
        let edited = decode(&stored).expect("a legacy writer removed the selected route");
        assert_eq!(edited.browser_routes.default_name(), DIRECT);
        assert_eq!(edited.browser_routes, legacy.browser_routes);
        assert_eq!(edited.window, config.window);
        assert_eq!(rows(&edited)[BROWSER_DEFAULT_ROUTE], r#""direct""#);
    }

    #[test]
    fn a_named_remote_browser_host_survives_a_store_round_trip() {
        let mut config = Config::default();
        config.browser_host.ssh_target = Some("browser-vm".to_string());
        config.browser_host.profile = Some("mail".to_string());

        let stored = rows(&config);
        let decoded = decode(&stored).expect("decode");

        assert_eq!(decoded.browser_host, config.browser_host);
        assert!(
            stored["browser_host"].contains("browser-vm"),
            "the entry is one row of the store"
        );
    }

    #[test]
    fn sync_section_survives_a_store_round_trip() {
        let mut config = Config::default();
        config.sync.enabled = true;
        config.sync.hub_url = "ws://127.0.0.1:8787/sync".to_string();
        config.sync.display_name = "Studio Box".to_string();
        let stored = rows(&config);
        let decoded = decode(&stored).expect("decode");
        assert_eq!(decoded.sync, config.sync);
        assert!(stored["sync"].contains("Studio Box"));
    }

    #[test]
    fn a_missing_section_uses_its_default() {
        let config = Config::default();
        let mut stored = rows(&config);
        stored.remove("window");

        let decoded = decode(&stored).expect("decode");

        assert_eq!(
            decoded.window.width,
            Config::default().window.width,
            "a missing section keeps the default"
        );
        assert_eq!(decoded.presets.len(), config.presets.len());
    }

    #[test]
    fn an_unknown_section_is_ignored() {
        let config = Config::default();
        let mut stored = rows(&config);
        stored.insert("from_a_newer_horizon".to_string(), "{}".to_string());

        assert!(decode(&stored).is_ok(), "an unknown section does not stop the read");
    }

    #[test]
    fn a_section_of_the_wrong_shape_is_a_readable_error() {
        let config = Config::default();
        let mut stored = rows(&config);
        stored.insert("window".to_string(), "\"not an object\"".to_string());

        let error = decode(&stored).expect_err("a section of the wrong shape fails");

        assert!(
            error.to_string().contains("settings section window"),
            "the error names the section: {error}"
        );
        assert!(section::<u32>(&stored, "version").is_ok(), "other sections still read");
    }

    #[test]
    fn retired_setup_board_presets_and_workspace_panels_are_dropped_on_decode() {
        let config = Config::default();
        let mut stored = rows(&config);
        stored.insert(
            "presets".to_string(),
            r#"[{"name":"Setup","kind":"setup_board"},{"name":"Markdown","kind":"editor"},{"name":"Git Changes","kind":"git_changes"},{"name":"Usage","kind":"usage"},{"name":"Shell","kind":"shell"}]"#.to_string(),
        );
        stored.insert(
            "workspaces".to_string(),
            r#"[{"name":"Work","terminals":[{"name":"Setup","kind":"setup_board"},{"name":"Notes","kind":"editor"},{"name":"Diff","kind":"git_changes"},{"name":"Usage","kind":"usage"},{"name":"Shell","kind":"shell"}]}]"#
                .to_string(),
        );

        let decoded = decode(&stored).expect("retired panel entries decode cleanly");

        assert_eq!(decoded.presets.len(), 1);
        assert_eq!(decoded.presets[0].name, "Shell");
        assert_eq!(decoded.presets[0].kind, PanelKind::Shell);
        assert_eq!(decoded.workspaces.len(), 1);
        assert_eq!(decoded.workspaces[0].terminals.len(), 1);
        assert_eq!(decoded.workspaces[0].terminals[0].name, "Shell");
        assert_eq!(decoded.workspaces[0].terminals[0].kind, PanelKind::Shell);
    }
}
