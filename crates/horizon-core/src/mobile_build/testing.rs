//! A single, user-approved launch check. This API has no arbitrary request,
//! service, path, driver command, text input or credential parameters.
pub mod desk;
mod provider;
#[cfg(test)]
mod tests;

use super::{Build, BuildError, CheckedBuild, Platform};
use crate::browser::remote_usage::testing::{Access, Product, TestAccess};
use crate::remote_browser_credential::CredentialWorkbench;
use provider::{Cloud, Provider};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// An exact name from the physical device catalog. No regular expressions.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Phone {
    pub name: String,
    pub version: String,
}

impl Phone {
    #[must_use]
    pub fn valid(&self) -> bool {
        let version = &self.version;
        (1..=96).contains(&self.name.len())
            && self.name.trim() == self.name
            && self.name.as_bytes()[0].is_ascii_alphanumeric()
            && self
                .name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'+' | b'-' | b'.' | b'(' | b')' | b'_'))
            && (1..=16).contains(&version.len())
            && version
                .split('.')
                .all(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
    }
}

/// A reproducible screen check. The element must be visible after launch.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub platform: Platform,
    pub phone: Phone,
    pub accessibility_id: String,
}

impl Check {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.phone.valid() && super::valid_name(&self.accessibility_id)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Visible,
    NotVisible,
    Unknown,
    Canceled,
    Mismatch,
    NotStarted,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Transfer {
    None,
    Uploaded,
    Reused,
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Release {
    NoSession,
    Confirmed,
    Unknown,
}

/// Never copy response text, provider ids, user names or signed links.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub outcome: Outcome,
    pub transfer: Transfer,
    pub release: Release,
    pub duration_seconds: Option<u64>,
    pub problem: Option<Problem>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    #[error("{0}")]
    Build(BuildError),
    #[error("{}", account_hint(*.0))]
    Account(Access),
    #[error("Choose a device from the catalog and a short accessibility ID.")]
    Invalid,
    #[error("Check the build, account and device again. Approve a new request.")]
    Changed,
    #[error("Check the provider dashboard before retrying. The response could not be verified.")]
    Unknown,
    #[error("The user canceled this test.")]
    Canceled,
}

fn account_hint(access: Access) -> &'static str {
    TestAccess {
        product: Product::AppAutomate,
        access,
        profile: None,
        capacity: None,
        web_targets: 0,
    }
    .next_step()
}

/// A provider handle is valid for this exact snapshot and account, never
/// serialized or exposed to the caller. The provider can expire it early.
#[derive(Clone)]
pub struct Upload {
    build: Build,
    generation: u64,
    created: Instant,
    id: String,
}

impl Upload {
    #[must_use]
    pub fn matches(&self, build: &Build, generation: u64) -> bool {
        &self.build == build && self.generation == generation && self.created.elapsed() < Duration::from_secs(3600)
    }
}

pub struct ResultAndUpload {
    pub evidence: Evidence,
    pub upload: Option<Upload>,
}

/// This value is created on the host. A tool request cannot be decoded into one.
pub struct Approval {
    build: Build,
    check: Check,
    upload: Option<Upload>,
    generation: u64,
}

impl Approval {
    /// Call only from the user's decision, with the exact fields displayed.
    ///
    /// # Errors
    /// The account, build, expected transfer or device is inconsistent.
    pub fn new(build: Build, check: Check, generation: u64, reuse: Option<Upload>) -> Result<Self, Problem> {
        if !check.valid() || check.platform != build.package.platform() {
            return Err(Problem::Invalid);
        }
        if reuse.as_ref().is_some_and(|id| !id.matches(&build, generation)) {
            return Err(Problem::Changed);
        }
        Ok(Self {
            build,
            check,
            generation,
            upload: reuse,
        })
    }
}

/// Only the host can select the active account. Work after capture belongs
/// on a worker, never in the render loop.
pub struct Account {
    cloud: Cloud,
    generation: u64,
}

impl Account {
    /// # Errors
    /// No supported app account is present.
    pub fn capture(credentials: &CredentialWorkbench) -> Result<Self, Problem> {
        Ok(Self {
            cloud: Cloud::from_host(credentials)?,
            generation: credentials.generation(),
        })
    }

    /// # Errors
    /// The catalog did not return a bounded, valid list.
    pub fn devices(self, platform: Platform) -> Result<Vec<Phone>, Problem> {
        self.cloud.devices(platform)
    }

    /// Open the exact approved project again. Never silently re-upload.
    #[must_use]
    pub fn run(self, root: &Path, approval: Approval, canceled: &AtomicBool) -> ResultAndUpload {
        run(&self.cloud, self.generation, root, approval, canceled)
    }
}

fn run(
    cloud: &impl Provider,
    generation: u64,
    root: &Path,
    approval: Approval,
    canceled: &AtomicBool,
) -> ResultAndUpload {
    let mut result = ResultAndUpload {
        upload: None,
        evidence: Evidence {
            outcome: Outcome::NotStarted,
            transfer: Transfer::None,
            release: Release::NoSession,
            duration_seconds: None,
            problem: None,
        },
    };
    if let Err(problem) = perform(cloud, generation, root, approval, canceled, &mut result) {
        if problem == Problem::Canceled {
            result.evidence.outcome = Outcome::Canceled;
        }
        result.evidence.problem = Some(problem);
    }
    result
}

fn active(canceled: &AtomicBool) -> Result<(), Problem> {
    if canceled.load(Ordering::Acquire) {
        Err(Problem::Canceled)
    } else {
        Ok(())
    }
}

fn available(cloud: &impl Provider, check: &Check) -> Result<(), Problem> {
    cloud.ready()?;
    if cloud.devices(check.platform)?.contains(&check.phone) {
        Ok(())
    } else {
        Err(Problem::Invalid)
    }
}

fn perform(
    cloud: &impl Provider,
    generation: u64,
    root: &Path,
    approval: Approval,
    canceled: &AtomicBool,
    result: &mut ResultAndUpload,
) -> Result<(), Problem> {
    active(canceled)?;
    let Approval {
        build,
        check,
        upload,
        generation: expected,
    } = approval;
    if expected != generation {
        return Err(Problem::Changed);
    }
    let package = CheckedBuild::open(root, check.platform).map_err(Problem::Build)?;
    if package.info() != &build {
        return Err(Problem::Changed);
    }
    available(cloud, &check)?;
    active(canceled)?;
    let still_current = || -> Result<(), Problem> {
        if super::checkout(root).map_err(Problem::Build)?.1 != build.revision {
            return Err(Problem::Changed);
        }
        active(canceled)
    };
    let evidence = &mut result.evidence;
    let id = if let Some(token) = upload {
        if !token.matches(&build, generation) {
            return Err(Problem::Changed);
        }
        evidence.transfer = Transfer::Reused;
        token
    } else {
        still_current()?;
        evidence.transfer = Transfer::Unknown;
        let id = cloud.upload(package)?;
        evidence.transfer = Transfer::Uploaded;
        Upload {
            build: build.clone(),
            generation,
            created: Instant::now(),
            id,
        }
    };
    let token = result.upload.insert(id);
    active(canceled)?;
    if evidence.transfer == Transfer::Uploaded {
        cloud.ready()?;
    }
    still_current()?;
    evidence.release = Release::Unknown;
    evidence.outcome = Outcome::Unknown;
    let session = cloud.start(&token.id, &check)?;
    // Every known session reaches cleanup, even if canceled or the assertion fails.
    let outcome = active(canceled).and_then(|()| cloud.visible(&session, &check, canceled));
    let released = cloud.stop(&session, &check);
    if let Some(status) = released {
        evidence.release = Release::Confirmed;
        evidence.duration_seconds = status.duration_seconds;
    }
    let observed = outcome?;
    evidence.outcome = match released {
        Some(status) if !status.matches => Outcome::Mismatch,
        Some(status) if status.normal => observed,
        _ => Outcome::Unknown,
    };
    Ok(())
}
