use super::super::tests::apk_project;
use super::*;
use provider::Stopped;
use std::cell::RefCell;

fn check() -> Check {
    Check {
        platform: Platform::Android,
        phone: Phone {
            name: "Demo Phone 3".into(),
            version: "13".into(),
        },
        accessibility_id: "home.title".into(),
    }
}

#[derive(Default)]
enum Fault {
    #[default]
    None,
    Busy,
    Network,
    Canceled,
    Release,
    Start,
    Upload,
    OtherDevice,
    Moved(std::path::PathBuf),
}

#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<&'static str>>,
    fault: Fault,
}

impl Fake {
    fn with(fault: Fault) -> Self {
        Self {
            fault,
            ..Self::default()
        }
    }
    fn note(&self, name: &'static str) {
        self.calls.borrow_mut().push(name);
    }
}

impl Provider for Fake {
    fn ready(&self) -> Result<(), Problem> {
        self.note("capacity");
        if matches!(self.fault, Fault::Busy) {
            Err(Problem::Account(Access::Busy))
        } else {
            Ok(())
        }
    }
    fn devices(&self, _platform: Platform) -> Result<Vec<Phone>, Problem> {
        self.note("devices");
        if let Fault::Moved(path) = &self.fault {
            let repo = git2::Repository::open(path).expect("fixture");
            let parent = repo.head().expect("head").peel_to_commit().expect("current");
            let tree = parent.tree().expect("tree");
            let who = git2::Signature::now("test", "test@example.org").expect("identity");
            repo.commit(Some("HEAD"), &who, &who, "next revision", &tree, &[&parent])
                .expect("commit");
        }
        Ok(vec![check().phone])
    }
    fn upload(&self, package: CheckedBuild) -> Result<String, Problem> {
        self.note("upload");
        assert_eq!(package.info().identifier, "test.weather");
        if matches!(self.fault, Fault::Upload) {
            Err(Problem::Unknown)
        } else {
            Ok("bs://test-private".into())
        }
    }
    fn start(&self, id: &str, request: &Check) -> Result<String, Problem> {
        self.note("start");
        assert_eq!(id, "bs://test-private");
        assert_eq!(&check(), request);
        if matches!(self.fault, Fault::Start) {
            Err(Problem::Unknown)
        } else {
            Ok("private-session".into())
        }
    }
    fn visible(&self, id: &str, _check: &Check, _canceled: &AtomicBool) -> Result<Outcome, Problem> {
        self.note("visible");
        assert_eq!(id, "private-session");
        match self.fault {
            Fault::Network => Err(Problem::Unknown),
            Fault::Canceled => Err(Problem::Canceled),
            _ => Ok(Outcome::Visible),
        }
    }
    fn stop(&self, id: &str, _check: &Check) -> Option<Stopped> {
        self.note("stop");
        assert_eq!(id, "private-session");
        (!matches!(self.fault, Fault::Release)).then_some(Stopped {
            matches: !matches!(self.fault, Fault::OtherDevice),
            normal: true,
            duration_seconds: Some(21),
        })
    }
}

fn approved(build: &Build, upload: Option<Upload>) -> Approval {
    Approval::new(build.clone(), check(), 23, upload).expect("approve")
}

#[test]
fn mobile_test_rechecks_approval_and_never_uses_an_old_account_or_changed_package() {
    let (dir, build) = apk_project();
    let cloud = Fake::default();
    let go = AtomicBool::new(false);
    let stale = run(&cloud, 24, dir.path(), approved(&build, None), &go);
    assert_eq!(stale.evidence.problem, Some(Problem::Changed));
    let canceled = run(&cloud, 23, dir.path(), approved(&build, None), &AtomicBool::new(true));
    assert_eq!(canceled.evidence.outcome, Outcome::Canceled);
    let mut other = build.clone();
    other.sha256 = "0".repeat(64);
    let mismatch = run(&cloud, 23, dir.path(), approved(&other, None), &go);
    assert_eq!(mismatch.evidence.problem, Some(Problem::Changed));
    assert!(cloud.calls.borrow().is_empty());
    let moved = Fake::with(Fault::Moved(dir.path().into()));
    let outdated = run(&moved, 23, dir.path(), approved(&build, None), &go);
    assert_eq!(outdated.evidence.problem, Some(Problem::Changed));
    assert_eq!(&*moved.calls.borrow(), &["capacity", "devices"]);
}

#[test]
fn mobile_test_reuses_only_the_approved_bytes_and_stops_a_second_billed_session() {
    let (dir, build) = apk_project();
    let go = AtomicBool::new(false);
    let cloud = Fake::default();
    let first = run(&cloud, 23, dir.path(), approved(&build, None), &go);
    assert_eq!(first.evidence.outcome, Outcome::Visible);
    assert_eq!(first.evidence.transfer, Transfer::Uploaded);
    assert!(
        !serde_json::to_string(&first.evidence)
            .expect("report")
            .contains("private")
    );
    assert_eq!(
        &*cloud.calls.borrow(),
        &["capacity", "devices", "upload", "capacity", "start", "visible", "stop"]
    );
    let mut token = first.upload.expect("handle");
    assert!(!token.matches(&build, 24));
    let mut changed = build.clone();
    changed.project = "other".into();
    assert!(Approval::new(changed, check(), 23, Some(token.clone())).is_err());
    cloud.calls.borrow_mut().clear();
    let repeated = run(&cloud, 23, dir.path(), approved(&build, Some(token.clone())), &go);
    assert_eq!(repeated.evidence.transfer, Transfer::Reused);
    assert_eq!(
        &*cloud.calls.borrow(),
        &["capacity", "devices", "start", "visible", "stop"]
    );
    let mut pending = approved(&build, Some(token.clone()));
    token.created -= Duration::from_secs(3601);
    pending.upload = Some(token);
    cloud.calls.borrow_mut().clear();
    let expired = run(&cloud, 23, dir.path(), pending, &go);
    assert_eq!(expired.evidence.problem, Some(Problem::Changed));
    assert!(!cloud.calls.borrow().contains(&"upload"));
}

#[test]
fn mobile_test_cleanup_is_separate_from_assertion_and_transport_errors() {
    let (dir, build) = apk_project();
    let go = AtomicBool::new(false);
    for (fault, outcome, release, stop) in [
        (Fault::Busy, Outcome::NotStarted, Release::NoSession, false),
        (Fault::Upload, Outcome::NotStarted, Release::NoSession, false),
        (Fault::Start, Outcome::Unknown, Release::Unknown, false),
        (Fault::Network, Outcome::Unknown, Release::Confirmed, true),
        (Fault::Canceled, Outcome::Canceled, Release::Confirmed, true),
        (Fault::Release, Outcome::Unknown, Release::Unknown, true),
        (Fault::OtherDevice, Outcome::Mismatch, Release::Confirmed, true),
    ] {
        let cloud = Fake::with(fault);
        let result = run(&cloud, 23, dir.path(), approved(&build, None), &go);
        assert_eq!(result.evidence.release, release);
        assert_eq!(result.evidence.outcome, outcome);
        assert_eq!(cloud.calls.borrow().contains(&"stop"), stop);
    }
}
#[test]
fn mobile_test_reports_the_same_next_step_as_the_capacity_check() {
    assert!(Problem::Account(Access::Busy).to_string().contains("free slot"));
    assert!(
        Problem::Account(Access::NotConnected)
            .to_string()
            .contains("Connect an account")
    );
}
