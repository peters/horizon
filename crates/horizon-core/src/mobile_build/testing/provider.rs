//! Fixed provider routes only. A successful DELETE is not evidence that
//! a billed device has been released. Check the exact session afterwards.
use super::{
    Access, AtomicBool, Check, CheckedBuild, CredentialWorkbench, Duration, Outcome, Phone, Platform, Problem, active,
};
use crate::browser::remote_usage::testing::{APP_API, app_account, app_capacity};
use crate::remote_browser_credential::{ProviderAuthorization, test_access::TEST_HUB};
use serde_json::{Value, json};
use std::io::Read as _;
use std::thread;

mod transport;
use transport::Client;

const UNKNOWN: Problem = Problem::Unknown;
const ELEMENT: &str = "element-6066-11e4-a52e-4f735466cecf";

pub(super) trait Provider {
    fn ready(&self) -> Result<(), Problem>;
    fn devices(&self, platform: Platform) -> Result<Vec<Phone>, Problem>;
    fn upload(&self, package: CheckedBuild) -> Result<String, Problem>;
    fn start(&self, id: &str, check: &Check) -> Result<String, Problem>;
    fn visible(&self, session: &str, check: &Check, canceled: &AtomicBool) -> Result<Outcome, Problem>;
    fn stop(&self, session: &str, check: &Check) -> Option<Stopped>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stopped {
    pub matches: bool,
    pub normal: bool,
    pub duration_seconds: Option<u64>,
}

pub(super) struct Cloud(ProviderAuthorization);

impl Cloud {
    pub fn from_host(credentials: &CredentialWorkbench) -> Result<Self, Problem> {
        app_account(credentials).map(Self).map_err(Problem::Account)
    }

    fn client(&self) -> Client<'_> {
        Client(&self.0)
    }
}

fn os(platform: Platform) -> &'static str {
    match platform {
        Platform::Android => "android",
        Platform::Ios => "ios",
    }
}

fn catalog(value: &Value, platform: Platform) -> Result<Vec<Phone>, Problem> {
    let list = value.as_array().filter(|list| list.len() <= 5000).ok_or(UNKNOWN)?;
    let mut phones = Vec::new();
    for row in list {
        if row.get("realMobile").and_then(Value::as_bool) != Some(true) || row["os"] != os(platform) {
            continue;
        }
        let Some(name) = row["device"].as_str() else { continue };
        let version = match &row["os_version"] {
            Value::String(value) => value.clone(),
            Value::Number(value) if value.is_u64() => value.to_string(),
            _ => continue,
        };
        let phone = Phone {
            name: name.to_owned(),
            version,
        };
        if phone.valid() {
            phones.push(phone);
        }
    }
    phones.sort_unstable_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    phones.dedup();
    Ok(phones)
}

fn opaque(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn app_url(value: &Value) -> Result<String, Problem> {
    value["app_url"]
        .as_str()
        .filter(|s| s.strip_prefix("bs://").is_some_and(opaque))
        .map(str::to_owned)
        .ok_or(UNKNOWN)
}

fn requested(id: &str, check: &Check) -> Value {
    let driver = match check.platform {
        Platform::Android => "UiAutomator2",
        Platform::Ios => "XCUITest",
    };
    json!({"capabilities":{"alwaysMatch":{
        "platformName":os(check.platform),"appium:app":id,"appium:deviceName":check.phone.name,
        "appium:platformVersion":check.phone.version,"appium:automationName":driver,
        "bstack:options":{"projectName":"Horizon mobile","sessionName":"Launch check","idleTimeout":60}
    }}})
}

fn stopped(value: &Value, session: &str, check: &Check) -> Option<Stopped> {
    let details = &value["automation_session"];
    if details["hashed_id"].as_str() != Some(session) {
        return None;
    }
    let status = details["status"].as_str()?;
    if !matches!(status, "done" | "failed" | "timeout") {
        return None;
    }
    let version = details["os_version"].as_str()?;
    let normalize = |s: &str| s.strip_suffix(".0").unwrap_or(s).to_owned();
    Some(Stopped {
        matches: details["device"] == check.phone.name
            && details["os"] == os(check.platform)
            && normalize(version) == normalize(&check.phone.version),
        normal: status == "done",
        duration_seconds: details["duration"].as_u64(),
    })
}

// The session record can lag behind a successful stop. A reconnect
// may recover the same record, but must never launch a replacement.
fn confirm_end(
    session: &str,
    check: &Check,
    mut read: impl FnMut(&str) -> Result<Value, Problem>,
    mut wait: impl FnMut(Duration),
) -> Option<Stopped> {
    let url = format!("{APP_API}/sessions/{session}.json");
    for delay in [0, 1, 2, 4, 8, 16, 30] {
        if delay != 0 {
            wait(Duration::from_secs(delay));
        }
        if let Ok(value) = read(&url)
            && let Some(status) = stopped(&value, session, check)
        {
            return Some(status);
        }
    }
    None
}

fn send_package(
    package: CheckedBuild,
    send: impl FnOnce(&str, u64, &mut dyn std::io::Read) -> Result<Value, Problem>,
) -> Result<String, Problem> {
    let boundary = uuid::Uuid::new_v4().simple().to_string();
    let name = package.info().package.file_name();
    let prefix = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    );
    let suffix = format!("\r\n--{boundary}--\r\n");
    let total = package.info().bytes + prefix.len() as u64 + suffix.len() as u64;
    let mut bytes = prefix.as_bytes().chain(package.into_file()).chain(suffix.as_bytes());
    app_url(&send(&boundary, total, &mut bytes)?)
}

impl Provider for Cloud {
    fn ready(&self) -> Result<(), Problem> {
        let access = app_capacity(&self.0).map_err(Problem::Account)?.access();
        if access == Access::Available {
            Ok(())
        } else {
            Err(Problem::Account(access))
        }
    }
    fn devices(&self, platform: Platform) -> Result<Vec<Phone>, Problem> {
        catalog(&self.client().get(&format!("{APP_API}/devices.json"))?, platform)
    }
    fn upload(&self, package: CheckedBuild) -> Result<String, Problem> {
        send_package(package, |boundary, total, bytes| {
            self.client().upload(boundary, total, bytes)
        })
    }
    fn start(&self, id: &str, check: &Check) -> Result<String, Problem> {
        let response = self
            .client()
            .post(&format!("{TEST_HUB}/session"), &requested(id, check), 180)?;
        response["value"]["sessionId"]
            .as_str()
            .filter(|s| opaque(s))
            .map(str::to_owned)
            .ok_or(UNKNOWN)
    }
    fn visible(&self, session: &str, check: &Check, canceled: &AtomicBool) -> Result<Outcome, Problem> {
        let url = format!("{TEST_HUB}/session/{session}/element");
        let query = json!({"using":"accessibility id","value":check.accessibility_id});
        for attempt in 0..5 {
            if attempt != 0 {
                thread::sleep(Duration::from_secs(1));
            }
            active(canceled)?;
            let result = self.client().post(&url, &query, 8)?;
            let value = &result["value"];
            if value["error"] == "no such element" {
                continue;
            }
            let key = value[ELEMENT].as_str().filter(|id| opaque(id)).ok_or(UNKNOWN)?;
            let shown = self.client().get(&format!("{url}/{key}/displayed"))?;
            if shown["value"].as_bool().ok_or(UNKNOWN)? {
                return Ok(Outcome::Visible);
            }
        }
        Ok(Outcome::NotVisible)
    }
    fn stop(&self, session: &str, check: &Check) -> Option<Stopped> {
        self.client().end(session);
        confirm_end(session, check, |url| self.client().get(url), thread::sleep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_test_sends_exactly_the_checked_package_in_one_part() {
        let (temp, build) = crate::mobile_build::tests::apk_project();
        let file = temp.path().join(".horizon/test-builds/app.apk");
        let original = std::fs::read(&file).expect("fixture");
        let package = CheckedBuild::open(temp.path(), Platform::Android).expect("checked copy");
        std::fs::write(&file, b"another build").expect("replace");
        assert_eq!(build.bytes, original.len() as u64);
        let result = send_package(package, |boundary, total, stream| {
            let mut actual = Vec::new();
            stream.read_to_end(&mut actual).expect("read body");
            let mut expected=format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"app.apk\"\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
            expected.extend_from_slice(&original);
            expected.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
            assert_eq!(total, actual.len() as u64);
            assert_eq!(actual, expected);
            Ok(json!({"app_url":"bs://verified"}))
        });
        assert_eq!(result, Ok("bs://verified".into()));
    }
    #[test]
    fn mobile_test_accepts_only_real_devices_and_opaque_app_ids() {
        let reply = json!([
            {"os":"ios","device":"Demo 11","os_version":17,"realMobile":true},
            {"os":"ios","device":"Demo 11","os_version":"17","realMobile":true},
            {"os":"ios","device":"Simulator","os_version":"17","realMobile":false},
            {"os":"ios","device":"Unspecified","os_version":"17"},
            {"os":"ios","device":".*","os_version":"17","realMobile":true}
        ]);
        assert_eq!(
            catalog(&reply, Platform::Ios).expect("catalog"),
            [Phone {
                name: "Demo 11".into(),
                version: "17".into()
            }]
        );
        assert!(catalog(&reply, Platform::Android).expect("android").is_empty());
        for id in ["bs://", "bs://../other", "https://invalid", "bs://device?file=x"] {
            assert!(app_url(&json!({"app_url":id})).is_err());
        }
        assert!(app_url(&json!({"app_url":"bs://1234"})).is_ok());
    }
    #[test]
    fn mobile_test_only_confirmed_terminal_states_match_the_expected_device() {
        let check = Check {
            platform: Platform::Ios,
            phone: Phone {
                name: "Demo 11".into(),
                version: "17".into(),
            },
            accessibility_id: "start".into(),
        };
        let mut response = json!({"automation_session":{"hashed_id":"one","os":"ios","os_version":"17.0","device":"Demo 11","duration":58,"status":"running"}});
        assert!(stopped(&response, "one", &check).is_none());
        response["automation_session"]["status"] = json!("passed");
        assert!(stopped(&response, "one", &check).is_none());
        response["automation_session"]["status"] = json!("done");
        assert!(stopped(&response, "two", &check).is_none());
        let release = stopped(&response, "one", &check).expect("status");
        assert!(release.matches && release.normal);
        let mut attempts = 0;
        let mut delays = Vec::new();
        let recovered = confirm_end(
            "one",
            &check,
            |url| {
                assert_eq!(url, format!("{APP_API}/sessions/one.json"));
                attempts += 1;
                match attempts {
                    1 => Err(UNKNOWN),
                    2 => Ok(json!({"automation_session":{"hashed_id":"one","status":"running"}})),
                    3 => Ok(json!({"automation_session":{"hashed_id":"other","status":"done"}})),
                    _ => Ok(response.clone()),
                }
            },
            |delay| delays.push(delay.as_secs()),
        );
        assert_eq!(recovered, Some(release));
        assert_eq!(delays, [1, 2, 4]);
        let mut total = Duration::ZERO;
        assert_eq!(
            confirm_end("one", &check, |_| Err(UNKNOWN), |delay| total += delay),
            None
        );
        assert_eq!(total, Duration::from_secs(61));
        response["automation_session"]["device"] = json!("other");
        assert!(!stopped(&response, "one", &check).expect("status").matches);
        response["automation_session"]["status"] = json!("timeout");
        assert!(!stopped(&response, "one", &check).expect("status").normal);
        assert_eq!(
            requested("bs://1234", &check)["capabilities"]["alwaysMatch"]["appium:automationName"],
            "XCUITest"
        );
    }
}
