//! Host bridge for browser VM requests from MCP. A provider run takes minutes, so a
//! request is answered as soon as its run is recorded, and the caller polls `status`.
//! Every run happens on its own thread: no provider request or record write reaches the
//! UI thread.
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use horizon_core::browser::manifest::provider_usage::{
    BrowserVmAction, BrowserVmProvider, BrowserVmRequest, UsageRequest,
};
use horizon_core::cloud_runtime::{
    Cancellation,
    browser_vm::{self, Deploy, Operation, Phase, Provider, Status},
    settings::Settings,
};
use serde_json::{Value, json};

use super::HorizonApp;

/// Why a build with cloud support that has none set up refuses a run.
const UNAVAILABLE: &str = "browser_vm_unavailable: cloud support is not set up on this Horizon";

/// The requests of this Horizon that are on their own thread.
#[derive(Default)]
pub(super) struct State {
    jobs: Vec<Job>,
}

struct Job {
    /// The tool request whose answer goes back through the provider usage queue. A request
    /// of the Settings window has no caller to answer.
    tool: Option<UsageRequest>,
    /// The request this job runs, so its answer reaches the Settings section too.
    action: BrowserVmRequest,
    answers: Receiver<Answer>,
    cancel: Cancellation,
    /// Whether this job runs provider work, so a second one must wait for it.
    mutating: bool,
    finished: bool,
}

impl Drop for Job {
    fn drop(&mut self) {
        // A job dropped with a run in flight stops at its next provider step instead of
        // renting on while nobody reads the answer.
        self.cancel.cancel();
    }
}

enum Answer {
    /// The run is recorded, with the phase it starts in.
    Begun(Result<Status, String>),
    /// The run ended, with the phase it reached.
    Finished,
}

impl State {
    /// Whether a provider run of this Horizon is in flight.
    pub(super) fn running(&self) -> bool {
        self.jobs.iter().any(|job| job.mutating)
    }
}

/// Why a request waits, or nothing when it may start. A read touches nothing, so it is
/// never refused while a run is in flight: reading the phase is how the caller watches
/// that run.
fn refusal(action: BrowserVmAction, running: bool) -> Option<&'static str> {
    (running && runs_provider(action))
        .then_some("browser_vm_busy: a browser VM run is already in progress; read its status")
}

/// Whether this action runs provider work. Only these wait for each other, and only these
/// answer with the phase of a run that is still going.
fn runs_provider(action: BrowserVmAction) -> bool {
    action != BrowserVmAction::Status
}

impl HorizonApp {
    /// Starts a browser VM request of a tool on its own thread, or refuses it as text.
    pub(in crate::app) fn queue_browser_vm(&mut self, request: UsageRequest, ctx: &egui::Context) {
        let Some(action) = request.browser_vm.clone() else {
            return;
        };
        self.start_browser_vm(Some(request), action, ctx);
    }

    /// Starts a browser VM request of the Settings window. It shares the queue, the refusals
    /// and the run threads of a tool request; only the reply target differs, because no
    /// caller waits for it.
    pub(in crate::app) fn queue_settings_browser_vm(&mut self, action: BrowserVmRequest, ctx: &egui::Context) {
        self.start_browser_vm(None, action, ctx);
    }

    fn start_browser_vm(&mut self, tool: Option<UsageRequest>, action: BrowserVmRequest, ctx: &egui::Context) {
        let root = cloud_settings_root(self);
        let running = self.browser_create_host.provider_usage.browser_vm.running();
        if let Some(refusal) = refusal(action.action, running) {
            self.refuse_browser_vm(tool, refusal.to_owned());
            return;
        }
        let mutating = runs_provider(action.action);
        let (sender, answers) = channel();
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        let repaint = ctx.clone();
        let recorded = action.clone();
        std::thread::spawn(move || {
            // The home of the person is read on this thread: the ssh entry of the machine
            // lives in its `.ssh` folder, and no file of the UI thread is touched for it.
            let home = horizon_core::user_home_dir();
            let result = work(&root, home.as_deref(), &action, &worker_cancel, &mut run_provider);
            let _ = sender.send(Answer::Begun(result));
            repaint.request_repaint();
            let _ = sender.send(Answer::Finished);
            repaint.request_repaint();
        });
        self.browser_create_host.provider_usage.browser_vm.jobs.push(Job {
            tool,
            action: recorded,
            answers,
            cancel,
            mutating,
            finished: false,
        });
    }

    /// Answers every recorded run, and drops a job when its thread ended.
    pub(in crate::app) fn poll_browser_vm(&mut self, ctx: &egui::Context) {
        let mut answers = Vec::new();
        let mut finished = false;
        {
            let state = &mut self.browser_create_host.provider_usage.browser_vm;
            for job in &mut state.jobs {
                while let Ok(answer) = job.answers.try_recv() {
                    match answer {
                        Answer::Begun(result) => {
                            answers.push((job.tool.clone(), job.action.action, result));
                        }
                        Answer::Finished => job.finished = true,
                    }
                }
                finished |= job.finished;
            }
            state.jobs.retain(|job| !job.finished);
        }
        for (tool, action, result) in answers {
            match tool {
                Some(request) => self.answer_browser_vm(&request, result),
                None => self.show_browser_vm(action, result),
            }
        }
        if finished {
            // The phase a run ended in is in the record: read it once more.
            if let Some(editor) = self.settings.as_mut() {
                editor.browser_vm.read_again();
            }
            ctx.request_repaint();
        }
    }

    fn answer_browser_vm(&mut self, request: &UsageRequest, result: Result<Status, String>) {
        let mut answer = request.result(Vec::new(), None);
        match &result {
            Ok(status) => answer.browser_vm = Some(describe(status)),
            Err(error) => answer.error = Some(error.clone()),
        }
        self.publish_host_usage_result(answer, request.deadline_at_millis);
        let action = request
            .browser_vm
            .as_ref()
            .map_or(BrowserVmAction::Status, |request| request.action);
        self.show_browser_vm(action, result);
    }

    /// Shows the answer of one request in the Settings section, which is the only place a
    /// person reads the phase and the refusals.
    fn show_browser_vm(&mut self, action: BrowserVmAction, result: Result<Status, String>) {
        if let Some(editor) = self.settings.as_mut() {
            editor.browser_vm.absorb(action, result);
        }
    }

    /// Answers a request that was refused before any thread started.
    fn refuse_browser_vm(&mut self, tool: Option<UsageRequest>, reason: String) {
        match tool {
            Some(request) => self.answer_browser_vm(&request, Err(reason)),
            None => self.show_browser_vm(BrowserVmAction::Status, Err(reason)),
        }
    }
}

/// The provider run an action asks for, or nothing for a read.
fn operation(request: &BrowserVmRequest) -> Option<Operation> {
    Some(match request.action {
        BrowserVmAction::Status => return None,
        BrowserVmAction::Resume => Operation::Resume,
        BrowserVmAction::Stop => Operation::Stop,
        BrowserVmAction::Delete => Operation::Delete,
        BrowserVmAction::Deploy => Operation::Deploy(Deploy {
            provider: match request.provider {
                Some(BrowserVmProvider::Local) => Provider::Local,
                Some(BrowserVmProvider::Hetzner) | None => Provider::Hetzner,
            },
            image: request.image.clone().unwrap_or_default(),
            server_type: request.server_type.clone().unwrap_or_default(),
            location: request.location.clone().unwrap_or_default(),
            volume_gb: request.volume_gb.unwrap_or(browser_vm::DEFAULT_VOLUME_GB),
        }),
    })
}

/// Answers one request. A read answers the recorded phase and never reaches `run`; an
/// interrupted run is finished by an explicit deploy, stop or delete.
fn work(
    root: &Path,
    home: Option<&Path>,
    request: &BrowserVmRequest,
    cancel: &Cancellation,
    run: &mut dyn FnMut(&Path, Option<&Path>, &Cancellation),
) -> Result<Status, String> {
    let Some(mut operation) = operation(request) else {
        return browser_vm::status(root).map_err(|error| error.to_string());
    };
    // Every action that rents, stops, resumes or deletes reaches the provider and needs the
    // account settings; a read reaches only the record of this Horizon and needs none.
    // A deploy names the provider it starts, because a Horizon that never ran a browser VM has
    // no record to read. A stop, a resume or a delete names none: the record says whether the
    // machine is a container on this computer, and such a machine reaches no cloud settings.
    let local = match request.action {
        BrowserVmAction::Deploy => request.provider == Some(BrowserVmProvider::Local),
        _ => browser_vm::status(root).is_ok_and(|status| status.provider == Provider::Local),
    };
    let settings = (runs_provider(request.action) && !local)
        .then(|| run_settings(root))
        .transpose()?;
    if let Operation::Deploy(deploy) = &mut operation
        && deploy.location.is_empty()
        && deploy.provider == Provider::Hetzner
    {
        deploy.location = first_location(settings.as_ref())?;
    }
    let begun = browser_vm::begin(root, &operation).map_err(|error| error.to_string())?;
    if runs_provider(request.action) {
        run(root, home, cancel);
    }
    Ok(begun)
}

fn run_provider(root: &Path, home: Option<&Path>, cancel: &Cancellation) {
    // A stop and a delete report no step the person can act on, so their progress is read
    // from the record with `status`. The phase a run ends in is in that record too.
    let _ = browser_vm::run(root, home, cancel, &mut |_| {});
}

/// The cloud settings directory of the browser VM. A cloud board sets the root of the cloud
/// panel, but the browser VM reads its own settings, so it falls back to the home of this
/// Horizon when no cloud board runs. The home comes from the session store, which is the
/// home this process was started with, so a test never reads the home of the developer.
///
/// This names a path and reads nothing: the settings file is opened on the job thread.
fn cloud_settings_root(app: &HorizonApp) -> PathBuf {
    app.cloud_root()
        .unwrap_or_else(|| app.session_store.home().root().join("cloud"))
}

/// The cloud settings a provider run needs, read on the job thread. A missing file is the
/// typed refusal of a Horizon that has no cloud support, and a file that cannot be read says
/// so instead, because a person who broke the file must not be told to set cloud up again.
pub(in crate::app) fn run_settings(root: &Path) -> Result<Settings, String> {
    let path = root.join("settings.json");
    if !path.is_file() {
        return Err(UNAVAILABLE.to_owned());
    }
    Settings::load(&path)
        .map_err(|error| format!("browser_vm_settings_unreadable: the cloud settings cannot be read ({error})"))
}

/// The location a deploy uses when it names none: the first the Hetzner settings allow.
/// The location a deploy uses when it names none: the first the Hetzner settings allow.
/// The settings were already read on this thread by the run that asks.
fn first_location(settings: Option<&Settings>) -> Result<String, String> {
    let settings = settings.ok_or_else(|| UNAVAILABLE.to_owned())?;
    settings
        .hetzner
        .as_ref()
        .and_then(|hetzner| hetzner.locations.first().cloned())
        .ok_or_else(|| "browser_vm_unavailable: the Hetzner settings name no location; name one in the request".into())
}

/// The route of the Device panel of a ready machine: the SSH target that the record names,
/// which is the managed entry `horizon-browser-vm`, and the VNC address on the loopback of the
/// machine, which a panel reaches through that entry. The tool answer and the Settings section
/// name the same route. The entry carries the key and the host keys of the machine, so the
/// route names no key of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct DeviceRoute {
    pub host: String,
    pub user: String,
    pub vnc: String,
}

impl DeviceRoute {
    /// Whether the display sits on the loopback of this computer, which a panel opens directly
    /// and with no ssh hop. A rented machine's display is on the loopback of that machine.
    #[cfg(test)]
    pub(in crate::app) fn is_loopback(&self) -> bool {
        self.user.is_empty()
    }

    /// The route of `status`, or nothing unless a machine runs and the record names its host.
    ///
    /// A container on this computer publishes its display on the loopback, so its route is the
    /// address itself and needs no ssh hop; a rented machine's display sits on the loopback of
    /// that machine, which a panel reaches through the ssh entry.
    pub(in crate::app) fn of(status: &Status) -> Option<Self> {
        if status.phase != Phase::Ready {
            return None;
        }
        if let Some(address) = &status.vnc_address {
            return Some(Self {
                host: address.clone(),
                user: String::new(),
                vnc: address.clone(),
            });
        }
        let host = status.ssh_host()?;
        let user = status
            .ssh_target
            .as_deref()
            .and_then(|target| target.split_once('@'))
            .map_or("root", |(user, _)| user);
        Some(Self {
            host: host.to_string(),
            user: user.to_string(),
            vnc: browser_vm::VNC_ADDRESS.to_string(),
        })
    }
}

/// The answer of one browser VM request, as the tools read it.
fn describe(status: &Status) -> Value {
    let mut answer = json!({
        "phase": status.phase,
        "provider": status.provider,
        "vnc_address": status.vnc_address,
        "ssh_target": status.ssh_target,
        "ssh_note": status.ssh_note,
        "image": status.image,
        "server_type": status.server_type,
        "location": status.location,
        "volume_gb": status.volume_gb,
        "hourly_net": status.hourly_net,
        "error": status.error,
    });
    if let Some(route) = DeviceRoute::of(status) {
        answer["device_panel"] = match status.vnc_address {
            // A container of this computer: the panel takes the loopback endpoint directly.
            Some(_) => json!({ "endpoint": route.vnc }),
            None => json!({
                "ssh": {"host": route.host, "user": route.user, "vnc": route.vnc}
            }),
        };
        answer["person_step"] = json!(match status.vnc_address {
            Some(_) =>
                "A person must sign in now: connect a VNC viewer to the loopback endpoint above, which is the display of the container on this computer, and sign in to the sites there. The state volume keeps those sign-ins across a stop and a start. An agent cannot do this step.",
            None =>
                "A person must sign in now: connect a VNC viewer over the ssh route above, which is the ssh entry horizon-browser-vm that Horizon wrote, and sign in to the sites on the display of the machine. The entry names the key of the machine and the host keys that Horizon trusted, so the route needs no key and no host-key step of its own. The state volume keeps those sign-ins across a stop and a resume. An agent cannot do this step.",
        });
        answer["browser_host"] = json!({
            "ssh_target": status.ssh_target,
            "note": "set this entry in the Settings window or the exported config; it applies at the next start of Horizon",
        });
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::cloud_runtime::browser_vm::{Phase, Record};

    fn request(action: BrowserVmAction) -> BrowserVmRequest {
        BrowserVmRequest {
            action,
            provider: None,
            image: None,
            server_type: None,
            location: None,
            volume_gb: None,
        }
    }

    /// A cloud settings directory with no cloud settings, so the answer of a read needs
    /// no provider and a run that reached one would fail at its first check.
    fn root(phase: Phase) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        Record {
            phase,
            image: Some("ghcr.io/example/vm@sha256:synthetic".into()),
            server_type: Some("ccx13".into()),
            location: Some("fsn1".into()),
            volume_gb: Some(20),
            ..Record::default()
        }
        .save(root.path())
        .unwrap();
        // Every action that reaches the provider needs the account settings, so the fixture
        // of an admission test holds them. The key files they name need not exist.
        std::fs::write(
            root.path().join("settings.json"),
            serde_json::json!({
                "ssh_identity_file": root.path().join("identity"),
                "hetzner": {"token_file": root.path().join("token"), "server_types": ["ccx13"], "locations": ["fsn1"]},
            })
            .to_string(),
        )
        .unwrap();
        root
    }

    #[test]
    fn a_status_read_is_answered_while_a_provider_run_is_in_flight() {
        // The tool, the skill and the busy message all tell the caller to read its status.
        assert_eq!(refusal(BrowserVmAction::Status, true), None);
        assert_eq!(refusal(BrowserVmAction::Status, false), None);
        for action in [
            BrowserVmAction::Deploy,
            BrowserVmAction::Stop,
            BrowserVmAction::Resume,
            BrowserVmAction::Delete,
        ] {
            let refused = refusal(action, true).unwrap_or_else(|| panic!("{action:?} must wait for the run"));
            assert!(refused.starts_with("browser_vm_busy"), "{refused}");
            assert_eq!(refusal(action, false), None, "{action:?} runs when nothing else does");
        }
    }

    #[test]
    fn a_status_read_runs_no_provider_work() {
        assert!(!runs_provider(BrowserVmAction::Status));
        assert!(
            operation(&request(BrowserVmAction::Status)).is_none(),
            "a read has no provider operation to run"
        );
        for action in [
            BrowserVmAction::Deploy,
            BrowserVmAction::Stop,
            BrowserVmAction::Resume,
            BrowserVmAction::Delete,
        ] {
            assert!(runs_provider(action), "{action:?}");
        }
    }

    #[test]
    fn a_status_read_reports_a_stale_deploying_phase_and_runs_nothing() {
        // A crash during a deploy leaves the record at `deploying`. A read answers that
        // phase; it must never pick the rental up again by itself.
        let root = root(Phase::Deploying);
        let mut started = 0;
        let answered = work(
            root.path(),
            None,
            &request(BrowserVmAction::Status),
            &Cancellation::default(),
            &mut |_, _, _| started += 1,
        )
        .unwrap();
        assert_eq!(answered.phase, Phase::Deploying);
        assert_eq!(started, 0, "a read must not run the provider");
        assert_eq!(
            Record::load(root.path()).unwrap().phase,
            Phase::Deploying,
            "a read changes no record"
        );
    }

    #[test]
    fn a_stop_answers_the_started_phase_and_runs_the_provider_once() {
        let root = root(Phase::Ready);
        let mut started = 0;
        let answered = work(
            root.path(),
            None,
            &request(BrowserVmAction::Stop),
            &Cancellation::default(),
            &mut |_, _, _| started += 1,
        )
        .unwrap();
        assert_eq!(answered.phase, Phase::Stopping);
        assert_eq!(started, 1);
    }

    /// The record of a container on this computer, with no cloud settings beside it.
    fn local_root() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        Record {
            phase: Phase::Ready,
            provider: Provider::Local,
            image: Some("horizon-browser-vm-local:latest".into()),
            ..Record::default()
        }
        .save(root.path())
        .unwrap();
        root
    }

    #[test]
    fn a_first_local_deploy_reads_no_cloud_settings() {
        // No record and no `settings.json`: the request alone decides the provider here.
        let root = tempfile::tempdir().unwrap();
        let mut request = request(BrowserVmAction::Deploy);
        request.provider = Some(BrowserVmProvider::Local);
        let begun = work(root.path(), None, &request, &Cancellation::default(), &mut |_, _, _| {})
            .expect("a first local deploy");
        assert_eq!(begun.phase, Phase::Deploying);
        assert_eq!(begun.provider, Provider::Local);
    }

    #[test]
    fn a_local_stop_reads_no_cloud_settings() {
        // The fixture holds no `settings.json`, so any read of them is the refusal of a Horizon
        // that has no cloud support.
        let root = local_root();
        for action in [BrowserVmAction::Stop, BrowserVmAction::Resume, BrowserVmAction::Delete] {
            let request = request(action);
            let begun = work(root.path(), None, &request, &Cancellation::default(), &mut |_, _, _| {})
                .unwrap_or_else(|error| panic!("{action:?} of a local container: {error}"));
            assert_eq!(begun.provider, Provider::Local, "{action:?}");
        }
    }

    #[test]
    fn a_refused_action_runs_nothing() {
        // Nothing was ever rented, so the delete is refused before the provider.
        let root = root(Phase::Idle);
        let mut started = 0;
        let refused = work(
            root.path(),
            None,
            &request(BrowserVmAction::Delete),
            &Cancellation::default(),
            &mut |_, _, _| started += 1,
        )
        .unwrap_err();
        assert!(refused.contains("nothing to delete"), "{refused}");
        assert_eq!(started, 0);
    }

    fn ready() -> Status {
        Status {
            phase: Phase::Ready,
            provider: Provider::Hetzner,
            vnc_address: None,
            ssh_target: Some("horizon-browser-vm".into()),
            ssh_note: None,
            image: Some("ghcr.io/example/browser-vm@sha256:synthetic".into()),
            server_type: Some("ccx13".into()),
            location: Some("fsn1".into()),
            volume_gb: Some(20),
            hourly_net: Some(0.0689),
            error: None,
        }
    }

    #[test]
    fn a_ready_machine_names_the_route_a_person_signs_in_through() {
        let answer = describe(&ready());
        assert_eq!(answer["phase"], "ready");
        assert_eq!(answer["ssh_target"], "horizon-browser-vm");
        assert_eq!(answer["device_panel"]["ssh"]["host"], "horizon-browser-vm");
        assert_eq!(answer["device_panel"]["ssh"]["user"], "root");
        assert_eq!(answer["device_panel"]["ssh"]["vnc"], "127.0.0.1:5900");
        assert!(
            answer["person_step"]
                .as_str()
                .unwrap()
                .contains("A person must sign in"),
            "the step where a person is needed is stated plainly"
        );
        assert_eq!(answer["browser_host"]["ssh_target"], "horizon-browser-vm");
    }

    /// The ready status of a container on this computer.
    fn local() -> Status {
        Status {
            provider: Provider::Local,
            vnc_address: Some("127.0.0.1:5900".into()),
            server_type: None,
            location: None,
            volume_gb: None,
            hourly_net: None,
            ..ready()
        }
    }

    #[test]
    fn a_container_on_this_computer_names_its_loopback_endpoint() {
        let answer = describe(&local());
        assert_eq!(answer["provider"], "local");
        assert_eq!(answer["vnc_address"], "127.0.0.1:5900");
        assert_eq!(answer["device_panel"]["endpoint"], "127.0.0.1:5900");
        assert!(
            answer["device_panel"].get("ssh").is_none(),
            "the display of this computer needs no ssh hop"
        );
        assert!(answer["person_step"].as_str().unwrap().contains("loopback endpoint"));
        // The ssh entry is still written, so a browser that reaches the container over ssh
        // names the same target as a rented machine.
        assert_eq!(answer["browser_host"]["ssh_target"], "horizon-browser-vm");
        assert_eq!(answer["hourly_net"], Value::Null, "a container rents nothing");
    }

    #[test]
    fn a_local_deploy_asks_for_the_container_and_not_a_rental() {
        let mut request = request(BrowserVmAction::Deploy);
        request.provider = Some(BrowserVmProvider::Local);
        let operation = operation(&request).expect("a deploy");
        match operation {
            Operation::Deploy(deploy) => {
                assert_eq!(deploy.provider, Provider::Local);
                assert!(deploy.image.is_empty(), "the record names the image of the container");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_machine_that_is_not_ready_names_no_sign_in() {
        for phase in [Phase::Deploying, Phase::Stopped, Phase::Deleting] {
            let answer = describe(&Status { phase, ..ready() });
            assert!(answer.get("person_step").is_none(), "{phase:?}");
            assert!(answer.get("device_panel").is_none(), "{phase:?}");
        }
    }

    #[test]
    fn a_failed_run_reports_its_reason() {
        let failed = Status {
            phase: Phase::Failed,
            error: Some("the provider refused the server".into()),
            ..ready()
        };
        assert_eq!(describe(&failed)["error"], "the provider refused the server");
    }
}
