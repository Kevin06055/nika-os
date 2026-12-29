use std::fmt;
use std::fs;
use std::io;
use std::path::PathBuf;

/// Writable state directory for nika-aotd.
///
/// NOTE: `system_files/usr/lib/systemd/system/nika-aotd.service` already uses
/// `ProtectHome=read-only`, `NoNewPrivileges=true`, and `PrivateTmp=true`.
/// When the compiled binary is wired into the image, add
/// `StateDirectory=nika-aotd` to the unit so systemd creates
/// `/var/lib/nika-aotd` with the correct ownership.
pub const STATE_DIR: &str = "/var/lib/nika-aotd";
pub const STATE_FILE: &str = "state.conf";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PersistedState {
    pub state: String,
    pub change_id: Option<String>,
    pub scheduler: Option<String>,
    pub mode: Option<u32>,
}

impl PersistedState {
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str("format=nika-aotd-state-v1\n");
        out.push_str(&format!("state={}\n", self.state));
        if let Some(change_id) = &self.change_id {
            out.push_str(&format!("change_id={change_id}\n"));
        }
        if let Some(scheduler) = &self.scheduler {
            out.push_str(&format!("scheduler={scheduler}\n"));
        }
        if let Some(mode) = self.mode {
            out.push_str(&format!("mode={mode}\n"));
        }
        out
    }

    pub fn parse(input: &str) -> Result<Self, StateError> {
        let mut state = None;
        let mut change_id = None;
        let mut scheduler = None;
        let mut mode = None;
        for raw_line in input.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "state" => state = Some(value.to_string()),
                "change_id" => change_id = Some(value.to_string()),
                "scheduler" => scheduler = Some(value.to_string()),
                "mode" => {
                    let parsed = value
                        .parse::<u32>()
                        .map_err(|_| StateError::Invalid(format!("invalid mode value: {value}")))?;
                    mode = Some(parsed);
                }
                _ => {}
            }
        }
        let state = state.ok_or_else(|| StateError::Invalid("missing state field".to_string()))?;
        Ok(Self {
            state,
            change_id,
            scheduler,
            mode,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateError {
    Io(String),
    Invalid(String),
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "state I/O error: {message}"),
            Self::Invalid(message) => write!(f, "invalid state file: {message}"),
        }
    }
}

impl std::error::Error for StateError {}

#[derive(Debug, Clone)]
pub struct StateStore {
    root: PathBuf,
}

impl StateStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn default_store() -> Self {
        Self::new(STATE_DIR)
    }

    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    pub fn state_path(&self) -> PathBuf {
        self.root.join(STATE_FILE)
    }

    pub fn load(&self) -> Result<Option<PersistedState>, StateError> {
        match fs::read_to_string(self.state_path()) {
            Ok(text) => PersistedState::parse(&text).map(Some),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(StateError::Io(err.to_string())),
        }
    }

    pub fn save(&self, state: &PersistedState) -> Result<(), StateError> {
        fs::create_dir_all(&self.root).map_err(|err| StateError::Io(err.to_string()))?;
        let tmp_path = self.root.join(format!("{STATE_FILE}.tmp"));
        fs::write(&tmp_path, state.to_text()).map_err(|err| StateError::Io(err.to_string()))?;
        fs::rename(&tmp_path, self.state_path()).map_err(|err| StateError::Io(err.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(name: &str) -> StateStore {
        let dir = std::env::temp_dir().join(format!(
            "nika-aotd-state-test-{}-{}",
            name,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        StateStore::new(dir)
    }

    #[test]
    fn round_trips_persisted_state() {
        let store = temp_store("roundtrip");
        assert_eq!(store.load().expect("load"), None);

        let state = PersistedState {
            state: "Validated".to_string(),
            change_id: Some("scx-switch".to_string()),
            scheduler: Some("scx_lavd".to_string()),
            mode: Some(1),
        };
        store.save(&state).expect("save");
        assert_eq!(store.load().expect("load"), Some(state));
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn parses_comments_and_ignores_unknown_keys() {
        let parsed = PersistedState::parse(
            "# comment\nformat=nika-aotd-state-v1\nstate=Pending\nunknown=value\nmode=2\n",
        )
        .expect("parses");
        assert_eq!(parsed.state, "Pending");
        assert_eq!(parsed.mode, Some(2));
        assert_eq!(parsed.change_id, None);
    }

    #[test]
    fn rejects_missing_state_and_bad_mode() {
        assert!(PersistedState::parse("mode=1\n").is_err());
        assert!(PersistedState::parse("state=Pending\nmode=abc\n").is_err());
    }
}
