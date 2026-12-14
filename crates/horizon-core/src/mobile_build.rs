//! Device builds belong to the selected Git checkout. Only a fixed output
//! folder is readable. Approval and upload must use the exact checked bytes.
mod archive;
mod files;
pub mod testing;
#[cfg(test)]
mod tests;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use git2::Repository;
use ring::signature::{ED25519, UnparsedPublicKey};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::Path;

pub const POLICY: &str = ".horizon/app-tests.json";
const MAX_POLICY: usize = 8192;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Android,
    Ios,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    Test,
    Staging,
}

impl Environment {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Staging => "staging",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Package {
    Apk,
    Aab,
    Ipa,
}

impl Package {
    #[must_use]
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Apk => "app.apk",
            Self::Aab => "app.aab",
            Self::Ipa => "app.ipa",
        }
    }

    #[must_use]
    pub const fn platform(self) -> Platform {
        match self {
            Self::Apk | Self::Aab => Platform::Android,
            Self::Ipa => Platform::Ios,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub project: String,
    pub identifier: String,
    pub environment: Environment,
    pub revision: String,
    pub package: Package,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize, JsonSchema, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum BuildError {
    #[error("Open the project at its Git root and select a committed revision.")]
    NoProject,
    #[error("Commit a test or staging profile in .horizon/app-tests.json for this platform.")]
    NoProfile,
    #[error("Place exactly one device build for this platform in .horizon/test-builds.")]
    MissingBuild,
    #[error("Use a regular, unlinked device build at most 512 MiB in size.")]
    InvalidFile,
    #[error("Choose an Android package or a signed device IPA. A simulator app cannot run on a phone.")]
    InvalidPackage,
    #[error("Rebuild for the project, revision and test environment shown in the committed profile.")]
    Mismatch,
    #[error("Get app.ipa and app.ipa.sig from the protected device build for this revision.")]
    Unverified,
    #[error("The revision changed. Select the current build and check again.")]
    Changed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    project: String,
    environment: Environment,
    android: Option<String>,
    ios: Option<String>,
    ios_build_key: Option<String>,
}

fn valid_name(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn checkout(path: &Path) -> Result<(Repository, String), BuildError> {
    let repo = Repository::open(path).map_err(|_| BuildError::NoProject)?;
    let root = repo
        .workdir()
        .and_then(|p| p.canonicalize().ok())
        .ok_or(BuildError::NoProject)?;
    if path.canonicalize().map_err(|_| BuildError::NoProject)? != root {
        return Err(BuildError::NoProject);
    }
    let revision = repo
        .head()
        .and_then(|head| head.peel_to_commit())
        .map_err(|_| BuildError::NoProject)?
        .id()
        .to_string();
    Ok((repo, revision))
}

fn profile_at(repo: &Repository, revision: &str) -> Result<Profile, BuildError> {
    let policy = || -> Option<Profile> {
        let id = git2::Oid::from_str(revision).ok()?;
        let tree = repo.find_commit(id).ok()?.tree().ok()?;
        let entry = tree.get_path(Path::new(POLICY)).ok()?;
        if entry.filemode() != 0o100_644 {
            return None;
        }
        let (size, kind) = repo.odb().ok()?.read_header(entry.id()).ok()?;
        if size > MAX_POLICY || kind != git2::ObjectType::Blob {
            return None;
        }
        let blob = repo.find_blob(entry.id()).ok()?;
        if blob.size() > MAX_POLICY {
            return None;
        }
        serde_json::from_slice(blob.content()).ok()
    };
    policy().filter(|p| valid_name(&p.project)).ok_or(BuildError::NoProfile)
}

impl Build {
    fn receipt(&self) -> String {
        format!(
            "horizon-ios-device-v1\n{}\n{}\n{}\n{}\n{}\n",
            self.project,
            self.identifier,
            self.environment.label(),
            self.revision,
            self.sha256
        )
    }

    fn verify(&self, key: Option<&str>, sig: &[u8]) -> Result<(), BuildError> {
        let bytes = STANDARD
            .decode(key.ok_or(BuildError::NoProfile)?)
            .map_err(|_| BuildError::NoProfile)?;
        if bytes.len() != 32 {
            return Err(BuildError::NoProfile);
        }
        UnparsedPublicKey::new(&ED25519, bytes)
            .verify(self.receipt().as_bytes(), sig)
            .map_err(|_| BuildError::Unverified)
    }
}

/// A private immutable copy. Dropping the handle deletes the temporary file.
pub struct CheckedBuild {
    info: Build,
    copy: File,
}

impl CheckedBuild {
    /// Run off the UI thread. No build script, network request or project command runs.
    ///
    /// # Errors
    /// The project, package or attestation did not match the selected checkout.
    pub fn open(root: &Path, platform: Platform) -> Result<Self, BuildError> {
        let (repo, revision) = checkout(root)?;
        let profile = profile_at(&repo, &revision)?;
        let identifier = match platform {
            Platform::Android => profile.android,
            Platform::Ios => profile.ios,
        }
        .filter(|id| valid_name(id) && id.contains('.'))
        .ok_or(BuildError::NoProfile)?;
        let directory = files::build_folder(root)?;
        let (package, input) = files::select(&directory, platform)?;
        let (mut copy, bytes, sha256) = files::snapshot(input)?;
        let info = Build {
            project: profile.project,
            identifier,
            environment: profile.environment,
            revision,
            package,
            sha256,
            bytes,
        };
        if platform == Platform::Ios {
            info.verify(profile.ios_build_key.as_deref(), &files::signature(&directory)?)?;
        }
        archive::validate(&mut copy, &info)?;
        if checkout(root)?.1 != info.revision {
            return Err(BuildError::Changed);
        }
        Ok(Self { info, copy })
    }

    #[must_use]
    pub const fn info(&self) -> &Build {
        &self.info
    }

    /// Drops the receipt and transfers the exact checked package to its consumer.
    /// The caller still needs explicit approval to upload it.
    #[must_use]
    pub fn into_file(self) -> File {
        self.copy
    }
}
