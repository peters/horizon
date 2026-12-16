//! Explicit consent for test access on the selected home.
use super::{Edit, Error, HomePage, Snapshot, TestAccess, secrets, theme, widgets};
use egui::Ui;
use horizon_core::named_secrets::{NamedSecretState, NamedSecretWorkbench};
use horizon_core::remote_browser_credential::{
    CredentialWorkbench, RemoteCredentialError,
    test_access::{SavedTestAccount, TEST_PROFILE, TestAccount, TestScope, is_test_keychain_profile},
};
use horizon_core::sync::home_settings::{
    HOME_TEST_CONNECTIONS_VERSION, HomeTestConnections, HomeTestNames, TestSource,
};
use horizon_core::{Config, browser::remote::RemoteProviderProfile};
use std::sync::mpsc::{Receiver, TryRecvError};
use zeroize::Zeroizing;

#[derive(Clone, PartialEq, Default)]
enum Choice {
    Home(HomeTestNames),
    Local(HomeTestNames),
    Store(String, Box<RemoteProviderProfile>),
    #[default]
    Enter,
    Withdraw,
}

impl Choice {
    fn label(&self, home: &str) -> String {
        match self {
            Self::Home(names) => format!("Horizon Secrets on {home} · {} + {}", names.username, names.access_key),
            Self::Local(names) => format!(
                "Horizon Secrets on this device · {} + {}",
                names.username, names.access_key
            ),
            Self::Store(profile, _) => format!("Keyring on this device · {profile}"),
            Self::Enter => "Enter an account for this home".into(),
            Self::Withdraw => "Disconnect".into(),
        }
    }
}

fn pairs<'a>(
    names: impl Iterator<Item = &'a str>,
    present: impl Fn(&str) -> bool,
) -> impl Iterator<Item = HomeTestNames> {
    names.filter_map(move |name| {
        let prefix = name.strip_suffix("BROWSERSTACK_USERNAME")?;
        let pair = HomeTestNames {
            username: name.into(),
            access_key: format!("{prefix}BROWSERSTACK_ACCESS_KEY"),
        };
        (pair.is_test_pair() && present(&pair.username) && present(&pair.access_key)).then_some(pair)
    })
}

fn home_pairs(snapshot: &Snapshot) -> impl Iterator<Item = HomeTestNames> {
    let set = &snapshot.secrets;
    pairs(set.iter().map(|row| row.name.as_str()), move |name| {
        set.iter().any(|row| row.name == name && row.present)
    })
}

fn sources(
    snapshot: &Snapshot,
    config: Option<&Config>,
    vault: &NamedSecretWorkbench,
    confirmed: &[HomeTestNames],
) -> Vec<Choice> {
    let mut list = home_pairs(snapshot).map(Choice::Home).collect::<Vec<_>>();
    if let Some(config) = config {
        let names = &config.secrets.names;
        let local = pairs(names.iter().map(String::as_str), |name| {
            names.iter().any(|n| n == name)
                && match vault.state_of(name) {
                    NamedSecretState::Present => true,
                    NamedSecretState::Checking => confirmed
                        .iter()
                        .any(|pair| name == pair.username || name == pair.access_key),
                    _ => false,
                }
        });
        list.extend(local.map(Choice::Local));
        for (alias, profile) in &config.browser.remote.providers {
            if is_test_keychain_profile(profile) {
                list.push(Choice::Store(alias.clone(), Box::new(profile.clone())));
            }
        }
    }
    list.push(Choice::Enter);
    list
}

enum Reading {
    Keychain(SavedTestAccount),
    Secrets(Receiver<Option<TestAccount>>, std::time::Instant),
}

#[derive(Default)]
pub(super) struct Form {
    choice: Choice,
    confirmed: Vec<HomeTestNames>,
    web: bool,
    apps: bool,
    remember: bool,
    user: Zeroizing<String>,
    key: Zeroizing<String>,
    pending: Option<Reading>,
    error: Option<&'static str>,
}

impl Form {
    // Keep confirmed names through the periodic refresh. The worker must
    // still read and validate both values for each individual grant.
    fn options(&mut self, snapshot: &Snapshot, config: Option<&Config>, vault: &NamedSecretWorkbench) -> Vec<Choice> {
        let choices = sources(snapshot, config, vault, &self.confirmed);
        self.confirmed.clear();
        self.confirmed.extend(choices.iter().filter_map(|choice| match choice {
            Choice::Local(names) => Some(names.clone()),
            _ => None,
        }));
        choices
    }

    fn new(snapshot: &Snapshot, config: Option<&Config>, vault: &NamedSecretWorkbench) -> Self {
        let mut form = Self::default();
        form.choice = form
            .options(snapshot, config, vault)
            .into_iter()
            .next()
            .unwrap_or_default();
        form
    }

    pub(super) const fn reading(&self) -> bool {
        self.pending.is_some()
    }

    fn scope(&self) -> Option<TestScope> {
        match (self.web, self.apps) {
            (true, true) => Some(TestScope::Both),
            (true, false) => Some(TestScope::Websites),
            (false, true) => Some(TestScope::Apps),
            _ => None,
        }
    }

    fn grant(
        &mut self,
        credentials: &mut CredentialWorkbench,
        vault: &NamedSecretWorkbench,
    ) -> Result<Option<TestSource>, RemoteCredentialError> {
        match &self.choice {
            Choice::Home(names) if self.remember => Ok(Some(TestSource::Remember(names.clone()))),
            Choice::Home(names) => Ok(Some(TestSource::Home(names.clone()))),
            Choice::Withdraw => Ok(Some(TestSource::Disconnect)),
            Choice::Local(names) => {
                self.pending = Some(Reading::Secrets(
                    vault.test_account(names.clone()),
                    std::time::Instant::now(),
                ));
                Ok(None)
            }
            Choice::Store(_, profile) => {
                self.pending = Some(Reading::Keychain(SavedTestAccount::request(profile, credentials)?));
                Ok(None)
            }
            Choice::Enter => {
                let take = |value: &mut Zeroizing<String>| Zeroizing::new(std::mem::take(&mut **value).into_bytes());
                TestAccount::new(take(&mut self.user), take(&mut self.key))
                    .map(TestSource::Pair)
                    .map(Some)
            }
        }
    }

    fn poll(&mut self, credentials: &CredentialWorkbench) -> Result<Option<TestSource>, RemoteCredentialError> {
        let result = match &mut self.pending {
            Some(Reading::Keychain(read)) => read.poll(credentials),
            Some(Reading::Secrets(_, started)) if started.elapsed() >= std::time::Duration::from_secs(30) => {
                Some(Err(RemoteCredentialError::Missing))
            }
            Some(Reading::Secrets(rx, _)) => match rx.try_recv() {
                Ok(Some(pair)) => Some(Ok(pair)),
                Err(TryRecvError::Empty) => None,
                _ => Some(Err(RemoteCredentialError::Missing)),
            },
            None => None,
        };
        if let Some(result) = result {
            self.pending = None;
            return result.map(TestSource::Pair).map(Some);
        }
        Ok(None)
    }

    fn answer(&mut self, result: Result<Option<TestSource>, RemoteCredentialError>) -> Option<Edit> {
        match result {
            Ok(Some(source)) => Some(Edit::Tests {
                scope: self.scope()?,
                source,
            }),
            Ok(None) => None,
            Err(error) => {
                self.error = Some(match error {
                    RemoteCredentialError::Locked => "Unlock the keyring on this device and try again.",
                    RemoteCredentialError::StoreUnavailable | RemoteCredentialError::Checking => {
                        "The keyring on this device is unavailable. Unlock it or choose another account."
                    }
                    RemoteCredentialError::Missing => {
                        "The saved account changed or is incomplete. Check the source and try again."
                    }
                    _ => "Check the username and access key, then try again.",
                });
                None
            }
        }
    }

    fn choices(&mut self, ui: &mut Ui, choices: &[Choice], home: &str) {
        for source in choices {
            if ui.radio(self.choice == *source, source.label(home)).clicked() && self.choice != *source {
                self.choice = source.clone();
                self.error = None;
                self.remember = false;
                self.user = Zeroizing::default();
                self.key = Zeroizing::default();
            }
        }
        if self.choice == Choice::Enter {
            ui.label("Username");
            secrets::value_field(ui, &mut self.user, "test-user", ui.available_width());
            ui.label("Access key");
            secrets::value_field(ui, &mut self.key, "test-key", ui.available_width());
        }
    }

    fn lifetime(&mut self, ui: &mut Ui, status: HomeTestConnections) {
        if status.can_remember && matches!(self.choice, Choice::Home(_)) {
            ui.checkbox(&mut self.remember, "Keep access after restart");
        } else {
            self.remember = false;
            ui.weak(if status.can_remember {
                "For access after restart, save BROWSERSTACK_USERNAME and BROWSERSTACK_ACCESS_KEY in Home → Secrets, then select that pair."
            } else {
                "Update Horizon on this home to keep access after restart."
            });
        }
    }

    fn summary(&self, home: &str) -> String {
        let products = match self.scope() {
            Some(TestScope::Websites) => "websites",
            Some(TestScope::Apps) => "iPhone and Android apps",
            Some(TestScope::Both) => "websites and apps",
            None => return "Select at least one product.".into(),
        };
        if self.choice == Choice::Withdraw {
            return format!(
                "Disconnect {products} on {home}? This stays in effect after restart. Saved accounts, environment variables and running tests stay unchanged."
            );
        }
        let duration = if self.remember {
            "until you disconnect"
        } else {
            "until Horizon restarts there"
        };
        format!("Allow {home} to use this account for {products} {duration}. No upload or test starts.")
    }

    fn consent(&mut self, ui: &mut Ui, home: &str, status: HomeTestConnections, choices: &[Choice]) -> bool {
        let revoke = self.choice == Choice::Withdraw;
        if !revoke {
            self.choices(ui, choices, home);
        }
        ui.add_space(6.);
        let web = status.websites || status.web_remembered;
        let apps = status.apps || status.apps_remembered;
        ui.add_enabled_ui(!revoke || web, |ui| {
            ui.checkbox(&mut self.web, "Websites · Automate");
        });
        ui.add_enabled_ui(!revoke || apps, |ui| {
            ui.checkbox(&mut self.apps, "iPhone and Android apps · App Automate");
        });
        if !revoke {
            ui.add_space(8.);
            self.lifetime(ui, status);
        }
        ui.add_space(6.);
        ui.label(self.summary(home));
        if !revoke {
            if self.remember {
                ui.weak("The account stays in Home → Secrets. New agents there can still receive the original variables. Approve access again if the pair changes.");
            } else if matches!(self.choice, Choice::Home(_) | Choice::Local(_)) {
                ui.label("This copies the current pair once. New agents can still receive the original variables until you remove them in Secrets.");
            } else if matches!(self.choice, Choice::Store(..)) {
                ui.label("Only this account will be copied once. The original stays in the keyring.");
            }
            if self.web && web || self.apps && apps {
                ui.colored_label(
                    theme::FG_SOFT(),
                    "This replaces the account and duration for the selected products only.",
                );
            }
        }
        if let Some(error) = self.error {
            ui.colored_label(theme::PALETTE_RED(), error);
        }
        ui.add_space(6.);
        let ready =
            self.scope().is_some() && (self.choice != Choice::Enter || !self.user.is_empty() && !self.key.is_empty());
        if revoke {
            widgets::danger_button_enabled(ui, &format!("Disconnect on {home}"), ready).clicked()
        } else {
            widgets::primary_button(ui, &format!("Allow on {home}"), ready).clicked()
        }
    }
}

fn managed(status: HomeTestConnections) -> bool {
    status.websites || status.apps || status.web_remembered || status.apps_remembered
}

fn test_products(ui: &mut Ui, card: &mut widgets::CardScope, status: HomeTestConnections, saved: bool) {
    for (product, profile, granted, remembered, existing) in [
        (
            "Automate · Websites",
            Some(TEST_PROFILE),
            status.websites,
            status.web_remembered,
            status.web_configured,
        ),
        (
            "App Automate · iPhone and Android",
            None,
            status.apps,
            status.apps_remembered,
            status.app_environment,
        ),
    ] {
        let (text, note) = match (granted, remembered, existing) {
            (true, true, _) => ("Connected", "Until disconnected · Access continues after restart."),
            (true, false, _) => ("Connected", "Until restart · Closing this window keeps access."),
            (false, true, _) => (
                "Needs access",
                "Check the account in Home → Secrets, then choose Change access or Disconnect.",
            ),
            (false, false, _) if saved => (
                "Saved on home",
                "Choose the saved account below to grant access for this product.",
            ),
            (false, false, true) => ("Setup found", "Check access to see whether this home can run tests."),
            (false, false, false) => ("No account", "Connect when you are ready to test."),
        };
        let profile_note = match profile {
            Some(name) if granted => Some(format!("Profile {name} · {note}")),
            Some(name) if remembered => Some(format!("Profile {name} cannot read credentials. {note}")),
            _ => None,
        };
        let note = profile_note.as_deref().unwrap_or(note);
        card.setting_row(ui, product, note, None, 115., |ui| {
            widgets::status_tag(
                ui,
                text,
                if granted {
                    theme::PALETTE_GREEN()
                } else {
                    theme::FG_SOFT()
                },
            );
        });
    }
}

fn check_access(ui: &mut Ui, home: &str, can_check: bool, pending: bool, rows: &[TestAccess]) -> bool {
    let mut check = false;
    widgets::card(ui, "TEST ACCESS", None, |ui, card| {
        if !can_check {
            card.note_row(
                ui,
                "Update the home to check access here. You can run horizon test-capabilities on the home.",
            );
            return;
        }
        let label = if pending { "Checking…" } else { "Check access" };
        let note = "Check both plans for access and free slots. No device starts.";
        card.setting_row(ui, home, note, None, 115., |ui| {
            check = widgets::secondary_button(ui, label).clicked();
        });
        if !rows.is_empty() && !pending {
            super::super::remote_browsers::display_test_rows(ui, card, rows.iter());
        }
    });
    check
}

impl HomePage {
    pub(in crate::app::settings) fn render_connections(
        &mut self,
        ui: &mut Ui,
        config: Option<&Config>,
        credentials: &mut CredentialWorkbench,
        vault: &mut NamedSecretWorkbench,
    ) {
        if let Some(error) = self.error {
            ui.label(error.to_string());
            if error == Error::Failed {
                ui.label("If Horizon Secrets is unavailable on the home, restore access there, then choose Reload.");
            } else if error == Error::Invalid {
                ui.label("Check the saved pair and the web profile on this home, then choose Reload.");
            }
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            ui.label("Reading settings from home…");
            return;
        };
        let Some(status) = snapshot.tests.filter(|t| t.version == HOME_TEST_CONNECTIONS_VERSION) else {
            ui.label("Update Horizon on this home and reconnect to manage test accounts.");
            return;
        };
        let Some(home) = self.home.as_ref().map(|h| h.name.as_str()) else {
            return;
        };
        credentials.poll();
        vault.poll();
        let options = if let Some(form) = self.connection.as_mut() {
            form.options(snapshot, config, vault)
        } else {
            Vec::new()
        };
        if config.is_none() {
            ui.label("Save or discard local changes to use a saved account from this device.");
        }
        let mut cancel = false;
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            if self.connection.is_none() {
                if check_access(ui, home, status.can_check, self.pending.is_some(), &self.test_rows) {
                    self.action = Some(Edit::CheckTests);
                }
                ui.add_space(12.);
            }
            widgets::card(ui, "BROWSERSTACK", None, |ui, card| {
                let saved = if self.connection.is_some() {
                    options.iter().any(|source| matches!(source, Choice::Home(_)))
                } else {
                    home_pairs(snapshot).next().is_some()
                };
                if self.test_rows.is_empty() || self.connection.is_some() || managed(status) || saved {
                    test_products(ui, card, status, saved);
                }
                card.body_row(ui, |ui| {
                    if let Some(form) = self.connection.as_mut() {
                        if form.choice != Choice::Withdraw && !options.contains(&form.choice) {
                            ui.label("The source changed. Cancel and select the account again.");
                            form.pending = None;
                        } else if form.reading() {
                            ui.label("Waiting for the account on this device…");
                            let response = form.poll(credentials);
                            self.action = form.answer(response);
                        } else if form.consent(ui, home, status, &options) {
                            let response = form.grant(credentials, vault);
                            self.action = form.answer(response);
                            ui.ctx().request_repaint();
                        }
                        if widgets::secondary_button(ui, "Cancel").clicked() {
                            cancel = true;
                        }
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            let managed = managed(status);
                            let label = if managed { "Change access" } else { "Connect account" };
                            if widgets::primary_button(ui, label, true).clicked() {
                                self.connection = Some(Form::new(snapshot, config, vault));
                            }
                            if managed && widgets::secondary_button(ui, "Disconnect").clicked() {
                                self.connection = Some(Form {
                                    choice: Choice::Withdraw,
                                    web: status.websites || status.web_remembered,
                                    apps: status.apps || status.apps_remembered,
                                    ..Form::default()
                                });
                            }
                        });
                    }
                });
            });
        });
        if cancel {
            self.connection = None;
            self.action = None;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_egui::DiscardTextures;
    use egui::{Context, RawInput, Rect, Shape, pos2, vec2};

    #[test]
    fn sync_test_account_choices_require_a_matching_pair_and_explicit_scope() {
        let names = [
            "QA_BROWSERSTACK_USERNAME",
            "BROWSERSTACK_USERNAME",
            "OTHER",
            "PASSWORD",
            "BROWSERSTACK_ACCESS_KEY",
        ];
        let choices = pairs(names.into_iter(), |name| names.contains(&name)).collect::<Vec<_>>();
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].username, "BROWSERSTACK_USERNAME");
        let mut snapshot = Snapshot::default();
        for name in names {
            snapshot
                .secrets
                .push(horizon_core::sync::home_settings::HomeSecretStatus {
                    name: name.into(),
                    present: true,
                });
        }
        assert_eq!(home_pairs(&snapshot).collect::<Vec<_>>(), choices);
        snapshot.secrets.last_mut().expect("access key").present = false;
        assert!(home_pairs(&snapshot).next().is_none());
        assert_eq!(Form::default().scope(), None);
        assert_eq!(
            Form {
                apps: true,
                ..Form::default()
            }
            .scope(),
            Some(TestScope::Apps)
        );
    }

    #[test]
    fn sync_test_remember_is_opt_in_for_home_pairs_and_never_grants_both_implicitly() {
        use horizon_core::named_secrets::{NamedSecretVault, SecretStore};
        use horizon_core::remote_browser_credential::FakeCredentialStore;
        let names = HomeTestNames {
            username: "QA_BROWSERSTACK_USERNAME".into(),
            access_key: "QA_BROWSERSTACK_ACCESS_KEY".into(),
        };
        let vault = NamedSecretVault::from_memory(SecretStore::in_memory().expect("vault"));
        let bench = NamedSecretWorkbench::spawn(vault.into(), &[], None);
        let mut credentials = CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))));
        let mut form = Form {
            choice: Choice::Home(names.clone()),
            web: true,
            ..Default::default()
        };
        assert!(!form.remember);
        assert!(matches!(
            form.grant(&mut credentials, &bench),
            Ok(Some(TestSource::Home(_)))
        ));
        form.remember = true;
        let response = form.grant(&mut credentials, &bench);
        assert!(matches!(
            form.answer(response),
            Some(Edit::Tests {
                scope: TestScope::Websites,
                source: TestSource::Remember(_)
            })
        ));
        assert!(
            form.summary("Office")
                .contains("Office to use this account for websites until you disconnect")
        );
        let supported = HomeTestConnections {
            can_remember: true,
            ..Default::default()
        };
        let ctx = Context::default();
        for (choice, status, eligible) in [
            (Choice::Home(names.clone()), supported, true),
            (Choice::Local(names.clone()), supported, false),
            (Choice::Enter, supported, false),
            (Choice::Home(names), HomeTestConnections::default(), false),
        ] {
            form.choice = choice;
            form.remember = true;
            let out = ctx
                .run_ui(RawInput::default(), |ui| form.lifetime(ui, status))
                .discard_textures();
            assert_eq!(form.remember, eligible);
            assert_eq!(
                out.shapes
                    .iter()
                    .any(|s| { matches!(&s.shape, Shape::Text(t) if t.galley.text() == "Keep access after restart") }),
                eligible
            );
        }
    }

    #[test]
    fn sync_test_local_grant_survives_a_refresh_between_consent_and_the_reply() {
        use horizon_core::named_secrets::{NamedSecretVault, SecretStore};
        use horizon_core::remote_browser_credential::FakeCredentialStore;
        use std::{
            sync::Arc,
            time::{Duration, Instant},
        };

        fn settle(vault: &mut NamedSecretWorkbench) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while vault.is_busy() && Instant::now() < deadline {
                vault.poll();
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(!vault.is_busy());
        }

        let mut config = Config::default();
        config.secrets.names = vec!["BROWSERSTACK_USERNAME".into(), "BROWSERSTACK_ACCESS_KEY".into()];
        let names = config.secrets.secret_names();
        let store = SecretStore::in_memory().expect("private store");
        for name in &config.secrets.names {
            store.write(&format!("named/{name}"), b"fixture").expect("seed");
        }
        let vault = Arc::new(NamedSecretVault::from_memory(store));
        let mut bench = NamedSecretWorkbench::spawn(vault, &names, None);
        let snapshot = Snapshot::default();
        let mut credentials = CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))));
        settle(&mut bench);
        let mut form = Form::new(&snapshot, Some(&config), &bench);
        form.apps = true;
        assert!(matches!(form.choice, Choice::Local(_)));
        assert!(form.grant(&mut credentials, &bench).expect("start").is_none());
        bench.refresh(&names);
        assert!(form.options(&snapshot, Some(&config), &bench).contains(&form.choice));
        assert!(form.reading());
        assert!(!matches!(
            Form::new(&snapshot, Some(&config), &bench).choice,
            Choice::Local(_)
        ));
        settle(&mut bench);
        let answer = form.poll(&credentials);
        assert!(matches!(
            form.answer(answer),
            Some(Edit::Tests {
                scope: TestScope::Apps,
                source: TestSource::Pair(_)
            })
        ));
        bench.vault().remove(&names[0]).expect("remove one value");
        bench.refresh(&names);
        settle(&mut bench);
        assert!(!form.options(&snapshot, Some(&config), &bench).contains(&form.choice));
    }

    #[test]
    fn sync_test_connections_distinguish_a_live_grant_from_settings_left_after_restart() {
        let ctx = Context::default();
        for width in [340., 750.] {
            for (connected, remembered, saved) in [
                (true, false, false),
                (false, false, false),
                (true, true, true),
                (false, true, false),
                (false, false, true),
            ] {
                let raw = RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(width, 850.))),
                    ..Default::default()
                };
                let status = HomeTestConnections {
                    websites: connected,
                    apps: connected,
                    web_configured: true,
                    can_remember: true,
                    web_remembered: remembered,
                    ..HomeTestConnections::default()
                };
                let out = ctx
                    .run_ui(raw, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            widgets::card(ui, "BROWSERSTACK", None, |ui, card| {
                                test_products(ui, card, status, saved);
                            });
                        });
                    })
                    .discard_textures();
                let labels = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        Shape::Text(t) => Some(t.galley.text()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                assert_eq!(managed(status), connected || remembered);
                if connected {
                    assert_eq!(labels.matches("Connected").count(), 2, "{width} {labels}");
                    assert_eq!(labels.matches("Until restart").count(), if remembered { 1 } else { 2 });
                    assert_eq!(labels.contains("Until disconnected"), remembered);
                    assert!(labels.contains(TEST_PROFILE), "{width} {labels}");
                    assert!(!labels.contains("Setup found"));
                } else if saved {
                    assert_eq!(labels.matches("Saved on home").count(), 2);
                    assert!(!labels.contains("No account") && !labels.contains("Connected"));
                } else {
                    assert!(!labels.contains("Connected"));
                    assert_eq!(labels.contains("Setup found"), !remembered);
                    assert_eq!(labels.contains("Needs access"), remembered);
                    assert_eq!(labels.contains("Home → Secrets"), remembered);
                    assert_eq!(labels.contains(TEST_PROFILE), remembered);
                    assert!(labels.contains("No account"));
                }
            }
        }
    }

    #[test]
    fn sync_test_confirmation_shows_the_home_and_products_and_hides_both_values() {
        let mut form = Form {
            user: Zeroizing::new("hidden-username".into()),
            key: Zeroizing::new("hidden-key".into()),
            apps: true,
            ..Form::default()
        };
        let ctx = Context::default();
        for width in [340., 750.] {
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(width, 850.))),
                ..Default::default()
            };
            let out = ctx
                .run_ui(raw, |ui| {
                    assert!(!form.consent(ui, "Studio", HomeTestConnections::default(), &[Choice::Enter]));
                })
                .discard_textures();
            let labels = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" ");
            assert!(labels.contains("Allow on Studio"));
            assert!(labels.contains("App Automate"));
            assert!(!labels.contains("hidden-"));
        }
    }
}
