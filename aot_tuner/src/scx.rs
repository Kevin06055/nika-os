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
