use std::fmt;

pub const SCX_BUS_NAME: &str = "org.scx.Loader";
pub const SCX_OBJECT_PATH: &str = "/org/scx/Loader";
pub const SCX_INTERFACE: &str = "org.scx.Loader";

/// Numeric scheduler mode matching the `org.scx.Loader` D-Bus contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ScxMode {
    /// 0 = Auto / Default
    Auto = 0,
    /// 1 = Gaming
    Gaming = 1,
    /// 2 = PowerSave
    PowerSave = 2,
    /// 3 = LowLatency
    LowLatency = 3,
    /// 4 = Server
    Server = 4,
}

impl ScxMode {
    pub fn as_u32(self) -> u32 {
        self as u32
    }

    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Auto),
            1 => Some(Self::Gaming),
            2 => Some(Self::PowerSave),
            3 => Some(Self::LowLatency),
            4 => Some(Self::Server),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Gaming => "Gaming",
            Self::PowerSave => "PowerSave",
            Self::LowLatency => "LowLatency",
            Self::Server => "Server",
        }
    }
}

impl fmt::Display for ScxMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.label(), self.as_u32())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScxError {
    Unavailable(String),
    CallFailed { method: &'static str, message: String },
}

impl ScxError {
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable(message.into())
    }

    pub fn call_failed(method: &'static str, message: impl Into<String>) -> Self {
        Self::CallFailed {
            method,
            message: message.into(),
        }
    }
}

impl fmt::Display for ScxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(message) => write!(f, "scx loader unavailable: {message}"),
            Self::CallFailed { method, message } => {
                write!(f, "org.scx.Loader method {method} failed: {message}")
            }
        }
    }
}

impl std::error::Error for ScxError {}

/// Typed client interface matching the `org.scx.Loader` system D-Bus contract:
///
/// - Destination: `org.scx.Loader`
/// - Object path: `/org/scx/Loader`
/// - Interface: `org.scx.Loader`
/// - Methods:
///   - `StartScheduler(scheduler: String, mode: u32)`
///   - `StartSchedulerWithArgs(scheduler: String, args: Vec<String>)`
///   - `SwitchScheduler(scheduler: String, mode: u32)`
///   - `SwitchSchedulerWithArgs(scheduler: String, args: Vec<String>)`
///   - `StopScheduler()`
///   - `RestoreDefault()`
/// - Properties (`org.freedesktop.DBus.Properties.Get`):
///   - `CurrentScheduler`
///   - `SupportedSchedulers`
pub trait ScxControl {
    fn start_scheduler(&mut self, scheduler: &str, mode: ScxMode) -> Result<(), ScxError>;
    fn start_scheduler_with_args(
        &mut self,
        scheduler: &str,
        args: &[String],
    ) -> Result<(), ScxError>;
    fn switch_scheduler(&mut self, scheduler: &str, mode: ScxMode) -> Result<(), ScxError>;
    fn switch_scheduler_with_args(
        &mut self,
        scheduler: &str,
        args: &[String],
    ) -> Result<(), ScxError>;
    fn stop_scheduler(&mut self) -> Result<(), ScxError>;
    fn restore_default(&mut self) -> Result<(), ScxError>;
    fn current_scheduler(&mut self) -> Result<Option<String>, ScxError>;
    fn supported_schedulers(&mut self) -> Result<Vec<String>, ScxError>;
}

#[derive(Debug, Clone)]
pub struct MockScxControl {
    pub available: bool,
    pub current: Option<String>,
    pub supported: Vec<String>,
    pub calls: Vec<String>,
}

impl MockScxControl {
    pub fn available() -> Self {
        Self {
            available: true,
            current: None,
            supported: vec![
                "scx_lavd".to_string(),
                "scx_bpfland".to_string(),
                "scx_rusty".to_string(),
            ],
            calls: Vec::new(),
        }
    }

    pub fn unavailable() -> Self {
        Self {
            available: false,
            current: None,
            supported: Vec::new(),
            calls: Vec::new(),
        }
    }

    fn ensure_available(&self) -> Result<(), ScxError> {
        if self.available {
            Ok(())
        } else {
            Err(ScxError::unavailable(
                "org.scx.Loader is not reachable (mock offline)",
            ))
        }
    }
}

impl ScxControl for MockScxControl {
    fn start_scheduler(&mut self, scheduler: &str, mode: ScxMode) -> Result<(), ScxError> {
        self.ensure_available()?;
        self.calls
            .push(format!("StartScheduler({scheduler},{})", mode.as_u32()));
        self.current = Some(scheduler.to_string());
        Ok(())
    }

    fn start_scheduler_with_args(
        &mut self,
        scheduler: &str,
        args: &[String],
    ) -> Result<(), ScxError> {
        self.ensure_available()?;
        self.calls
            .push(format!("StartSchedulerWithArgs({scheduler},{})", args.join(",")));
        self.current = Some(scheduler.to_string());
        Ok(())
    }

    fn switch_scheduler(&mut self, scheduler: &str, mode: ScxMode) -> Result<(), ScxError> {
        self.ensure_available()?;
        self.calls
            .push(format!("SwitchScheduler({scheduler},{})", mode.as_u32()));
        self.current = Some(scheduler.to_string());
        Ok(())
    }

    fn switch_scheduler_with_args(
        &mut self,
        scheduler: &str,
        args: &[String],
    ) -> Result<(), ScxError> {
        self.ensure_available()?;
        self.calls.push(format!(
            "SwitchSchedulerWithArgs({scheduler},{})",
            args.join(",")
        ));
        self.current = Some(scheduler.to_string());
        Ok(())
    }

    fn stop_scheduler(&mut self) -> Result<(), ScxError> {
        self.ensure_available()?;
        self.calls.push("StopScheduler()".to_string());
        self.current = None;
        Ok(())
    }

    fn restore_default(&mut self) -> Result<(), ScxError> {
        self.ensure_available()?;
        self.calls.push("RestoreDefault()".to_string());
        self.current = None;
        Ok(())
    }

    fn current_scheduler(&mut self) -> Result<Option<String>, ScxError> {
        self.ensure_available()?;
        Ok(self.current.clone())
    }

    fn supported_schedulers(&mut self) -> Result<Vec<String>, ScxError> {
        self.ensure_available()?;
        Ok(self.supported.clone())
    }
}

/// Live system D-Bus backend for Linux.
///
/// v1 keeps this as a guarded stub so the workspace builds without pulling in
/// `zbus` or touching the host bus. TODO(v2): replace each method body with a
/// `zbus::blocking::Connection::system()` call to the exact contract documented
/// on `ScxControl` (`org.scx.Loader` / `/org/scx/Loader` / `org.scx.Loader`),
/// and read `CurrentScheduler` / `SupportedSchedulers` through
/// `org.freedesktop.DBus.Properties.Get`. Until then every call reports
/// `ScxError::Unavailable`, which makes the daemon fall back to dry-run mode
/// and leave the default kernel scheduler untouched.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, Default)]
pub struct LiveScxControl;

#[cfg(target_os = "linux")]
impl LiveScxControl {
    pub fn new() -> Self {
        Self
    }

    fn not_compiled<T>(&self, method: &'static str) -> Result<T, ScxError> {
        Err(ScxError::unavailable(format!(
            "live D-Bus backend for {method} is not compiled in v1 (TODO(v2): zbus -> {SCX_BUS_NAME} {SCX_OBJECT_PATH} {SCX_INTERFACE})"
        )))
    }
}

#[cfg(target_os = "linux")]
impl ScxControl for LiveScxControl {
    fn start_scheduler(&mut self, _scheduler: &str, _mode: ScxMode) -> Result<(), ScxError> {
        self.not_compiled("StartScheduler")
    }

    fn start_scheduler_with_args(
        &mut self,
        _scheduler: &str,
        _args: &[String],
    ) -> Result<(), ScxError> {
        self.not_compiled("StartSchedulerWithArgs")
    }

    fn switch_scheduler(&mut self, _scheduler: &str, _mode: ScxMode) -> Result<(), ScxError> {
        self.not_compiled("SwitchScheduler")
    }

    fn switch_scheduler_with_args(
        &mut self,
        _scheduler: &str,
        _args: &[String],
    ) -> Result<(), ScxError> {
        self.not_compiled("SwitchSchedulerWithArgs")
    }

    fn stop_scheduler(&mut self) -> Result<(), ScxError> {
        self.not_compiled("StopScheduler")
    }

    fn restore_default(&mut self) -> Result<(), ScxError> {
        self.not_compiled("RestoreDefault")
    }

    fn current_scheduler(&mut self) -> Result<Option<String>, ScxError> {
        self.not_compiled("Properties.Get(CurrentScheduler)")
    }

    fn supported_schedulers(&mut self) -> Result<Vec<String>, ScxError> {
        self.not_compiled("Properties.Get(SupportedSchedulers)")
    }
}

pub fn default_control() -> Box<dyn ScxControl> {
    #[cfg(target_os = "linux")]
    {
        Box::new(LiveScxControl::new())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Box::new(MockScxControl::unavailable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_numbers_match_dbus_contract() {
        assert_eq!(ScxMode::Auto.as_u32(), 0);
        assert_eq!(ScxMode::Gaming.as_u32(), 1);
        assert_eq!(ScxMode::PowerSave.as_u32(), 2);
        assert_eq!(ScxMode::LowLatency.as_u32(), 3);
        assert_eq!(ScxMode::Server.as_u32(), 4);
        for value in 0..=4 {
            let mode = ScxMode::from_u32(value).expect("valid mode");
            assert_eq!(mode.as_u32(), value);
        }
        assert_eq!(ScxMode::from_u32(99), None);
        assert_eq!(ScxMode::LowLatency.to_string(), "LowLatency (3)");
    }

    #[test]
    fn dbus_contract_constants_match_scx_loader() {
        assert_eq!(SCX_BUS_NAME, "org.scx.Loader");
        assert_eq!(SCX_OBJECT_PATH, "/org/scx/Loader");
        assert_eq!(SCX_INTERFACE, "org.scx.Loader");
    }

    #[test]
    fn mock_records_calls_and_updates_state() {
        let mut control = MockScxControl::available();
        control
            .start_scheduler("scx_lavd", ScxMode::Gaming)
            .expect("available");
        assert_eq!(control.current_scheduler().expect("query"), Some("scx_lavd".to_string()));

        control
            .switch_scheduler("scx_bpfland", ScxMode::Auto)
            .expect("available");
        control
            .switch_scheduler_with_args("scx_bpfland", &["-m".to_string(), "performance".to_string()])
            .expect("available");
        control.stop_scheduler().expect("available");
        assert_eq!(control.current_scheduler().expect("query"), None);

        control.restore_default().expect("available");
        assert_eq!(
            control.calls,
            vec![
                "StartScheduler(scx_lavd,1)",
                "SwitchScheduler(scx_bpfland,0)",
                "SwitchSchedulerWithArgs(scx_bpfland,-m,performance)",
                "StopScheduler()",
                "RestoreDefault()"
            ]
        );
        assert_eq!(
            control.supported_schedulers().expect("available"),
            vec!["scx_lavd", "scx_bpfland", "scx_rusty"]
        );
    }

    #[test]
    fn offline_mock_returns_unavailable_without_recording_calls() {
        let mut control = MockScxControl::unavailable();
        let err = control
            .start_scheduler("scx_lavd", ScxMode::Auto)
            .expect_err("offline");
        assert!(matches!(err, ScxError::Unavailable(_)));
        assert!(control.calls.is_empty());
        assert!(control.current_scheduler().is_err());
        assert!(control.supported_schedulers().is_err());
        assert!(control.start_scheduler_with_args("scx_lavd", &[]).is_err());
        assert!(control.switch_scheduler("scx_lavd", ScxMode::Auto).is_err());
        assert!(control.switch_scheduler_with_args("scx_lavd", &[]).is_err());
        assert!(control.stop_scheduler().is_err());
        assert!(control.restore_default().is_err());
    }
}
