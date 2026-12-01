use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Where new terminal and CLI agent panels of a workspace run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum WorkspacePlace {
    /// Run panels on this computer (default; omitted when serialized).
    #[default]
    Local,
    /// Run new terminal and CLI agent panels over SSH + `tmux` on the named host.
    Machine(String),
    /// Run new terminal and CLI agent panels over SSH + `tmux` on `machine` in `folder`.
    MachineFolder { machine: String, folder: String },
}

impl WorkspacePlace {
    /// Construct a machine placement with an optional per-workspace remote folder.
    ///
    /// Only ASCII spaces are trimmed so control characters (such as `\n` or `\0`)
    /// in tampered session files remain intact and fail remote folder validation.
    #[must_use]
    pub fn machine_with_folder(machine: impl Into<String>, folder: Option<&str>) -> Self {
        let raw_machine = machine.into();
        let clean_machine = raw_machine.trim_matches(' ');
        if clean_machine.is_empty() {
            return Self::Local;
        }
        let machine = if clean_machine.len() == raw_machine.len() {
            raw_machine
        } else {
            clean_machine.to_owned()
        };
        match folder.map(|dir| dir.trim_matches(' ')).filter(|dir| !dir.is_empty()) {
            Some(dir) => Self::MachineFolder {
                machine,
                folder: dir.to_owned(),
            },
            None => Self::Machine(machine),
        }
    }

    #[must_use]
    pub fn machine(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Machine(name) | Self::MachineFolder { machine: name, .. } => Some(name),
        }
    }

    #[must_use]
    pub fn remote_folder(&self) -> Option<&str> {
        match self {
            Self::Local | Self::Machine(_) => None,
            Self::MachineFolder { folder, .. } => {
                let trimmed = folder.trim_matches(' ');
                (!trimmed.is_empty()).then_some(trimmed)
            }
        }
    }

    #[must_use]
    pub fn remote_folder_basename(&self) -> Option<&str> {
        let folder = self.remote_folder()?;
        let trimmed = folder.trim_end_matches('/');
        Some(if trimmed.is_empty() {
            "/"
        } else {
            trimmed.rsplit('/').next().unwrap_or(trimmed)
        })
    }

    #[must_use]
    pub fn badge_label(&self) -> Option<String> {
        let machine = self.machine()?;
        Some(
            self.remote_folder_basename()
                .map_or_else(|| machine.to_owned(), |base| format!("{machine} \u{00B7} {base}")),
        )
    }

    #[must_use]
    pub fn hover_target(&self) -> Option<String> {
        Some(format!("{}:{}", self.machine()?, self.remote_folder()?))
    }

    #[must_use]
    pub fn with_remote_folder(&self, folder: Option<&str>) -> Self {
        self.machine()
            .map_or(Self::Local, |machine| Self::machine_with_folder(machine, folder))
    }

    /// Place onto `machine`, preserving any configured remote folder when
    /// already placed on the same machine (case-insensitive) and clearing the
    /// folder override when switching machines.
    #[must_use]
    pub fn placed_on(&self, machine: impl Into<String>) -> Self {
        let raw_machine = machine.into();
        let clean_machine = raw_machine.trim_matches(' ');
        if clean_machine.is_empty() {
            return Self::Local;
        }
        let preserved_folder = self
            .machine()
            .filter(|current| current.eq_ignore_ascii_case(clean_machine))
            .and_then(|_| self.remote_folder());
        Self::machine_with_folder(raw_machine, preserved_folder)
    }

    #[must_use]
    pub const fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    #[must_use]
    pub fn is_machine(&self, name: &str) -> bool {
        self.machine() == Some(name)
    }
}

impl From<Option<String>> for WorkspacePlace {
    fn from(machine: Option<String>) -> Self {
        match machine
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
        {
            Some(name) => Self::Machine(name),
            None => Self::Local,
        }
    }
}

impl From<WorkspacePlace> for Option<String> {
    fn from(place: WorkspacePlace) -> Self {
        place.machine().map(str::to_owned)
    }
}

#[derive(Serialize)]
struct MachineFolderWire<'a> {
    machine: &'a str,
    folder: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MachineFolderOwned {
    machine: String,
    #[serde(default)]
    folder: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WorkspacePlaceWire {
    Machine(String),
    MachineFolder(MachineFolderOwned),
}

impl Serialize for WorkspacePlace {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match (self.machine(), self.remote_folder()) {
            (None, _) => serializer.serialize_none(),
            (Some(machine), None) => serializer.serialize_some(machine),
            (Some(machine), Some(folder)) => serializer.serialize_some(&MachineFolderWire { machine, folder }),
        }
    }
}

impl<'de> Deserialize<'de> for WorkspacePlace {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Option::<WorkspacePlaceWire>::deserialize(deserializer)? {
            None => Self::Local,
            Some(WorkspacePlaceWire::Machine(name)) => Self::from(Some(name)),
            Some(WorkspacePlaceWire::MachineFolder(entry)) => {
                Self::machine_with_folder(entry.machine, entry.folder.as_deref())
            }
        })
    }
}
