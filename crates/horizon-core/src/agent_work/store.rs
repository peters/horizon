mod marks;

use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::PanelKind;
use crate::horizon_home::safe_local_id;

use super::{HookEvent, SuspendRecord, TranscriptSnapshot, TurnLedger, TurnState};

pub use self::marks::PanelMark;

const SCHEMA_VERSION: u32 = 1;
const MAX_RECORD_BYTES: u64 = 256 * 1024;
const LOCK_WAIT: Duration = Duration::from_millis(200);
const STAGING_PREFIX: &str = ".tmp-";

#[derive(Debug, Deserialize)]
pub struct HookInput {
    #[serde(flatten)]
    pub event: HookEvent,
    pub cwd: PathBuf,
    pub transcript_path: PathBuf,
}

/// Private metadata only: prompts, tool arguments and transcript text are not
/// part of this record. The owner identity rejects delayed hooks from an older
/// process after the same panel has been reopened.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StoredWork {
    version: u32,
    pub panel_local_id: String,
    pub kind: PanelKind,
    pub owner_token: String,
    pub cwd: PathBuf,
    pub transcript_path: PathBuf,
    pub ledger: TurnLedger,
    pub handoff: Option<SuspendRecord>,
    pub consumed: bool,
}

/// Error payload wrapped in an [`io::Error`] (`InvalidData`) when a hook event
/// matches the panel launch owner and kind, but names a session that the
/// ledger refuses to follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForeignSession;

impl fmt::Display for ForeignSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("lifecycle event belongs to another session")
    }
}

impl std::error::Error for ForeignSession {}

#[derive(Clone, Debug)]
pub struct WorkStore {
    root: PathBuf,
}

impl WorkStore {
    #[must_use]
    pub fn new(horizon_root: &Path) -> Self {
        Self {
            root: horizon_root.join("agent-work"),
        }
    }

    /// Read an atomic snapshot without retaining a lock while inspecting a
    /// transcript or repository.
    ///
    /// # Errors
    /// Rejects invalid identities, oversized/corrupt records and future schemas.
    pub fn read(&self, panel_local_id: &str) -> io::Result<Option<StoredWork>> {
        let record = self.read_raw(panel_local_id)?;
        if let Some(record) = &record {
            self.check_health(panel_local_id, &record.owner_token)?;
        }
        Ok(record)
    }

    fn read_raw(&self, panel_local_id: &str) -> io::Result<Option<StoredWork>> {
        let path = self.record_path(panel_local_id)?;
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return Err(invalid("work record exceeds size limit"));
        }
        let record: StoredWork = serde_json::from_slice(&bytes).map_err(|_| invalid("invalid work record"))?;
        if record.version != SCHEMA_VERSION || record.panel_local_id != panel_local_id {
            return Err(invalid("work record identity or schema mismatch"));
        }
        Ok(Some(record))
    }

    /// Read the record of a panel for its sidebar row. The health marker vetoes
    /// automatic continuation of work, not attention reporting, so a failed hook
    /// keeps the row state.
    ///
    /// # Errors
    /// Rejects invalid identities and oversized or corrupt records.
    pub fn read_report(&self, panel_local_id: &str) -> io::Result<Option<StoredWork>> {
        self.read_raw(panel_local_id)
    }

    /// Remove the record, the mark and the health markers of a panel that left
    /// the board.
    ///
    /// # Errors
    /// Rejects an invalid identity and reports a file that it cannot remove.
    pub fn forget(&self, panel_local_id: &str) -> io::Result<()> {
        let forgotten_mark = self.forget_mark(panel_local_id);
        let _lock = self.lock(panel_local_id)?;
        let path = self.record_path(panel_local_id)?;
        let removed_record = match fs::remove_file(&path) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        #[cfg(unix)]
        if removed_record {
            sync_parent_directory(&path)?;
        }
        let health_dir = self.health_directory(panel_local_id)?;
        let removed_health = match fs::remove_dir_all(&health_dir) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        #[cfg(unix)]
        if removed_health {
            sync_parent_directory(&health_dir)?;
        }
        forgotten_mark
    }

    /// Bind evidence to a new launch before starting its provider process.
    /// Hooks cannot replace this owner. Use a fresh random token per launch.
    ///
    /// # Errors
    /// Returns an error for invalid identity, contention or persistence failure.
    pub fn register_owner(
        &self,
        panel: &str,
        kind: PanelKind,
        owner: &str,
        session_id: Option<&str>,
        cwd: &Path,
    ) -> io::Result<()> {
        if !matches!(
            kind,
            PanelKind::Claude | PanelKind::Codex | PanelKind::Pi | PanelKind::Agy | PanelKind::Grok
        ) || !cwd.is_absolute()
        {
            return Err(invalid("invalid launch identity"));
        }
        let health_path = self.health_path(panel, owner)?;
        let _lock = self.lock(panel)?;
        let previous = self.read_raw(panel)?;
        let generation = previous
            .as_ref()
            .map_or(0, |record| record.ledger.generation)
            .saturating_add(1);
        let keep = previous.as_ref().is_some_and(|record| {
            record.kind == kind
                && Some(record.ledger.session_id.as_str()) == session_id
                && self.check_health(panel, &record.owner_token).is_ok()
        });
        // The new launch shows how the last turn of its session ended. A failed
        // hook vetoes continuation, not attention, so health does not matter.
        let resting = previous
            .as_ref()
            .filter(|record| {
                record.kind == kind
                    && !record.ledger.session_id.is_empty()
                    && Some(record.ledger.session_id.as_str()) == session_id
            })
            .and_then(|record| record.ledger.rest());
        let mut record = if keep { previous } else { None }.unwrap_or_else(|| StoredWork {
            version: SCHEMA_VERSION,
            panel_local_id: panel.to_owned(),
            kind,
            owner_token: owner.to_owned(),
            cwd: cwd.to_path_buf(),
            transcript_path: PathBuf::new(),
            ledger: TurnLedger::default(),
            handoff: None,
            consumed: false,
        });
        owner.clone_into(&mut record.owner_token);
        record.cwd = cwd.to_path_buf();
        record.ledger = TurnLedger {
            session_id: session_id.unwrap_or("").to_owned(),
            generation,
            resting,
            ..TurnLedger::default()
        };
        if let Some(parent) = health_path.parent() {
            private_directory(parent)?;
        }
        let mut health = private_options().write(true).create_new(true).open(&health_path)?;
        health.write_all(b"1")?;
        health.sync_all()?;
        #[cfg(unix)]
        sync_parent_directory(&health_path)?;
        self.write(&record)?;
        self.prune_health(panel, owner);
        Ok(())
    }

    /// Mark a hook in flight before reading input. Abandoned invocations veto
    /// continuation even if the recorder is terminated before its error handler.
    ///
    /// # Errors
    /// Returns an error for invalid identity or marker persistence failure.
    pub fn begin_hook(&self, panel: &str, owner: &str) -> io::Result<String> {
        self.check_health_marker(panel, owner)?;
        let token = uuid::Uuid::new_v4().to_string();
        let path = self.pending_path(panel, owner, &token)?;
        let created = private_options()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|file| file.sync_all());
        #[cfg(unix)]
        let created = created
            .and_then(|()| File::open(path.parent().ok_or_else(|| invalid("missing marker directory"))?)?.sync_all());
        if let Err(error) = created {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        Ok(token)
    }

    /// Clear only this invocation after its ledger update has completed.
    ///
    /// # Errors
    /// Returns an error for an invalid or inaccessible marker.
    pub fn finish_hook(&self, panel: &str, owner: &str, token: &str) -> io::Result<()> {
        let path = self.pending_path(panel, owner, token)?;
        fs::remove_file(&path)?;
        #[cfg(unix)]
        File::open(path.parent().ok_or_else(|| invalid("missing marker directory"))?)?.sync_all()?;
        Ok(())
    }

    fn pending_path(&self, panel: &str, owner: &str, token: &str) -> io::Result<PathBuf> {
        if !valid_id(token) {
            return Err(invalid("invalid hook token"));
        }
        Ok(self
            .health_path(panel, owner)?
            .with_file_name(format!("{owner}.pending.{token}")))
    }

    /// Claim the one-time restart context delivery for this launch. Gives
    /// `true` at most once per owner token, even when two hooks run at once.
    /// Never modifies the work record or launch health marker.
    ///
    /// # Errors
    /// Returns an error for invalid identity or marker creation failure.
    pub fn claim_restart_context(&self, panel: &str, owner: &str) -> io::Result<bool> {
        let path = self.restart_context_path(panel, owner)?;
        match private_options().write(true).create_new(true).open(&path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn restart_context_path(&self, panel: &str, owner: &str) -> io::Result<PathBuf> {
        Ok(self
            .health_path(panel, owner)?
            .with_file_name(format!("{owner}.restored")))
    }

    /// Persist a lifecycle event from a panel whose launch was registered.
    ///
    /// # Errors
    /// Rejects stale owners/session identities, invalid paths, contention or I/O failure.
    pub fn apply_hook(&self, panel: &str, kind: PanelKind, owner: &str, input: &HookInput, now: i64) -> io::Result<()> {
        if input.event.session_id.is_empty()
            || input.event.session_id.len() > 512
            || !input.cwd.is_absolute()
            || !input.transcript_path.is_absolute()
        {
            return Err(invalid("invalid lifecycle identity"));
        }
        let _lock = self.lock(panel)?;
        self.check_health_marker(panel, owner)?;
        let mut record = self
            .read_raw(panel)?
            .ok_or_else(|| invalid("unregistered panel launch"))?;
        if record.owner_token != owner || record.kind != kind {
            return Err(invalid("lifecycle event belongs to a different panel process"));
        }
        if !record.ledger.accepts_session(&input.event) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, ForeignSession));
        }
        let before_ledger = record.ledger.clone();
        let mut metadata_changed = record.cwd != input.cwd || record.transcript_path != input.transcript_path;
        record.cwd.clone_from(&input.cwd);
        record.transcript_path.clone_from(&input.transcript_path);
        record.ledger.apply(&input.event, now);
        if !before_ledger.session_id.is_empty() && record.ledger.session_id != before_ledger.session_id {
            record.handoff = None;
            record.consumed = false;
            metadata_changed = true;
        }
        let mut comparable = record.ledger.clone();
        comparable.updated_at_millis = before_ledger.updated_at_millis;
        if !metadata_changed && comparable == before_ledger {
            return Ok(());
        }
        self.write(&record)
    }

    /// Reconcile a registered launch's session identity from the live provider
    /// process registry when hooks were skipped or failed.
    ///
    /// Does not modify launch health markers, so an invalidated launch remains
    /// vetoed for automatic continuation while sidebar state and subsequent
    /// hooks follow the live conversation.
    ///
    /// # Errors
    /// Returns an error on invalid identity, contention or persistence failure.
    pub fn reconcile_live_session(
        &self,
        panel: &str,
        kind: PanelKind,
        owner: &str,
        session_id: &str,
        now: i64,
    ) -> io::Result<bool> {
        if session_id.is_empty() || session_id.len() > 512 {
            return Err(invalid("invalid lifecycle identity"));
        }
        let _lock = self.lock(panel)?;
        let Some(mut record) = self.read_raw(panel)? else {
            return Ok(false);
        };
        if record.owner_token != owner || record.kind != kind {
            return Ok(false);
        }
        if record.ledger.session_id == session_id {
            return Ok(false);
        }
        record.ledger.adopt_reconciled_session(session_id, now);
        record.handoff = None;
        record.consumed = false;
        record.transcript_path = PathBuf::new();
        self.write(&record)?;
        Ok(true)
    }

    /// Persist the working-turn identity before the caller sends a cancellation.
    /// A permission event racing this operation prevents an automatic handoff.
    ///
    /// # Errors
    /// Returns an error if the identity is stale, work is no longer running, or persistence fails.
    pub fn save_handoff(&self, owner: &str, mut handoff: SuspendRecord) -> io::Result<()> {
        let _lock = self.lock(&handoff.panel_local_id)?;
        let mut record = self
            .read(&handoff.panel_local_id)?
            .ok_or_else(|| invalid("missing work record"))?;
        if record.owner_token != owner
            || record.kind != handoff.kind
            || !handoff.has_working_snapshot_before_cancel()
            || record.ledger.session_id != handoff.session_id
            || record.ledger.prompt_id.as_deref() != Some(&handoff.prompt_id)
            || record.ledger.generation != handoff.generation
            || record.ledger.state != TurnState::Working
            || record.ledger.ended_at_millis.is_some()
            || record.cwd != Path::new(&handoff.cwd)
        {
            return Err(invalid("working turn changed before suspend"));
        }
        handoff.final_transcript = None;
        record.handoff = Some(handoff);
        record.consumed = false;
        self.write(&record)
    }

    /// Seal the handoff only after the owning agent exited. The owner must not
    /// use a transcript read while that process is still running.
    ///
    /// # Errors
    /// Returns an error for stale/missing handoffs or persistence failure.
    pub fn finish_handoff(&self, panel: &str, owner: &str, snapshot: TranscriptSnapshot) -> io::Result<()> {
        let _lock = self.lock(panel)?;
        let mut record = self.read(panel)?.ok_or_else(|| invalid("missing work record"))?;
        if record.owner_token != owner || record.ledger.ended_at_millis.is_none() {
            return Err(invalid("agent has not acknowledged shutdown"));
        }
        let handoff = record.handoff.as_mut().ok_or_else(|| invalid("missing handoff"))?;
        if handoff.session_id != record.ledger.session_id
            || handoff.prompt_id != record.ledger.prompt_id.as_deref().unwrap_or("")
            || handoff.generation != record.ledger.generation
            || record.consumed
        {
            return Err(invalid("turn changed during shutdown"));
        }
        handoff.final_transcript = Some(snapshot);
        self.write(&record)
    }

    /// Claim once, before launching the resumed turn. A crash after claiming
    /// sacrifices automatic retry rather than submitting the same work twice.
    /// The final health check is the authorization point: later invalidation
    /// cannot revoke a returned claim. Call only after provider exit has been
    /// verified, immediately before dispatch; never queue or cache this result.
    ///
    /// # Errors
    /// Returns an error on contention, invalid records or persistence failure.
    pub fn claim_handoff(&self, expected: &StoredWork) -> io::Result<bool> {
        self.claim_with(expected, || {})
    }

    fn claim_with(&self, expected: &StoredWork, after_write: impl FnOnce()) -> io::Result<bool> {
        let _lock = self.lock(&expected.panel_local_id)?;
        let Some(mut current) = self.read(&expected.panel_local_id)? else {
            return Ok(false);
        };
        if current.handoff.as_ref().is_some_and(|handoff| {
            handoff.kind != current.kind
                || handoff.session_id != current.ledger.session_id
                || Some(handoff.prompt_id.as_str()) != current.ledger.prompt_id.as_deref()
                || handoff.generation != current.ledger.generation
        }) {
            return Ok(false);
        }
        if current.consumed
            || current.handoff.is_none()
            || current.handoff != expected.handoff
            || current.ledger != expected.ledger
            || current.owner_token != expected.owner_token
            || current.kind != expected.kind
            || current.cwd != expected.cwd
            || current.transcript_path != expected.transcript_path
        {
            return Ok(false);
        }
        let snapshot = TranscriptSnapshot::read(&current.transcript_path, current.kind)?;
        if current
            .handoff
            .as_ref()
            .and_then(|record| record.final_transcript.as_ref())
            != Some(&snapshot)
        {
            return Ok(false);
        }
        current.consumed = true;
        self.write(&current)?;
        after_write();
        self.check_health(&current.panel_local_id, &current.owner_token)?;
        Ok(true)
    }

    /// Invalidate the launch independently of the record lock. A dropped hook
    /// must veto resume even if another writer is stalled while holding that lock.
    ///
    /// # Errors
    /// Returns an I/O error; only this launch's pre-created health file is touched.
    pub fn invalidate(&self, panel: &str, owner: &str) -> io::Result<()> {
        if let Ok(file) = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(self.health_path(panel, owner)?)
        {
            file.sync_all()
        } else {
            // If the health marker is inaccessible, remove this owner's
            // record under the normal lock instead. A delayed old hook
            // must never remove a newer launch's record.
            let _lock = self.lock(panel)?;
            if self.read_raw(panel)?.is_some_and(|record| record.owner_token == owner) {
                let path = self.record_path(panel)?;
                fs::remove_file(&path)?;
                #[cfg(unix)]
                sync_parent_directory(&path)?;
            }
            Ok(())
        }
    }

    fn check_health(&self, panel: &str, owner: &str) -> io::Result<()> {
        self.check_health_marker(panel, owner)?;
        let marker = self.health_path(panel, owner)?;
        if fs::metadata(&marker)?.len() != 1 || fs::read(marker)? != b"1" {
            return Err(invalid("launch evidence was invalidated by a failed hook"));
        }
        let prefix = format!("{owner}.pending.");
        for (index, entry) in fs::read_dir(self.health_directory(panel)?)?.enumerate() {
            if index >= 4096 {
                return Err(invalid("too many hook markers"));
            }
            if entry?.file_name().to_string_lossy().starts_with(&prefix) {
                return Err(invalid("a lifecycle hook has not completed"));
            }
        }
        Ok(())
    }

    /// Rejects a launch that registered no marker, or whose marker can no longer be
    /// invalidated. An empty marker vetoes only automatic continuation.
    fn check_health_marker(&self, panel: &str, owner: &str) -> io::Result<()> {
        let path = self.health_path(panel, owner)?;
        // A marker that can no longer be invalidated cannot authorize work.
        let _writable = OpenOptions::new().write(true).open(&path)?;
        Ok(())
    }

    fn prune_health(&self, panel: &str, current: &str) {
        let Ok(entries) = self.health_directory(panel).and_then(fs::read_dir) else {
            return;
        };
        // Registration holds the panel lock and has durably published the new
        // owner. A late old hook now falls back to the owner-checked invalidator.
        for entry in entries.take(4096).flatten() {
            if entry.file_name() != current
                && !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{current}.pending."))
                && entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    fn health_path(&self, panel: &str, owner: &str) -> io::Result<PathBuf> {
        let _ = self.record_path(panel)?;
        if !valid_id(owner) {
            return Err(invalid("invalid launch token"));
        }
        Ok(self.health_directory(panel)?.join(owner))
    }

    fn health_directory(&self, panel: &str) -> io::Result<PathBuf> {
        Ok(self.root.join("health").join(panel_path(panel)?))
    }

    fn record_path(&self, panel: &str) -> io::Result<PathBuf> {
        Ok(self.root.join(panel_path(panel)?).with_extension("json"))
    }

    fn lock(&self, panel: &str) -> io::Result<File> {
        let path = self.record_path(panel)?.with_extension("lock");
        private_directory(path.parent().ok_or_else(|| invalid("missing record directory"))?)?;
        let file = private_options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(io::ErrorKind::WouldBlock, "work ledger busy"));
                }
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
    }

    fn write(&self, record: &StoredWork) -> io::Result<()> {
        let bytes = serde_json::to_vec(record).map_err(|_| invalid("cannot serialize work record"))?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return Err(invalid("work record exceeds size limit"));
        }
        let path = self.record_path(&record.panel_local_id)?;
        let parent = path.parent().ok_or_else(|| invalid("missing record directory"))?;
        private_directory(parent)?;
        replace_file(parent, &path, &bytes)?;
        #[cfg(unix)]
        sync_parent_directory(&path)?;
        Ok(())
    }
}

fn panel_path(panel: &str) -> io::Result<PathBuf> {
    if !valid_id(panel) {
        return Err(invalid("invalid panel identity"));
    }
    let encoded = safe_local_id(panel);
    // The longest valid ID expands beyond filesystem component limits. An even
    // split cannot collide with a complete encoding, whose length is always odd.
    Ok(if encoded.len() > 240 {
        Path::new(&encoded[..240]).join(&encoded[240..])
    } else {
        PathBuf::from(encoded)
    })
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[cfg(unix)]
fn sync_parent_directory(path: &Path) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| invalid("missing parent directory"))?;
    File::open(parent)?.sync_all()
}

fn private_directory(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cursor = path;
    while !cursor.is_dir() {
        missing.push(cursor);
        let Some(parent) = cursor.parent() else {
            break;
        };
        if parent.as_os_str().is_empty() {
            break;
        }
        cursor = parent;
    }

    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    for directory in missing.into_iter().rev() {
        match builder.create(directory) {
            Ok(()) => {
                #[cfg(unix)]
                if let Some(parent) = directory.parent()
                    && !parent.as_os_str().is_empty()
                {
                    File::open(parent)?.sync_all()?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && directory.is_dir() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn private_options() -> OpenOptions {
    let options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = options;
        options.mode(0o600);
        options
    }
}

/// Stage `bytes` in `directory`, then rename them over `path`.
///
/// The staging file is created through `fs` instead of `tempfile`, so the
/// published record carries no temporary attribute.
fn replace_file(directory: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let staging = directory.join(format!("{STAGING_PREFIX}{}", uuid::Uuid::new_v4().simple()));
    let mut file = private_options().write(true).create_new(true).open(&staging)?;
    let staged = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let published = staged.and_then(|()| fs::rename(&staging, path));
    if published.is_err() {
        let _ = fs::remove_file(&staging);
    }
    published
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests;
