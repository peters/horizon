use std::fs::{OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use horizon_core::browser::manifest;
use horizon_core::{
    BrowserHostConfig, Config, HorizonHome, browser_mcp_args, browser_mcp_executable, codex_home_dir, grok_home_dir,
    user_home_dir,
};

mod agy_hooks;
mod agy_mcp;
mod codex_hooks;
mod codex_trust;
mod config_file;
mod grok_mcp;
mod json_member;
mod mcp_skills;
mod user_skills;
mod work_hooks;
use mcp_skills::{MACHINES_SKILL_FILES, SYNC_SKILL_FILES};
use user_skills::{
    HORIZON_BROWSER_SKILL, HORIZON_CAST_SKILL, HORIZON_DEVICE_SKILL, HORIZON_MACHINES_SKILL, HORIZON_MOBILE_SKILL,
    HORIZON_SYNC_SKILL, RETIRED_APP_TESTING_SKILL, RETIRED_CLOUD_SKILL, RETIRED_NOTIFY_SKILL, RETIRED_OFFLOAD_SKILL,
    RETIRED_SPEECH_SKILL, SkillRootLease, bind_guarded_cleanup_skill_root, bind_prepared_skill_root, bind_skill_roots,
    release_skill_roots, remove_horizon_skill_dir,
};

struct EmbeddedFile {
    relative_path: &'static str,
    content: &'static str,
}

const CLAUDE_PLUGIN_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        relative_path: ".claude-plugin/plugin.json",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/.claude-plugin/plugin.json"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-browser/SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-browser/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-cast/SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-cast/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-cast/references/casting.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-cast/references/casting.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-device/SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-device/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-machines/SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-machines/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-machines/references/aws.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-machines/references/aws.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-machines/references/azure.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-machines/references/azure.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-machines/references/gcp.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-machines/references/gcp.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-machines/references/hetzner.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-machines/references/hetzner.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-machines/references/runpod.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-machines/references/runpod.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-machines/references/tailscale.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-machines/references/tailscale.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-mobile/SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-mobile/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-mobile/references/android.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-mobile/references/android.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-mobile/references/ios.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-mobile/references/ios.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-mobile/references/provider.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-mobile/references/provider.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-mobile/scripts/mobile_session.py",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-mobile/scripts/mobile_session.py"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-sync/SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-sync/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-sync/references/cloud-home.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-sync/references/cloud-home.md"
        )),
    },
    EmbeddedFile {
        relative_path: "skills/horizon-sync/references/move-home.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/claude-code/skills/horizon-sync/references/move-home.md"
        )),
    },
];

const BROWSER_SKILL_FILES: &[EmbeddedFile] = &[EmbeddedFile {
    relative_path: "SKILL.md",
    content: include_str!(concat!(
        env!("OUT_DIR"),
        "/assets/plugins/codex/skills/horizon-browser/SKILL.md"
    )),
}];

const CAST_SKILL_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        relative_path: "SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-cast/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/casting.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-cast/references/casting.md"
        )),
    },
];

const DEVICE_SKILL_FILES: &[EmbeddedFile] = &[EmbeddedFile {
    relative_path: "SKILL.md",
    content: include_str!(concat!(
        env!("OUT_DIR"),
        "/assets/plugins/codex/skills/horizon-device/SKILL.md"
    )),
}];

const MOBILE_SKILL_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        relative_path: "SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-mobile/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/android.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-mobile/references/android.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/ios.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-mobile/references/ios.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/provider.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-mobile/references/provider.md"
        )),
    },
    EmbeddedFile {
        relative_path: "scripts/mobile_session.py",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-mobile/scripts/mobile_session.py"
        )),
    },
];

const EXTRA_SKILLS: [(&str, &[EmbeddedFile]); 5] = [
    (HORIZON_CAST_SKILL, CAST_SKILL_FILES),
    (HORIZON_DEVICE_SKILL, DEVICE_SKILL_FILES),
    (HORIZON_MACHINES_SKILL, MACHINES_SKILL_FILES),
    (HORIZON_MOBILE_SKILL, MOBILE_SKILL_FILES),
    (HORIZON_SYNC_SKILL, SYNC_SKILL_FILES),
];

fn validate_cast_skill(dir: &Path) -> io::Result<()> {
    mcp_skills::validate_skill_files(dir, CAST_SKILL_FILES)
}

fn validate_device_skill(dir: &Path) -> io::Result<()> {
    mcp_skills::validate_skill_files(dir, DEVICE_SKILL_FILES)
}

fn validate_machines_skill(dir: &Path) -> io::Result<()> {
    mcp_skills::validate_skill_files(dir, MACHINES_SKILL_FILES)
}

fn validate_mobile_skill(dir: &Path) -> io::Result<()> {
    mcp_skills::validate_skill_files(dir, MOBILE_SKILL_FILES)
}

fn validate_sync_skill(dir: &Path) -> io::Result<()> {
    mcp_skills::validate_skill_files(dir, SYNC_SKILL_FILES)
}

fn install_skill_dir(dir: &Path, staging_prefix: &str, files: &[EmbeddedFile]) -> io::Result<()> {
    if dir.try_exists()? {
        return Ok(());
    }
    let parent = dir
        .parent()
        .ok_or_else(|| io::Error::other("skill directory has no parent"))?;
    let staging = tempfile::Builder::new().prefix(staging_prefix).tempdir_in(parent)?;
    sync_plugin_files(staging.path(), files)?;
    std::fs::rename(staging.path(), dir)
}

/// `$HOME`-relative skill roots that held `horizon-notify` while it was
/// installed. The skill is retired; each copy is removed once no older Horizon
/// host that still serves it is running.
const RETIRED_NOTIFY_SKILL_ROOTS: &[&[&str]] = &[
    &[".claude", "skills"],
    &[".config", "opencode", "skills"],
    &[".gemini", "antigravity-cli", "skills"],
    &[".kilocode", "skills"],
    &[".pi", "agent", "skills"],
    &[".agents", "skills"],
    &[".gemini", "skills"],
];

/// Leftover Horizon-owned browser dirs from older installers that taught MCP
/// workflows to agents this process does not wire to the browser server.
const ABANDONED_BROWSER_SKILL_ROOTS: &[&[&str]] =
    &[&[".agents", "skills"], &[".gemini", "skills"], &[".kilocode", "skills"]];

static HELD_AGENT_PLUGIN_LEASE: Mutex<Option<AgentPluginHostLease>> = Mutex::new(None);

pub(crate) struct AgentPluginHostLease {
    host_dir: PathBuf,
    lock_path: PathBuf,
    lock_file: Option<std::fs::File>,
    skill_roots: Vec<SkillRootLease>,
    agy_mcp_owner: Option<std::fs::File>,
    codex_hooks: Option<codex_hooks::CodexHooksLease>,
    agy_hooks: Option<agy_hooks::AgyHooksLease>,
}

impl AgentPluginHostLease {
    fn acquire(instance_dir: PathBuf) -> std::io::Result<Self> {
        let lock_path = agent_plugin_host_lock_path(&instance_dir)?;
        let plugin_root = instance_dir
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "agent plugin host directory has no parent"))?;
        std::fs::create_dir_all(plugin_root)?;
        let lock_file = open_lock_file(&lock_path)?;
        match lock_file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!("agent plugin host is already active: {}", instance_dir.display()),
                ));
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
        // The file that the holders of the programs of this Horizon lock.
        if let Err(error) = std::fs::create_dir_all(&instance_dir).and_then(|()| open_lock_file(&held_path(&lock_path)))
        {
            drop(lock_file);
            let _ = std::fs::remove_file(&lock_path);
            return Err(error);
        }
        Ok(Self {
            host_dir: instance_dir,
            lock_path,
            lock_file: Some(lock_file),
            skill_roots: Vec::new(),
            agy_mcp_owner: None,
            codex_hooks: None,
            agy_hooks: None,
        })
    }

    #[cfg(test)]
    fn bind_user_skills(&mut self, dirs: &[PathBuf]) -> io::Result<()> {
        self.bind_user_skills_with_cleanup(dirs, &[])
    }

    fn bind_user_skills_with_cleanup(&mut self, dirs: &[PathBuf], extra_cleanup: &[PathBuf]) -> io::Result<()> {
        let host_id = self
            .host_dir
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "agent plugin host directory has no name"))?;
        self.skill_roots = bind_skill_roots(host_id, dirs, extra_cleanup);
        Ok(())
    }

    fn bind_guarded_cleanup_skills(&mut self, dirs: &[PathBuf], guard: fn(&Path) -> io::Result<()>) -> io::Result<()> {
        let host_id = self
            .host_dir
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "agent plugin host directory has no name"))?;
        for dir in dirs {
            match bind_guarded_cleanup_skill_root(host_id, dir.clone(), guard) {
                Ok(lease) => self.skill_roots.push(lease),
                Err(error) => {
                    tracing::warn!(path = %dir.display(), %error, "failed to bind retired skill cleanup root");
                }
            }
        }
        Ok(())
    }

    fn bind_grok_mcp_skill(
        &mut self,
        grok_root: &Path,
        skill_name: &str,
        staging_prefix: &str,
        files: &[EmbeddedFile],
        validate: fn(&Path) -> io::Result<()>,
        browser_bound: bool,
    ) {
        let Some(host_id) = self.host_dir.file_name() else {
            return;
        };
        let skill_dir = grok_root.join("skills").join(skill_name);
        match bind_prepared_skill_root(host_id, skill_dir.clone(), validate, || {
            if browser_bound {
                validate(&skill_dir)?;
                install_skill_dir(&skill_dir, staging_prefix, files)?;
            }
            Ok(())
        }) {
            Ok(lease) => self.skill_roots.push(lease),
            Err(error) => {
                tracing::warn!(
                    path = %skill_dir.display(),
                    skill = skill_name,
                    %error,
                    "Grok skill unavailable; preserving existing content"
                );
            }
        }
    }

    fn bind_grok_extra_skills(&mut self, grok_root: &Path, browser_bound: bool) {
        self.bind_grok_mcp_skill(
            grok_root,
            HORIZON_CAST_SKILL,
            ".horizon-cast-",
            CAST_SKILL_FILES,
            validate_cast_skill,
            browser_bound,
        );
        self.bind_grok_mcp_skill(
            grok_root,
            HORIZON_DEVICE_SKILL,
            ".horizon-device-",
            DEVICE_SKILL_FILES,
            validate_device_skill,
            browser_bound,
        );
        self.bind_grok_mcp_skill(
            grok_root,
            HORIZON_MACHINES_SKILL,
            ".horizon-machines-",
            MACHINES_SKILL_FILES,
            validate_machines_skill,
            browser_bound,
        );
        self.bind_grok_mcp_skill(
            grok_root,
            HORIZON_MOBILE_SKILL,
            ".horizon-mobile-",
            MOBILE_SKILL_FILES,
            validate_mobile_skill,
            browser_bound,
        );
        self.bind_grok_mcp_skill(
            grok_root,
            HORIZON_SYNC_SKILL,
            ".horizon-sync-",
            SYNC_SKILL_FILES,
            validate_sync_skill,
            browser_bound,
        );
    }

    fn bind_agy(&mut self, agy_root: &Path, entry: AgentMcpEntry<'_>) {
        let Some(host_id) = self.host_dir.file_name().map(std::ffi::OsStr::to_os_string) else {
            return;
        };
        let mcp_bound = match agy_mcp::register_or_defer_to_owner(agy_root, entry.command, entry.browser_host) {
            Ok(agy_mcp::RegistrationOutcome::Owned { owner_lock, .. }) => {
                self.agy_mcp_owner = Some(owner_lock);
                true
            }
            Ok(agy_mcp::RegistrationOutcome::HeldByLiveHost) => {
                tracing::info!(
                    path = %agy_root.display(),
                    "another live Horizon host owns Agy MCP configuration; preserving active host entry"
                );
                self.agy_mcp_owner = None;
                true
            }
            Err(error) => {
                tracing::warn!(%error, "Agy browser integration unavailable; preserving existing settings");
                self.agy_mcp_owner = None;
                false
            }
        };
        agy_mcp::bind_skills(&mut self.skill_roots, agy_root, &host_id, mcp_bound);
        if cfg!(unix) {
            match agy_hooks::bind(agy_root, &host_id) {
                Ok(hooks) => self.agy_hooks = Some(hooks),
                Err(error) => tracing::warn!(%error, "Agy work hooks unavailable; preserving existing hooks"),
            }
        }
    }

    fn bind_codex_hooks(&mut self, codex_home: &Path) {
        let Some(host_id) = self.host_dir.file_name() else {
            return;
        };
        match codex_hooks::bind(codex_home, host_id) {
            Ok(hooks) => self.codex_hooks = Some(hooks),
            Err(error) => tracing::warn!(%error, "Codex work hooks unavailable; preserving existing hooks"),
        }
    }

    fn owns_agy_mcp(&self) -> bool {
        self.agy_mcp_owner.is_some()
    }

    fn covers_skill_dir(&self, skill_dir: &Path) -> bool {
        self.skill_roots.iter().any(|root| root.covers_skill_dir(skill_dir))
    }
}

impl Drop for AgentPluginHostLease {
    fn drop(&mut self) {
        drop(self.agy_mcp_owner.take());
        release_skill_roots(&mut self.skill_roots);
        let held = held_by_a_holder(&self.lock_path);
        if let Some(hooks) = self.codex_hooks.take() {
            hooks.release(held);
        }
        if let Some(hooks) = self.agy_hooks.take() {
            hooks.release(held);
        }
        // A program of this Horizon that runs on in a holder reads this folder, so
        // the folder and its lease stay for the next Horizon of this home.
        if held {
            return;
        }
        let _ = std::fs::remove_file(held_path(&self.lock_path));
        if let Err(error) = std::fs::remove_dir_all(&self.host_dir)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %self.host_dir.display(), %error, "failed to remove agent plugin host directory");
        }
        drop(self.lock_file.take());
        if let Err(error) = std::fs::remove_file(&self.lock_path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %self.lock_path.display(), %error, "failed to remove agent plugin host lock");
        }
    }
}

pub(crate) struct AgentPluginHostGuard;

impl Drop for AgentPluginHostGuard {
    fn drop(&mut self) {
        release_held_agent_plugin_host();
    }
}

/// The browser MCP entry that Horizon writes for an agent: the program, and the
/// remote browser host that the entry names when the settings name one.
#[derive(Clone, Copy)]
struct AgentMcpEntry<'a> {
    command: &'a Path,
    browser_host: Option<&'a BrowserHostConfig>,
}

#[derive(Clone, Copy, Default)]
struct AgentHomes<'a> {
    user: Option<&'a Path>,
    grok: Option<&'a Path>,
    codex: Option<&'a Path>,
    agy_config: Option<&'a Path>,
}

/// The remote browser host that the settings name, or `None` when the agents of
/// this Horizon use the browser of this computer.
///
/// A settings store that cannot be read gives `None` here: the start reads it
/// again, and a store of another version is the report of that read.
pub(crate) fn browser_host_setting(config_path: &Path) -> Option<BrowserHostConfig> {
    let config = Config::read(config_path).ok().flatten()?;
    config.browser_host.names_host().then_some(config.browser_host)
}

pub(crate) fn install_agent_plugins(
    horizon_home: &HorizonHome,
    browser_host: Option<&BrowserHostConfig>,
) -> AgentPluginHostGuard {
    let user_home = user_home_dir();
    let grok_home = grok_home_dir();
    let codex_home = codex_home_dir();
    let homes = AgentHomes {
        user: user_home.as_deref(),
        grok: grok_home.as_deref(),
        codex: codex_home.as_deref(),
        agy_config: None,
    };
    *held_agent_plugin_lease() = install_agent_plugins_for(horizon_home, homes, browser_host);
    AgentPluginHostGuard
}

fn install_agent_plugins_for(
    horizon_home: &HorizonHome,
    homes: AgentHomes<'_>,
    browser_host: Option<&BrowserHostConfig>,
) -> Option<AgentPluginHostLease> {
    let mcp_command = browser_mcp_executable().unwrap_or_else(|| PathBuf::from("horizon"));
    let entry = AgentMcpEntry {
        command: &mcp_command,
        browser_host,
    };
    let kept = kept_host(horizon_home).and_then(|(host, lease)| {
        let taken = manifest::configure_host_instance(&host);
        tracing::info!(
            taken = taken.is_ok(),
            "agent programs of an earlier Horizon run on in holders"
        );
        taken.is_ok().then_some(lease)
    });
    let host_dir = horizon_home.agent_plugin_host_dir(manifest::host_instance());
    let claude_plugin_dir = horizon_home.claude_plugin_dir_for_host(manifest::host_instance());
    let mut lease = match kept.map_or_else(|| AgentPluginHostLease::acquire(host_dir.clone()), Ok) {
        Ok(lease) => lease,
        Err(error) => {
            tracing::warn!(%error, "failed to acquire agent plugin host lease");
            return None;
        }
    };
    if let Err(error) = work_hooks::install(&horizon_home.agent_work_plugin_dir_for_host(manifest::host_instance())) {
        tracing::warn!(%error, "work resume hooks unavailable");
    }
    let user_skill_dirs = user_skill_lease_dirs(homes.user, homes.codex);
    let extra_cleanup = user_skill_cleanup_dirs(homes);
    if let Err(error) = lease.bind_user_skills_with_cleanup(&user_skill_dirs, &extra_cleanup) {
        tracing::warn!(%error, "failed to bind Horizon skill root leases");
    }
    let retired_cloud_dirs = retired_cloud_skill_cleanup_dirs(homes);
    if let Err(error) = lease.bind_guarded_cleanup_skills(&retired_cloud_dirs, mcp_skills::validate_retired_cloud_skill)
    {
        tracing::warn!(%error, "failed to bind retired cloud skill cleanup");
    }
    let retired_speech_dirs = retired_speech_skill_cleanup_dirs(homes);
    if let Err(error) =
        lease.bind_guarded_cleanup_skills(&retired_speech_dirs, mcp_skills::validate_retired_speech_skill)
    {
        tracing::warn!(%error, "failed to bind retired speech skill cleanup");
    }
    if let Some(root) = provider_home(homes.grok, homes.user, ".grok") {
        match grok_mcp::bind_browser_skill(&root, manifest::host_instance().as_ref(), browser_host) {
            Ok(roots) => {
                lease.skill_roots.extend(roots);
                lease.bind_grok_extra_skills(&root, true);
            }
            Err(error) => {
                tracing::warn!(%error, "Grok browser integration unavailable; preserving existing settings");
                lease.bind_grok_extra_skills(&root, false);
            }
        }
    }
    if let Some(root) = agy_mcp::config_dir(homes.agy_config, homes.user) {
        lease.bind_agy(&root, entry);
    }
    if cfg!(unix)
        && let Some(root) = provider_home(homes.codex, homes.user, ".codex")
    {
        lease.bind_codex_hooks(&root);
    }
    sync_leased_user_skills(&lease, horizon_home, &claude_plugin_dir, homes, entry);

    match prune_stale_agent_plugin_hosts(&host_dir) {
        Ok(pruned_hosts) if pruned_hosts > 0 => {
            tracing::info!(pruned_hosts, "pruned stale agent plugin hosts");
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "failed to prune stale agent plugin hosts"),
    }

    Some(lease)
}

pub(crate) fn release_held_agent_plugin_host() {
    drop(held_agent_plugin_lease().take());
}

pub(crate) fn exit_after_releasing_plugins(code: i32) -> ! {
    crate::screenshot::clear_exports();
    crate::device_widget::clear_recordings();
    release_held_agent_plugin_host();
    crate::desktop_profile::finish();
    std::process::exit(code);
}

fn held_agent_plugin_lease() -> std::sync::MutexGuard<'static, Option<AgentPluginHostLease>> {
    HELD_AGENT_PLUGIN_LEASE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn sync_leased_user_skills(
    lease: &AgentPluginHostLease,
    horizon_home: &HorizonHome,
    claude_plugin_dir: &Path,
    homes: AgentHomes<'_>,
    entry: AgentMcpEntry<'_>,
) {
    if let Some(home) = homes.user {
        for dir in abandoned_user_skill_dirs(home) {
            remove_horizon_skill_dir(&dir);
        }
    }
    match install_agent_plugins_impl(horizon_home, claude_plugin_dir, homes, entry, Some(lease)) {
        Ok(updated_files) if updated_files > 0 => {
            tracing::info!(updated_files, "synced embedded Horizon agent plugins");
        }
        Ok(_) => {}
        Err(error) => tracing::warn!("failed to sync embedded Horizon agent plugins: {error}"),
    }
}

fn agent_plugin_host_lock_path(instance_dir: &Path) -> io::Result<PathBuf> {
    let plugin_root = instance_dir
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "agent plugin host directory has no parent"))?;
    let host_name = instance_dir
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "agent plugin host directory has no name"))?;
    let mut name = host_name.to_os_string();
    name.push(".lock");
    Ok(plugin_root.join(name))
}

/// The file beside the lease of a host that the holders of its programs lock, as
/// `HorizonHome::agent_plugin_host_held_path` names it.
fn held_path(lock_path: &Path) -> PathBuf {
    lock_path.with_extension("held")
}

/// Whether a holder runs a program of the host of `lock_path`.
fn held_by_a_holder(lock_path: &Path) -> bool {
    open_lock_file(&held_path(lock_path)).is_ok_and(|held| matches!(held.try_lock(), Err(TryLockError::WouldBlock)))
}

/// The lease of a Horizon of this home that ended while its agent programs run on
/// in holders, with its identity. The tools of those programs carry that identity,
/// so the Horizon that takes it answers them. A Horizon that still runs holds its
/// lease, and a folder that no holder reads is removed here as the prune removes it.
fn kept_host(horizon_home: &HorizonHome) -> Option<(String, AgentPluginHostLease)> {
    let hosts = std::fs::read_dir(horizon_home.agent_plugin_hosts_dir()).ok()?;
    hosts.flatten().find_map(|entry| {
        let host = HorizonHome::decode_agent_plugin_host_dir_name(entry.file_name().to_str()?)?;
        let lease = AgentPluginHostLease::acquire(entry.path()).ok()?;
        held_by_a_holder(&lease.lock_path).then_some((host, lease))
    })
}

fn open_lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
}

fn prune_stale_agent_plugin_hosts(current_instance_dir: &Path) -> std::io::Result<usize> {
    let plugin_root = current_instance_dir.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "agent plugin host directory has no parent",
        )
    })?;
    let prune_lock = open_lock_file(&plugin_root.join(".prune.lock"))?;
    match prune_lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(0),
        Err(TryLockError::Error(error)) => return Err(error),
    }

    let mut pruned_hosts = 0usize;
    for entry in std::fs::read_dir(plugin_root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || entry.path() == current_instance_dir {
            continue;
        }
        let candidate_dir = entry.path();
        let host_lock_path = agent_plugin_host_lock_path(&candidate_dir)?;
        let host_lock = open_lock_file(&host_lock_path)?;
        match host_lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => continue,
            Err(TryLockError::Error(error)) => return Err(error),
        }
        if held_by_a_holder(&host_lock_path) {
            continue;
        }
        let _ = std::fs::remove_file(held_path(&host_lock_path));
        match std::fs::remove_dir_all(&candidate_dir) {
            Ok(()) => pruned_hosts += 1,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        drop(host_lock);
        match std::fs::remove_file(host_lock_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(pruned_hosts)
}

fn install_agent_plugins_impl(
    horizon_home: &HorizonHome,
    claude_plugin_dir: &Path,
    homes: AgentHomes<'_>,
    entry: AgentMcpEntry<'_>,
    lease: Option<&AgentPluginHostLease>,
) -> std::io::Result<usize> {
    let mut updated_files = 0usize;

    updated_files += sync_plugin_files(claude_plugin_dir, CLAUDE_PLUGIN_FILES)?;
    updated_files += usize::from(sync_file_if_changed(
        &claude_plugin_dir.join(".mcp.json"),
        &claude_mcp_config(entry.command, entry.browser_host)?,
    )?);
    remove_horizon_skill_dir(&horizon_home.codex_integrations_dir().join(RETIRED_NOTIFY_SKILL));
    remove_horizon_skill_dir(&horizon_home.codex_integrations_dir().join(RETIRED_APP_TESTING_SKILL));
    remove_horizon_skill_dir(&horizon_home.codex_integrations_dir().join(RETIRED_CLOUD_SKILL));
    remove_horizon_skill_dir(&horizon_home.codex_integrations_dir().join(RETIRED_SPEECH_SKILL));
    updated_files += sync_plugin_files(&horizon_home.codex_browser_skill_dir(), BROWSER_SKILL_FILES)?;
    for (skill, files) in EXTRA_SKILLS {
        updated_files += sync_plugin_files(&horizon_home.codex_integrations_dir().join(skill), files)?;
    }

    if let Some(grok_root) = provider_home(homes.grok, homes.user, ".grok") {
        let browser_dir = grok_root.join("skills").join(HORIZON_BROWSER_SKILL);
        if skill_dir_is_leased(lease, &browser_dir) {
            match grok_mcp::register(&grok_root, entry.browser_host) {
                Ok(changed) => {
                    updated_files += usize::from(changed);
                    updated_files += sync_plugin_files(&browser_dir, BROWSER_SKILL_FILES)?;
                    for (skill, files) in EXTRA_SKILLS {
                        let skill_dir = grok_root.join("skills").join(skill);
                        if skill_dir_is_leased(lease, &skill_dir) {
                            updated_files += sync_plugin_files(&skill_dir, files)?;
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "Grok browser integration unavailable; preserving existing settings");
                }
            }
        }
    }
    if let Some(agy_root) = agy_mcp::config_dir(homes.agy_config, homes.user) {
        updated_files += agy_mcp::sync(&agy_root, entry.command, entry.browser_host, lease)?;
    }
    if let Some(codex_root) = provider_home(homes.codex, homes.user, ".codex") {
        let browser_dir = codex_root.join("skills").join(HORIZON_BROWSER_SKILL);
        if skill_dir_is_leased(lease, &browser_dir) {
            updated_files += sync_plugin_files(&browser_dir, BROWSER_SKILL_FILES)?;
        }
        for (skill, files) in EXTRA_SKILLS {
            let skill_dir = codex_root.join("skills").join(skill);
            if skill_dir_is_leased(lease, &skill_dir) {
                updated_files += sync_plugin_files(&skill_dir, files)?;
            }
        }
    }

    Ok(updated_files)
}

fn skill_dir_is_leased(lease: Option<&AgentPluginHostLease>, skill_dir: &Path) -> bool {
    lease.is_none_or(|lease| lease.covers_skill_dir(skill_dir))
}

fn user_skill_lease_dirs(user_home: Option<&Path>, codex_home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(codex_root) = provider_home(codex_home, user_home, ".codex") {
        dirs.push(codex_root.join("skills").join(HORIZON_BROWSER_SKILL));
        for (skill, _) in EXTRA_SKILLS {
            dirs.push(codex_root.join("skills").join(skill));
        }
    }
    dirs
}

fn user_skill_cleanup_dirs(homes: AgentHomes<'_>) -> Vec<PathBuf> {
    let mut dirs = homes.user.map(abandoned_user_skill_dirs).unwrap_or_default();
    if let Some(home) = homes.user {
        for skill_root in RETIRED_NOTIFY_SKILL_ROOTS {
            dirs.push(user_skill_dir(home, skill_root, RETIRED_NOTIFY_SKILL));
        }
    }
    if let Some(root) = provider_home(homes.grok, homes.user, ".grok") {
        dirs.push(root.join("skills").join(RETIRED_NOTIFY_SKILL));
        dirs.push(root.join("skills").join(RETIRED_APP_TESTING_SKILL));
    }
    if let Some(root) = provider_home(homes.codex, homes.user, ".codex") {
        dirs.push(root.join("skills").join(RETIRED_NOTIFY_SKILL));
        dirs.push(root.join("skills").join(RETIRED_OFFLOAD_SKILL));
        dirs.push(root.join("skills").join(RETIRED_APP_TESTING_SKILL));
    }
    if let Some(root) =
        agy_mcp::config_dir(homes.agy_config, homes.user).filter(|root| agy_mcp::can_manage_skills_under(root))
    {
        dirs.push(root.join("skills").join(RETIRED_NOTIFY_SKILL));
        dirs.push(root.join("skills").join(RETIRED_OFFLOAD_SKILL));
        dirs.push(root.join("skills").join(RETIRED_APP_TESTING_SKILL));
    }
    dirs
}

fn retired_guarded_skill_cleanup_dirs(skill_name: &str, homes: AgentHomes<'_>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(root) = provider_home(homes.grok, homes.user, ".grok") {
        dirs.push(root.join("skills").join(skill_name));
    }
    if let Some(root) = provider_home(homes.codex, homes.user, ".codex") {
        let dir = root.join("skills").join(skill_name);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    if let Some(root) =
        agy_mcp::config_dir(homes.agy_config, homes.user).filter(|root| agy_mcp::can_manage_skills_under(root))
    {
        let dir = root.join("skills").join(skill_name);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn retired_cloud_skill_cleanup_dirs(homes: AgentHomes<'_>) -> Vec<PathBuf> {
    retired_guarded_skill_cleanup_dirs(RETIRED_CLOUD_SKILL, homes)
}

fn retired_speech_skill_cleanup_dirs(homes: AgentHomes<'_>) -> Vec<PathBuf> {
    retired_guarded_skill_cleanup_dirs(RETIRED_SPEECH_SKILL, homes)
}

fn abandoned_user_skill_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for skill_root in ABANDONED_BROWSER_SKILL_ROOTS {
        dirs.push(user_skill_dir(home, skill_root, HORIZON_BROWSER_SKILL));
    }
    dirs
}

fn provider_home(override_home: Option<&Path>, user_home: Option<&Path>, default_dir: &str) -> Option<PathBuf> {
    override_home
        .map(Path::to_path_buf)
        .or_else(|| user_home.map(|home| home.join(default_dir)))
}

fn user_skill_dir(home: &Path, skill_root: &[&str], skill_name: &str) -> PathBuf {
    let mut dir = home.to_path_buf();
    for part in skill_root {
        dir.push(part);
    }
    dir.push(skill_name);
    dir
}

fn claude_mcp_config(command: &Path, browser_host: Option<&BrowserHostConfig>) -> std::io::Result<String> {
    let command = command.to_str().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Horizon executable path is not valid UTF-8",
        )
    })?;
    serde_json::to_string_pretty(&serde_json::json!({
        "horizon-browser": {
            "command": command,
            "args": browser_mcp_args(browser_host),
            // Per-server timeout is also Claude Code's idle-abort floor.
            // One hour of handoff wait plus 60s to deliver the result.
            "timeout": 3_660_000
        }
    }))
    .map_err(std::io::Error::other)
}

fn sync_plugin_files(base: &Path, files: &[EmbeddedFile]) -> std::io::Result<usize> {
    let mut updated_files = 0usize;

    for embedded_file in files {
        let path = base.join(embedded_file.relative_path);
        if sync_file_if_changed(&path, embedded_file.content)? {
            updated_files += 1;
        }
    }

    Ok(updated_files)
}

fn sync_file_if_changed(path: &Path, content: &str) -> std::io::Result<bool> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(false);
    }

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;

    let mut temp_file = tempfile::NamedTempFile::new_in(parent)?;
    temp_file.write_all(content.as_bytes())?;
    temp_file.flush()?;
    temp_file.persist(path).map_err(|error| error.error)?;
    Ok(true)
}

#[cfg(test)]
mod kept_folder_tests;

#[cfg(test)]
mod retired_skill_tests;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use horizon_core::HorizonHome;

    use super::{
        AgentHomes, AgentMcpEntry, AgentPluginHostLease, BROWSER_SKILL_FILES, CAST_SKILL_FILES, DEVICE_SKILL_FILES,
        EmbeddedFile, HORIZON_BROWSER_SKILL, HORIZON_CAST_SKILL, HORIZON_DEVICE_SKILL, HORIZON_MACHINES_SKILL,
        HORIZON_MOBILE_SKILL, HORIZON_SYNC_SKILL, MACHINES_SKILL_FILES, MOBILE_SKILL_FILES, RETIRED_NOTIFY_SKILL,
        RETIRED_NOTIFY_SKILL_ROOTS, RETIRED_SPEECH_SKILL, SYNC_SKILL_FILES, abandoned_user_skill_dirs,
        agent_plugin_host_lock_path, claude_mcp_config, install_agent_plugins_impl, open_lock_file,
        prune_stale_agent_plugin_hosts, sync_file_if_changed, sync_leased_user_skills, sync_plugin_files,
        user_skill_cleanup_dirs, user_skill_dir, user_skill_lease_dirs,
    };

    fn write_skill_dir(path: &Path, body: &str) {
        std::fs::create_dir_all(path).expect("skill dir");
        std::fs::write(path.join("SKILL.md"), body).expect("skill file");
    }

    fn write_blocked_file(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("blocked parent");
        }
        std::fs::write(path, "not a directory").expect("blocked file");
    }

    #[test]
    fn user_skill_lease_dirs_cover_private_homes_not_abandoned_broadcasts() {
        let home = Path::new("/tmp/horizon-user");
        let dirs = user_skill_lease_dirs(Some(home), None);
        let abandoned = abandoned_user_skill_dirs(home);

        assert!(dirs.contains(&home.join(".codex/skills/horizon-browser")));
        assert!(dirs.contains(&home.join(".codex/skills/horizon-cast")));
        assert!(dirs.contains(&home.join(".codex/skills/horizon-device")));
        assert!(dirs.contains(&home.join(".codex/skills/horizon-machines")));
        assert!(dirs.contains(&home.join(".codex/skills/horizon-mobile")));
        assert!(dirs.contains(&home.join(".codex/skills/horizon-sync")));
        assert!(!dirs.contains(&home.join(".grok/skills/horizon-cast")));
        assert!(!dirs.contains(&home.join(".grok/skills/horizon-device")));
        assert!(!dirs.contains(&home.join(".grok/skills/horizon-machines")));
        assert!(!dirs.contains(&home.join(".grok/skills/horizon-mobile")));
        assert!(!dirs.contains(&home.join(".grok/skills/horizon-sync")));
        assert!(!dirs.contains(&home.join(".codex/skills/horizon-speech")));
        assert!(!dirs.contains(&home.join(".claude/skills/horizon-speech")));
        assert!(!dirs.contains(&home.join(".agents/skills/horizon-browser")));
        assert!(!dirs.contains(&home.join(".agents/skills/horizon-device")));
        assert!(!dirs.contains(&home.join(".kilocode/skills/horizon-browser")));
        assert!(!dirs.contains(&home.join(".kilocode/skills/horizon-device")));
        assert!(!dirs.contains(&home.join(".grok/skills/horizon-browser")));
        assert!(!dirs.contains(&home.join(".gemini/config/skills/horizon-browser")));
        assert!(abandoned.contains(&home.join(".agents/skills/horizon-browser")));
        assert!(abandoned.contains(&home.join(".kilocode/skills/horizon-browser")));
    }

    #[test]
    fn retired_notify_skill_is_cleanup_only_in_every_former_home() {
        let home = Path::new("/tmp/horizon-user");
        let grok = Path::new("/tmp/custom-grok");
        let agy = Path::new("/tmp/custom-agy");
        let dirs = user_skill_lease_dirs(Some(home), None);
        let cleanup = user_skill_cleanup_dirs(AgentHomes {
            user: Some(home),
            grok: Some(grok),
            codex: None,
            agy_config: Some(agy),
        });

        for skill_root in RETIRED_NOTIFY_SKILL_ROOTS {
            let retired = user_skill_dir(home, skill_root, RETIRED_NOTIFY_SKILL);
            assert!(cleanup.contains(&retired), "{}", retired.display());
            assert!(!dirs.contains(&retired), "{}", retired.display());
        }
        assert!(cleanup.contains(&grok.join("skills/horizon-notify")));
        assert!(cleanup.contains(&agy.join("skills/horizon-notify")));
        assert!(cleanup.contains(&home.join(".codex/skills/horizon-notify")));
        assert!(!dirs.contains(&home.join(".codex/skills/horizon-notify")));
    }

    #[test]
    fn sync_file_if_changed_writes_missing_file() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("skill").join("SKILL.md");

        let updated = sync_file_if_changed(&path, "version-1").expect("write file");

        assert!(updated);
        assert_eq!(std::fs::read_to_string(path).expect("read file"), "version-1");
    }

    #[test]
    fn sync_file_if_changed_skips_identical_content() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("SKILL.md");
        std::fs::write(&path, "same").expect("seed file");

        let updated = sync_file_if_changed(&path, "same").expect("sync file");

        assert!(!updated);
    }

    #[test]
    fn the_local_mcp_entry_is_unchanged_and_a_named_host_runs_the_bridge() {
        let local = claude_mcp_config(Path::new("/opt/horizon"), None).expect("local entry");
        assert_eq!(
            local,
            r#"{
  "horizon-browser": {
    "args": [
      "--browser-mcp"
    ],
    "command": "/opt/horizon",
    "timeout": 3660000
  }
}"#,
            "without a named host the entry is the local server, byte for byte"
        );

        let browser_host = horizon_core::BrowserHostConfig {
            ssh_target: Some("browser-vm".to_string()),
            profile: Some("mail".to_string()),
        };
        let remote = claude_mcp_config(Path::new("/opt/horizon"), Some(&browser_host)).expect("remote entry");
        let parsed: serde_json::Value = serde_json::from_str(&remote).expect("JSON entry");
        assert_eq!(parsed["horizon-browser"]["command"], serde_json::json!("/opt/horizon"));
        assert_eq!(
            parsed["horizon-browser"]["args"],
            serde_json::json!(["--browser-mcp", "--remote", "browser-vm", "--profile", "mail"]),
            "the same executable runs the bridge to the named host"
        );
        assert_eq!(
            parsed["horizon-browser"]["timeout"],
            serde_json::json!(3_660_000),
            "the bridge keeps the handoff timeout of the local entry"
        );

        let target_only = horizon_core::BrowserHostConfig {
            ssh_target: Some("browser-vm".to_string()),
            profile: None,
        };
        let remote = claude_mcp_config(Path::new("/opt/horizon"), Some(&target_only)).expect("entry");
        let parsed: serde_json::Value = serde_json::from_str(&remote).expect("JSON entry");
        assert_eq!(
            parsed["horizon-browser"]["args"],
            serde_json::json!(["--browser-mcp", "--remote", "browser-vm"]),
            "an absent profile adds no argument"
        );

        let empty = horizon_core::BrowserHostConfig::default();
        assert_eq!(
            claude_mcp_config(Path::new("/opt/horizon"), Some(&empty)).expect("entry"),
            local,
            "an entry that names no host keeps the local server"
        );
    }

    #[test]
    fn sync_plugin_files_reports_only_changed_files() {
        let temp = tempfile::tempdir().expect("temp dir");
        let files = [
            EmbeddedFile {
                relative_path: "a.txt",
                content: "alpha",
            },
            EmbeddedFile {
                relative_path: "nested/b.txt",
                content: "beta",
            },
        ];

        let first = sync_plugin_files(temp.path(), &files).expect("first sync");
        let second = sync_plugin_files(temp.path(), &files).expect("second sync");

        assert_eq!(first, 2);
        assert_eq!(second, 0);
    }

    fn assert_installed_skill(path: &Path, content: &str) {
        assert_eq!(
            std::fs::read_to_string(path).unwrap_or_else(|_| panic!("skill missing at {}", path.display())),
            content,
        );
    }

    fn assert_browser_skill_contents() {
        assert!(BROWSER_SKILL_FILES[0].content.contains("browser_visibility"));
        assert!(BROWSER_SKILL_FILES[0].content.contains("browser_network_watch"));
        assert!(
            !BROWSER_SKILL_FILES[0].content.contains("device_panel"),
            "browser skill must not own removed native VNC Device panel lifecycle"
        );
    }

    fn assert_skill_absent(path: &Path, reason: &str) {
        assert!(!path.exists(), "{reason}");
    }

    fn assert_cast_and_device_skills_installed(horizon_home: &HorizonHome, claude_plugin_dir: &Path, user_home: &Path) {
        assert_installed_skill(
            &user_home.join(".codex/skills/horizon-cast/SKILL.md"),
            CAST_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".codex/skills/horizon-cast/references/casting.md"),
            CAST_SKILL_FILES[1].content,
        );
        assert_installed_skill(
            &user_home.join(".grok/skills/horizon-cast/SKILL.md"),
            CAST_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".grok/skills/horizon-cast/references/casting.md"),
            CAST_SKILL_FILES[1].content,
        );
        assert_installed_skill(
            &user_home.join(".gemini/config/skills/horizon-cast/SKILL.md"),
            CAST_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".gemini/config/skills/horizon-cast/references/casting.md"),
            CAST_SKILL_FILES[1].content,
        );
        assert_installed_skill(
            &user_home.join(".codex/skills/horizon-device/SKILL.md"),
            DEVICE_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".grok/skills/horizon-device/SKILL.md"),
            DEVICE_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".gemini/config/skills/horizon-device/SKILL.md"),
            DEVICE_SKILL_FILES[0].content,
        );
        assert!(
            horizon_home
                .codex_integrations_dir()
                .join(HORIZON_CAST_SKILL)
                .join("SKILL.md")
                .exists()
        );
        assert!(
            horizon_home
                .codex_integrations_dir()
                .join(HORIZON_CAST_SKILL)
                .join("references/casting.md")
                .exists()
        );
        assert!(
            horizon_home
                .codex_integrations_dir()
                .join(HORIZON_DEVICE_SKILL)
                .join("SKILL.md")
                .exists()
        );
        assert!(claude_plugin_dir.join("skills/horizon-cast/SKILL.md").exists());
        assert!(
            claude_plugin_dir
                .join("skills/horizon-cast/references/casting.md")
                .exists()
        );
        assert!(claude_plugin_dir.join("skills/horizon-device/SKILL.md").exists());
    }

    fn assert_mobile_and_machines_skills_installed(
        horizon_home: &HorizonHome,
        claude_plugin_dir: &Path,
        user_home: &Path,
    ) {
        assert_installed_skill(
            &user_home.join(".codex/skills/horizon-mobile/SKILL.md"),
            MOBILE_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".codex/skills/horizon-mobile/scripts/mobile_session.py"),
            MOBILE_SKILL_FILES[4].content,
        );
        assert_installed_skill(
            &user_home.join(".grok/skills/horizon-mobile/SKILL.md"),
            MOBILE_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".grok/skills/horizon-mobile/scripts/mobile_session.py"),
            MOBILE_SKILL_FILES[4].content,
        );
        assert_installed_skill(
            &user_home.join(".gemini/config/skills/horizon-mobile/SKILL.md"),
            MOBILE_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".gemini/config/skills/horizon-mobile/scripts/mobile_session.py"),
            MOBILE_SKILL_FILES[4].content,
        );
        assert!(
            horizon_home
                .codex_integrations_dir()
                .join(HORIZON_MOBILE_SKILL)
                .join("scripts/mobile_session.py")
                .exists()
        );
        assert!(claude_plugin_dir.join("skills/horizon-mobile/SKILL.md").exists());
        assert!(
            claude_plugin_dir
                .join("skills/horizon-mobile/scripts/mobile_session.py")
                .exists()
        );
        assert_skill_absent(
            &user_home.join(".agents/skills/horizon-mobile"),
            "horizon-mobile must not broadcast through ~/.agents/skills",
        );
        assert_installed_skill(
            &user_home.join(".codex/skills/horizon-machines/SKILL.md"),
            MACHINES_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".codex/skills/horizon-machines/references/hetzner.md"),
            MACHINES_SKILL_FILES[4].content,
        );
        assert_installed_skill(
            &user_home.join(".grok/skills/horizon-machines/SKILL.md"),
            MACHINES_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".gemini/config/skills/horizon-machines/SKILL.md"),
            MACHINES_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".gemini/config/skills/horizon-machines/references/runpod.md"),
            MACHINES_SKILL_FILES[5].content,
        );
        assert!(
            horizon_home
                .codex_integrations_dir()
                .join(HORIZON_MACHINES_SKILL)
                .join("references/tailscale.md")
                .exists()
        );
        assert!(claude_plugin_dir.join("skills/horizon-machines/SKILL.md").exists());
        assert!(
            claude_plugin_dir
                .join("skills/horizon-machines/references/runpod.md")
                .exists()
        );
        assert_skill_absent(
            &user_home.join(".agents/skills/horizon-machines"),
            "horizon-machines must not broadcast through ~/.agents/skills",
        );
        assert_sync_skill_installed(horizon_home, claude_plugin_dir, user_home);
    }

    fn assert_sync_skill_installed(horizon_home: &HorizonHome, claude_plugin_dir: &Path, user_home: &Path) {
        assert_installed_skill(
            &user_home.join(".codex/skills/horizon-sync/SKILL.md"),
            SYNC_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".codex/skills/horizon-sync/references/cloud-home.md"),
            SYNC_SKILL_FILES[1].content,
        );
        assert_installed_skill(
            &user_home.join(".codex/skills/horizon-sync/references/move-home.md"),
            SYNC_SKILL_FILES[2].content,
        );
        assert_installed_skill(
            &user_home.join(".grok/skills/horizon-sync/SKILL.md"),
            SYNC_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".gemini/config/skills/horizon-sync/SKILL.md"),
            SYNC_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".gemini/config/skills/horizon-sync/references/cloud-home.md"),
            SYNC_SKILL_FILES[1].content,
        );
        assert_installed_skill(
            &user_home.join(".gemini/config/skills/horizon-sync/references/move-home.md"),
            SYNC_SKILL_FILES[2].content,
        );
        assert!(
            horizon_home
                .codex_integrations_dir()
                .join(HORIZON_SYNC_SKILL)
                .join("references/cloud-home.md")
                .exists()
        );
        assert!(claude_plugin_dir.join("skills/horizon-sync/SKILL.md").exists());
        assert!(
            claude_plugin_dir
                .join("skills/horizon-sync/references/cloud-home.md")
                .exists()
        );
        assert_skill_absent(
            &user_home.join(".agents/skills/horizon-sync"),
            "horizon-sync must not broadcast through ~/.agents/skills",
        );
    }

    #[test]
    fn install_agent_plugins_syncs_skills_into_agent_homes_without_notify() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let user_home = temp.path().join("user-home");
        let claude_plugin_dir = horizon_home.claude_plugin_dir_for_host("host-a");

        let updated = install_agent_plugins_impl(
            &horizon_home,
            &claude_plugin_dir,
            AgentHomes {
                user: Some(&user_home),
                ..AgentHomes::default()
            },
            AgentMcpEntry {
                command: Path::new("/opt/horizon"),
                browser_host: None,
            },
            None,
        )
        .expect("install plugins");

        assert!(updated > 0);
        for skill_root in RETIRED_NOTIFY_SKILL_ROOTS {
            assert!(
                !user_skill_dir(&user_home, skill_root, RETIRED_NOTIFY_SKILL).exists(),
                "the retired notify skill must not be installed"
            );
        }
        assert!(!user_home.join(".grok/skills/horizon-notify").exists());
        assert!(!user_home.join(".gemini/config/skills/horizon-notify").exists());
        assert!(!user_home.join(".codex/skills/horizon-notify").exists());
        assert_installed_skill(
            &user_home.join(".codex/skills/horizon-browser/SKILL.md"),
            BROWSER_SKILL_FILES[0].content,
        );
        assert_installed_skill(
            &user_home.join(".gemini/config/skills/horizon-browser/SKILL.md"),
            BROWSER_SKILL_FILES[0].content,
        );
        assert_skill_absent(
            &user_home.join(".codex/skills/horizon-speech"),
            "the retired speech skill must not be installed",
        );
        assert_skill_absent(
            &horizon_home.codex_integrations_dir().join(RETIRED_SPEECH_SKILL),
            "the retired speech skill must not be installed in Horizon home",
        );
        assert_skill_absent(
            &claude_plugin_dir.join("skills/horizon-speech"),
            "the retired speech skill must not be bundled in the Claude plugin",
        );
        assert_skill_absent(
            &user_home.join(".agents/skills/horizon-browser/SKILL.md"),
            "browser MCP skill must not broadcast through ~/.agents/skills",
        );
        assert_skill_absent(
            &user_home.join(".kilocode/skills/horizon-browser/SKILL.md"),
            "browser MCP skill must not be exported to agents without Horizon MCP injection",
        );
        assert_cast_and_device_skills_installed(&horizon_home, &claude_plugin_dir, &user_home);
        assert_mobile_and_machines_skills_installed(&horizon_home, &claude_plugin_dir, &user_home);
        assert!(
            user_home.join(".grok/skills/horizon-browser/SKILL.md").exists(),
            "Grok receives the matching browser MCP skill"
        );
        assert!(
            !horizon_home
                .codex_integrations_dir()
                .join(RETIRED_NOTIFY_SKILL)
                .exists()
        );
        assert!(!claude_plugin_dir.join("skills/horizon-notify").exists());
        assert_browser_skill_contents();
        let mcp_config = std::fs::read_to_string(claude_plugin_dir.join(".mcp.json"))
            .expect("Claude MCP config should be installed");
        assert!(mcp_config.contains("/opt/horizon"));
        assert!(mcp_config.contains("--browser-mcp"));
        assert!(mcp_config.contains("3660000"));
        let agy_mcp_config = std::fs::read_to_string(user_home.join(".gemini/config/mcp_config.json"))
            .expect("Agy MCP config should be installed");
        assert!(agy_mcp_config.contains("/opt/horizon"));
        assert!(agy_mcp_config.contains("--browser-mcp"));
    }

    #[test]
    fn install_agent_plugins_removes_abandoned_broadcast_skills() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let user_home = temp.path().join("user-home");
        let claude_plugin_dir = horizon_home.claude_plugin_dir_for_host("host-a");
        for dir in abandoned_user_skill_dirs(&user_home) {
            write_skill_dir(&dir, "stale");
        }

        let mut lease =
            AgentPluginHostLease::acquire(horizon_home.agent_plugin_host_dir("host-a")).expect("host lease");
        lease
            .bind_user_skills(&super::user_skill_lease_dirs(Some(&user_home), None))
            .expect("bind user skills");
        sync_leased_user_skills(
            &lease,
            &horizon_home,
            &claude_plugin_dir,
            AgentHomes {
                user: Some(&user_home),
                ..AgentHomes::default()
            },
            AgentMcpEntry {
                command: Path::new("/opt/horizon"),
                browser_host: None,
            },
        );

        for dir in abandoned_user_skill_dirs(&user_home) {
            assert!(!dir.exists(), "abandoned skill should be removed: {}", dir.display());
        }
        assert!(!user_home.join(".kilocode/skills/horizon-notify").exists());
    }

    #[test]
    fn install_agent_plugins_honors_grok_and_agy_home_overrides() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let user_home = temp.path().join("user-home");
        let grok_home = temp.path().join("custom-grok");
        let agy_home = temp.path().join("custom-agy");
        let claude_plugin_dir = horizon_home.claude_plugin_dir_for_host("host-a");

        install_agent_plugins_impl(
            &horizon_home,
            &claude_plugin_dir,
            AgentHomes {
                user: Some(&user_home),
                grok: Some(&grok_home),
                codex: None,
                agy_config: Some(&agy_home),
            },
            AgentMcpEntry {
                command: Path::new("/opt/horizon"),
                browser_host: None,
            },
            None,
        )
        .expect("install plugins");

        assert_eq!(
            std::fs::read_to_string(grok_home.join("skills/horizon-browser/SKILL.md"))
                .expect("browser skill should be installed under GROK_HOME"),
            BROWSER_SKILL_FILES[0].content,
        );
        assert!(
            !user_home.join(".grok/skills/horizon-browser/SKILL.md").exists(),
            "GROK_HOME must replace ~/.grok for the browser skill rather than writing both"
        );
        assert_eq!(
            std::fs::read_to_string(agy_home.join("skills/horizon-machines/SKILL.md"))
                .expect("machines skill should be installed under Agy config override"),
            MACHINES_SKILL_FILES[0].content,
        );
        assert!(agy_home.join("mcp_config.json").is_file());
        assert!(
            !user_home.join(".gemini/config").exists(),
            "Agy config override must replace ~/.gemini/config rather than writing both"
        );
    }

    #[test]
    fn install_agent_plugins_keeps_mcp_commands_isolated_per_horizon_host() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let first_plugin_dir = horizon_home.claude_plugin_dir_for_host("host-a");
        let second_plugin_dir = horizon_home.claude_plugin_dir_for_host("host-b");

        install_agent_plugins_impl(
            &horizon_home,
            &first_plugin_dir,
            AgentHomes::default(),
            AgentMcpEntry {
                command: Path::new("/opt/horizon-a"),
                browser_host: None,
            },
            None,
        )
        .expect("install first host plugin");
        install_agent_plugins_impl(
            &horizon_home,
            &second_plugin_dir,
            AgentHomes::default(),
            AgentMcpEntry {
                command: Path::new("/opt/horizon-b"),
                browser_host: None,
            },
            None,
        )
        .expect("install second host plugin");

        let first_config = std::fs::read_to_string(first_plugin_dir.join(".mcp.json")).expect("first host config");
        let second_config = std::fs::read_to_string(second_plugin_dir.join(".mcp.json")).expect("second host config");
        assert!(first_config.contains("/opt/horizon-a"));
        assert!(!first_config.contains("/opt/horizon-b"));
        assert!(second_config.contains("/opt/horizon-b"));
        assert!(!second_config.contains("/opt/horizon-a"));
    }

    #[test]
    fn agent_plugin_host_lease_removes_its_directory_and_lock_on_drop() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let host_dir = horizon_home.agent_plugin_host_dir("host-a");
        let lock_path = agent_plugin_host_lock_path(&host_dir).expect("lock path");

        let lease = AgentPluginHostLease::acquire(host_dir.clone()).expect("host lease");
        assert!(host_dir.is_dir());
        assert!(lock_path.is_file());

        drop(lease);

        assert!(!host_dir.exists());
        assert!(!lock_path.exists());
    }

    #[test]
    fn last_agent_plugin_host_lease_removes_user_skills() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let skill_dir = temp.path().join("user-home/.grok/skills").join(HORIZON_DEVICE_SKILL);
        write_skill_dir(&skill_dir, "leased");
        let browser = temp.path().join("user-home/.grok/skills").join(HORIZON_BROWSER_SKILL);
        write_skill_dir(&browser, "keep");
        let unrelated = temp.path().join("user-home/.grok/skills/custom-skill");
        write_skill_dir(&unrelated, "keep");

        let host_dir = horizon_home.agent_plugin_host_dir("host-a");
        let mut lease = AgentPluginHostLease::acquire(host_dir).expect("host lease");
        lease
            .bind_user_skills(std::slice::from_ref(&skill_dir))
            .expect("bind user skills");
        drop(lease);

        assert!(!skill_dir.exists());
        assert!(browser.join("SKILL.md").is_file());
        assert!(unrelated.join("SKILL.md").is_file());
        assert!(
            skill_dir
                .parent()
                .expect("skill parent")
                .join(".horizon-leases/.lock")
                .is_file(),
            "last host must keep the skill-root coordination lock"
        );
    }

    #[test]
    fn bind_user_skills_keeps_acquired_roots_when_a_later_root_fails() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let leftover = temp.path().join("codex-a/skills").join(HORIZON_DEVICE_SKILL);
        write_skill_dir(&leftover, "stale");
        let blocked_parent = temp.path().join("blocked/skills");
        write_blocked_file(&blocked_parent);
        let blocked = blocked_parent.join(HORIZON_DEVICE_SKILL);

        let mut lease =
            AgentPluginHostLease::acquire(horizon_home.agent_plugin_host_dir("host-a")).expect("host lease");
        lease
            .bind_user_skills(&[leftover.clone(), blocked])
            .expect("partial bind must succeed");

        assert!(
            leftover.join("SKILL.md").is_file(),
            "writable roots stay leased when another root cannot be leased"
        );

        drop(lease);
        assert!(!leftover.exists());
        assert!(
            leftover
                .parent()
                .expect("skill parent")
                .join(".horizon-leases/.lock")
                .is_file(),
            "last host must keep the skill-root coordination lock"
        );
    }

    #[test]
    fn sync_skips_unleased_roots_without_blocking_writable_homes() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let user_home = temp.path().join("user-home");
        let claude_plugin_dir = horizon_home.claude_plugin_dir_for_host("host-a");
        write_blocked_file(&user_home.join(".config/opencode/skills"));
        write_blocked_file(&user_home.join(".agents/skills"));

        let mut lease =
            AgentPluginHostLease::acquire(horizon_home.agent_plugin_host_dir("host-a")).expect("host lease");
        lease
            .bind_user_skills(&user_skill_lease_dirs(Some(&user_home), None))
            .expect("bind writable roots");
        sync_leased_user_skills(
            &lease,
            &horizon_home,
            &claude_plugin_dir,
            AgentHomes {
                user: Some(&user_home),
                ..AgentHomes::default()
            },
            AgentMcpEntry {
                command: Path::new("/opt/horizon"),
                browser_host: None,
            },
        );

        assert!(user_home.join(".codex/skills/horizon-browser/SKILL.md").is_file());
        assert!(
            !user_home
                .join(".config/opencode/skills")
                .join("horizon-browser")
                .exists()
        );
        assert!(!user_home.join(".agents/skills/horizon-browser").exists());
    }

    #[test]
    fn last_host_removes_abandoned_browser_on_a_leased_root() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let device = temp
            .path()
            .join("user-home/.kilocode/skills")
            .join(HORIZON_DEVICE_SKILL);
        let browser = temp
            .path()
            .join("user-home/.kilocode/skills")
            .join(HORIZON_BROWSER_SKILL);
        write_skill_dir(&device, "leased");
        write_skill_dir(&browser, "abandoned");

        let mut lease =
            AgentPluginHostLease::acquire(horizon_home.agent_plugin_host_dir("host-a")).expect("host lease");
        lease
            .bind_user_skills_with_cleanup(std::slice::from_ref(&device), std::slice::from_ref(&browser))
            .expect("bind device with abandoned browser cleanup");
        drop(lease);

        assert!(!device.exists());
        assert!(!browser.exists());
    }

    #[test]
    fn last_host_for_a_skill_name_does_not_wait_on_a_sibling_skill() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let skills = temp.path().join("shared/skills");
        let device = skills.join(HORIZON_DEVICE_SKILL);
        let browser = skills.join(HORIZON_BROWSER_SKILL);
        write_skill_dir(&device, "shared");
        write_skill_dir(&browser, "codex-only");

        let mut grok =
            AgentPluginHostLease::acquire(horizon_home.agent_plugin_host_dir("grok-host")).expect("grok lease");
        let mut codex =
            AgentPluginHostLease::acquire(horizon_home.agent_plugin_host_dir("codex-host")).expect("codex lease");
        grok.bind_user_skills(std::slice::from_ref(&device))
            .expect("bind grok device");
        codex
            .bind_user_skills(&[device.clone(), browser.clone()])
            .expect("bind codex device and browser");

        drop(codex);
        assert!(device.join("SKILL.md").is_file());
        assert!(
            !browser.exists(),
            "last host for horizon-browser must remove it while device remains leased"
        );

        drop(grok);
        assert!(!device.exists());
    }

    #[test]
    fn last_host_removes_cleanup_only_abandoned_roots() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let device = temp.path().join("user-home/.claude/skills").join(HORIZON_DEVICE_SKILL);
        let abandoned = temp.path().join("user-home/.agents/skills").join(HORIZON_DEVICE_SKILL);
        write_skill_dir(&device, "leased");
        write_skill_dir(&abandoned, "stale");

        let mut lease =
            AgentPluginHostLease::acquire(horizon_home.agent_plugin_host_dir("host-a")).expect("host lease");
        lease
            .bind_user_skills_with_cleanup(std::slice::from_ref(&device), std::slice::from_ref(&abandoned))
            .expect("bind device with abandoned cleanup-only root");
        drop(lease);

        assert!(!device.exists());
        assert!(!abandoned.exists());
    }

    #[test]
    fn agent_plugin_host_lease_keeps_user_skills_while_another_host_is_live() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let skill_dir = temp.path().join("user-home/.codex/skills").join(HORIZON_BROWSER_SKILL);
        write_skill_dir(&skill_dir, "shared");

        let first_dir = horizon_home.agent_plugin_host_dir("host-a");
        let second_dir = horizon_home.agent_plugin_host_dir("host-b");
        let mut first = AgentPluginHostLease::acquire(first_dir).expect("first lease");
        let mut second = AgentPluginHostLease::acquire(second_dir).expect("second lease");
        first
            .bind_user_skills(std::slice::from_ref(&skill_dir))
            .expect("bind first skills");
        second
            .bind_user_skills(std::slice::from_ref(&skill_dir))
            .expect("bind second skills");

        drop(first);
        assert!(skill_dir.join("SKILL.md").is_file());

        drop(second);
        assert!(!skill_dir.exists());
    }

    #[test]
    fn last_host_removes_other_hosts_custom_skill_homes() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let first_skill = temp.path().join("codex-a/skills").join(HORIZON_DEVICE_SKILL);
        let second_skill = temp.path().join("codex-b/skills").join(HORIZON_BROWSER_SKILL);
        write_skill_dir(&first_skill, "host-a");
        write_skill_dir(&second_skill, "host-b");

        let mut first =
            AgentPluginHostLease::acquire(horizon_home.agent_plugin_host_dir("host-a")).expect("first lease");
        let mut second =
            AgentPluginHostLease::acquire(horizon_home.agent_plugin_host_dir("host-b")).expect("second lease");
        first
            .bind_user_skills(std::slice::from_ref(&first_skill))
            .expect("bind first skills");
        second
            .bind_user_skills(std::slice::from_ref(&second_skill))
            .expect("bind second skills");

        drop(first);
        assert!(!first_skill.exists());
        assert!(second_skill.join("SKILL.md").is_file());

        drop(second);
        assert!(!second_skill.exists());
    }

    #[test]
    fn user_skill_leases_coordinate_through_the_target_skill_root() {
        let temp = tempfile::tempdir().expect("temp dir");
        let first_home = HorizonHome::from_root(temp.path().join("horizon-a"));
        let second_home = HorizonHome::from_root(temp.path().join("horizon-b"));
        let skill_dir = temp.path().join("codex/skills").join(HORIZON_DEVICE_SKILL);
        write_skill_dir(&skill_dir, "shared");

        let mut first = AgentPluginHostLease::acquire(first_home.agent_plugin_host_dir("host-a")).expect("first lease");
        let mut second =
            AgentPluginHostLease::acquire(second_home.agent_plugin_host_dir("host-b")).expect("second lease");
        first
            .bind_user_skills(std::slice::from_ref(&skill_dir))
            .expect("bind first skills");
        second
            .bind_user_skills(std::slice::from_ref(&skill_dir))
            .expect("bind second skills");

        drop(first);
        assert!(skill_dir.join("SKILL.md").is_file());
        drop(second);
        assert!(!skill_dir.exists());
    }

    #[test]
    fn prune_stale_agent_plugin_hosts_keeps_active_hosts() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let current_host_dir = horizon_home.agent_plugin_host_dir("current-host");
        let active_host_dir = horizon_home.agent_plugin_host_dir("active-host");
        let stale_host_dir = horizon_home.agent_plugin_host_dir("stale-host");
        let current_lease = AgentPluginHostLease::acquire(current_host_dir.clone()).expect("current lease");
        let active_lease = AgentPluginHostLease::acquire(active_host_dir.clone()).expect("active lease");
        std::fs::create_dir_all(stale_host_dir.join("claude-code")).expect("stale host directory");

        let pruned_hosts = prune_stale_agent_plugin_hosts(&current_host_dir).expect("prune stale hosts");

        assert_eq!(pruned_hosts, 1);
        assert!(current_host_dir.is_dir());
        assert!(active_host_dir.is_dir());
        assert!(!stale_host_dir.exists());

        drop(active_lease);
        drop(current_lease);
    }

    #[test]
    fn prune_stale_agent_plugin_hosts_defers_to_another_pruner() {
        let temp = tempfile::tempdir().expect("temp dir");
        let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
        let current_host_dir = horizon_home.agent_plugin_host_dir("current-host");
        let stale_host_dir = horizon_home.agent_plugin_host_dir("stale-host");
        let current_lease = AgentPluginHostLease::acquire(current_host_dir.clone()).expect("current lease");
        std::fs::create_dir_all(&stale_host_dir).expect("stale host directory");
        let prune_lock = open_lock_file(&horizon_home.agent_plugin_hosts_dir().join(".prune.lock"))
            .expect("prune coordination file");
        prune_lock.try_lock().expect("prune lock");

        let pruned_hosts = prune_stale_agent_plugin_hosts(&current_host_dir).expect("deferred prune");

        assert_eq!(pruned_hosts, 0);
        assert!(stale_host_dir.is_dir());

        drop(prune_lock);
        drop(current_lease);
    }
}
