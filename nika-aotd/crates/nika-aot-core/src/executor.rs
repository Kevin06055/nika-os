use crate::tiers::{enforce_tier_policy, ChangeSpec, TierError};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutorState {
    Pending,
    PreStateCaptured,
    Applied,
    Validated,
    RolledBack,
    RecoveryRequired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterError {
    pub message: String,
}

impl AdapterError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AdapterError {}

/// All side effects go through this trait so tests and dry-run mode can use an
/// in-memory adapter and never touch the host scheduler.
pub trait SystemAdapter {
    fn capture_state(&mut self, change_id: &str) -> Result<String, AdapterError>;
    fn apply(&mut self, change_id: &str) -> Result<(), AdapterError>;
    fn verify(&mut self, change_id: &str) -> Result<bool, AdapterError>;
    fn rollback(&mut self, snapshot: &str) -> Result<(), AdapterError>;
    /// Returns a higher-is-better performance score for the current state.
    fn measure(&mut self, change_id: &str) -> Result<f64, AdapterError>;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ValidationPolicy {
    pub noise_margin_ratio: f64,
    pub noise_margin_absolute: f64,
}

impl Default for ValidationPolicy {
    fn default() -> Self {
        Self {
            noise_margin_ratio: 0.02,
            noise_margin_absolute: 0.0,
        }
    }
}

impl ValidationPolicy {
    pub fn new(noise_margin_ratio: f64, noise_margin_absolute: f64) -> Self {
        Self {
            noise_margin_ratio,
            noise_margin_absolute,
        }
    }

    pub fn validate(&self) -> Result<(), ExecutorError> {
        let valid = |value: f64| value.is_finite() && value >= 0.0;
        if !valid(self.noise_margin_ratio) || !valid(self.noise_margin_absolute) {
            return Err(ExecutorError::InvalidPolicy);
        }
        Ok(())
    }

    pub fn beats_baseline(&self, candidate: f64, baseline: f64) -> bool {
        if !candidate.is_finite() || !baseline.is_finite() {
            return false;
        }
        let delta = candidate - baseline;
        let threshold = self
            .noise_margin_absolute
            .max(self.noise_margin_ratio * baseline.abs());
        delta > threshold
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutorError {
    Policy(TierError),
    InvalidPolicy,
    Adapter { stage: &'static str, message: String },
}

impl fmt::Display for ExecutorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Policy(err) => write!(f, "{err}"),
            Self::InvalidPolicy => write!(f, "validation noise margins must be finite and non-negative"),
            Self::Adapter { stage, message } => write!(f, "adapter failure at {stage}: {message}"),
        }
    }
}

impl std::error::Error for ExecutorError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollbackReason {
    ApplyFailed,
    VerificationFailed,
    InsufficientGain,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transaction {
    pub change_id: String,
    pub state: ExecutorState,
    pub snapshot: Option<String>,
    pub baseline_metric: Option<f64>,
    pub candidate_metric: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExecutionOutcome {
    pub transaction: Transaction,
    pub accepted: bool,
    pub rollback_reason: Option<RollbackReason>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Executor {
    policy: ValidationPolicy,
}

impl Executor {
    pub fn new(policy: ValidationPolicy) -> Self {
        Self { policy }
    }

    pub fn policy(&self) -> ValidationPolicy {
        self.policy
    }

    pub fn execute(
        &self,
        adapter: &mut dyn SystemAdapter,
        change: &ChangeSpec,
        consent_scope: Option<&str>,
    ) -> Result<ExecutionOutcome, ExecutorError> {
        self.policy.validate()?;
        enforce_tier_policy(change, consent_scope).map_err(ExecutorError::Policy)?;

        let mut transaction = Transaction {
            change_id: change.id.clone(),
            state: ExecutorState::Pending,
            snapshot: None,
            baseline_metric: None,
            candidate_metric: None,
        };

        let baseline = adapter
            .measure(&change.id)
            .map_err(|err| ExecutorError::Adapter {
                stage: "measure_baseline",
                message: err.message,
            })?;
        let snapshot = adapter
            .capture_state(&change.id)
            .map_err(|err| ExecutorError::Adapter {
                stage: "capture_state",
                message: err.message,
            })?;
        transaction.baseline_metric = Some(baseline);
        transaction.snapshot = Some(snapshot);
        transaction.state = ExecutorState::PreStateCaptured;

        if adapter.apply(&change.id).is_err() {
            return Ok(self.rollback(adapter, transaction, RollbackReason::ApplyFailed));
        }
        transaction.state = ExecutorState::Applied;

        match adapter.measure(&change.id) {
            Ok(candidate) => transaction.candidate_metric = Some(candidate),
            Err(_) => {
                return Ok(self.rollback(
                    adapter,
                    transaction,
                    RollbackReason::VerificationFailed,
                ))
            }
        }

        match adapter.verify(&change.id) {
            Ok(true) => {}
            Ok(false) | Err(_) => {
                return Ok(self.rollback(
                    adapter,
                    transaction,
                    RollbackReason::VerificationFailed,
                ))
            }
        }

        let candidate = transaction.candidate_metric.unwrap_or(f64::NEG_INFINITY);
        if !self.policy.beats_baseline(candidate, baseline) {
            return Ok(self.rollback(
                adapter,
                transaction,
                RollbackReason::InsufficientGain,
            ));
        }

        transaction.state = ExecutorState::Validated;
        Ok(ExecutionOutcome {
            transaction,
            accepted: true,
            rollback_reason: None,
        })
    }

    fn rollback(
        &self,
        adapter: &mut dyn SystemAdapter,
        mut transaction: Transaction,
        reason: RollbackReason,
    ) -> ExecutionOutcome {
        let snapshot = transaction.snapshot.clone().unwrap_or_default();
        match adapter.rollback(&snapshot) {
            Ok(()) => transaction.state = ExecutorState::RolledBack,
            Err(_) => transaction.state = ExecutorState::RecoveryRequired,
        }
        let accepted = false;
        ExecutionOutcome {
            transaction,
            accepted,
            rollback_reason: Some(reason),
        }
    }

    /// Explicit recovery entry point for a transaction left Applied or in
    /// RecoveryRequired (for example after a crash or failed rollback).
    pub fn recover(
        &self,
        adapter: &mut dyn SystemAdapter,
        mut transaction: Transaction,
    ) -> Transaction {
        if matches!(
            transaction.state,
            ExecutorState::Applied | ExecutorState::RecoveryRequired
        ) {
            let snapshot = transaction.snapshot.clone().unwrap_or_default();
            match adapter.rollback(&snapshot) {
                Ok(()) => transaction.state = ExecutorState::RolledBack,
                Err(_) => transaction.state = ExecutorState::RecoveryRequired,
            }
        }
        transaction
    }
}

#[derive(Debug, Clone)]
pub struct MockSystemAdapter {
    pub baseline_metric: f64,
    pub candidate_metric: f64,
    pub verify_result: bool,
    pub fail_capture: bool,
    pub fail_apply: bool,
    pub fail_rollback: bool,
    pub snapshot: String,
    applied_change: Option<String>,
    pub calls: Vec<String>,
}

impl MockSystemAdapter {
    pub fn new(baseline_metric: f64, candidate_metric: f64) -> Self {
        Self {
            baseline_metric,
            candidate_metric,
            verify_result: true,
            fail_capture: false,
            fail_apply: false,
            fail_rollback: false,
            snapshot: "mock-snapshot".to_string(),
            applied_change: None,
            calls: Vec::new(),
        }
    }

    pub fn is_applied(&self) -> bool {
        self.applied_change.is_some()
    }
}

impl SystemAdapter for MockSystemAdapter {
    fn capture_state(&mut self, change_id: &str) -> Result<String, AdapterError> {
        self.calls.push(format!("capture:{change_id}"));
        if self.fail_capture {
            return Err(AdapterError::new("mock capture failure"));
        }
        Ok(self.snapshot.clone())
    }

    fn apply(&mut self, change_id: &str) -> Result<(), AdapterError> {
        self.calls.push(format!("apply:{change_id}"));
        if self.fail_apply {
            return Err(AdapterError::new("mock apply failure"));
        }
        self.applied_change = Some(change_id.to_string());
        Ok(())
    }

    fn verify(&mut self, change_id: &str) -> Result<bool, AdapterError> {
        self.calls.push(format!("verify:{change_id}"));
        Ok(self.verify_result && self.applied_change.as_deref() == Some(change_id))
    }

    fn rollback(&mut self, snapshot: &str) -> Result<(), AdapterError> {
        self.calls.push(format!("rollback:{snapshot}"));
        if self.fail_rollback {
            return Err(AdapterError::new("mock rollback failure"));
        }
        self.applied_change = None;
        Ok(())
    }

    fn measure(&mut self, change_id: &str) -> Result<f64, AdapterError> {
        self.calls.push(format!("measure:{change_id}"));
        if self.applied_change.as_deref() == Some(change_id) {
            Ok(self.candidate_metric)
        } else {
            Ok(self.baseline_metric)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiers::ChangeTier;

    fn tier0_change() -> ChangeSpec {
        ChangeSpec::new(
            "sysfs-epb",
            ChangeTier::Tier0,
            "/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference",
            "set EPP to performance",
        )
    }

    #[test]
    fn accepts_candidate_that_beats_noise_margin() {
        let executor = Executor::new(ValidationPolicy::new(0.02, 0.0));
        let mut adapter = MockSystemAdapter::new(100.0, 103.0);
        let outcome = executor
            .execute(&mut adapter, &tier0_change(), None)
            .expect("executes");
        assert!(outcome.accepted);
        assert_eq!(outcome.transaction.state, ExecutorState::Validated);
        assert_eq!(outcome.transaction.baseline_metric, Some(100.0));
        assert_eq!(outcome.transaction.candidate_metric, Some(103.0));
        assert_eq!(outcome.rollback_reason, None);
        assert!(adapter.is_applied());
        assert_eq!(
            adapter.calls,
            vec![
                "measure:sysfs-epb",
                "capture:sysfs-epb",
                "apply:sysfs-epb",
                "measure:sysfs-epb",
                "verify:sysfs-epb"
            ]
        );
    }

    #[test]
    fn rejects_gain_inside_noise_margin_and_rolls_back() {
        let executor = Executor::new(ValidationPolicy::new(0.02, 0.0));
        let mut adapter = MockSystemAdapter::new(100.0, 101.5);
        let outcome = executor
            .execute(&mut adapter, &tier0_change(), None)
            .expect("executes");
        assert!(!outcome.accepted);
        assert_eq!(outcome.transaction.state, ExecutorState::RolledBack);
        assert_eq!(
            outcome.rollback_reason,
            Some(RollbackReason::InsufficientGain)
        );
        assert!(!adapter.is_applied());
        assert!(adapter
            .calls
            .iter()
            .any(|call| call == "rollback:mock-snapshot"));
    }

    #[test]
    fn verification_failure_rolls_back() {
        let executor = Executor::new(ValidationPolicy::default());
        let mut adapter = MockSystemAdapter::new(100.0, 200.0);
        adapter.verify_result = false;
        let outcome = executor
            .execute(&mut adapter, &tier0_change(), None)
            .expect("executes");
        assert!(!outcome.accepted);
        assert_eq!(outcome.transaction.state, ExecutorState::RolledBack);
        assert_eq!(
            outcome.rollback_reason,
            Some(RollbackReason::VerificationFailed)
        );
        assert!(!adapter.is_applied());
    }

    #[test]
    fn apply_failure_and_failed_rollback_requires_recovery() {
        let executor = Executor::new(ValidationPolicy::default());
        let mut adapter = MockSystemAdapter::new(100.0, 200.0);
        adapter.fail_apply = true;
        let outcome = executor
            .execute(&mut adapter, &tier0_change(), None)
            .expect("executes");
        assert_eq!(outcome.transaction.state, ExecutorState::RolledBack);
        assert_eq!(outcome.rollback_reason, Some(RollbackReason::ApplyFailed));

        let mut adapter = MockSystemAdapter::new(100.0, 200.0);
        adapter.fail_apply = true;
        adapter.fail_rollback = true;
        let outcome = executor
            .execute(&mut adapter, &tier0_change(), None)
            .expect("executes");
        assert_eq!(outcome.transaction.state, ExecutorState::RecoveryRequired);
        assert_eq!(outcome.rollback_reason, Some(RollbackReason::ApplyFailed));

        adapter.fail_rollback = false;
        let recovered = executor.recover(&mut adapter, outcome.transaction);
        assert_eq!(recovered.state, ExecutorState::RolledBack);
    }

    #[test]
    fn policy_gate_blocks_tier2_without_consent_and_tier3_always() {
        let executor = Executor::new(ValidationPolicy::default());
        let mut adapter = MockSystemAdapter::new(100.0, 200.0);
        let tier2 = ChangeSpec::new("sched", ChangeTier::Tier2, "org.scx.Loader", "switch");
        assert_eq!(
            executor.execute(&mut adapter, &tier2, None),
            Err(ExecutorError::Policy(TierError::ConsentRequired {
                change_id: "sched".to_string()
            }))
        );
        assert!(adapter.calls.is_empty());

        let outcome = executor
            .execute(&mut adapter, &tier2, Some("sched"))
            .expect("executes with consent");
        assert!(outcome.accepted);

        let mut adapter = MockSystemAdapter::new(100.0, 200.0);
        let tier3 = ChangeSpec::new("karg", ChangeTier::Tier3, "bootc", "karg");
        assert_eq!(
            executor.execute(&mut adapter, &tier3, Some("karg")),
            Err(ExecutorError::Policy(TierError::ImmutableBoundary {
                change_id: "karg".to_string()
            }))
        );
        assert!(adapter.calls.is_empty());
    }

    #[test]
    fn capture_failure_aborts_before_apply() {
        let executor = Executor::new(ValidationPolicy::default());
        let mut adapter = MockSystemAdapter::new(100.0, 200.0);
        adapter.fail_capture = true;
        let err = executor
            .execute(&mut adapter, &tier0_change(), None)
            .expect_err("capture fails");
        assert!(matches!(
            err,
            ExecutorError::Adapter {
                stage: "capture_state",
                ..
            }
        ));
        assert!(!adapter.calls.iter().any(|call| call.starts_with("apply:")));
        assert!(!adapter.is_applied());
    }

    #[test]
    fn validates_policy_margins() {
        let executor = Executor::new(ValidationPolicy::new(-0.1, 0.0));
        let mut adapter = MockSystemAdapter::new(100.0, 200.0);
        assert_eq!(
            executor.execute(&mut adapter, &tier0_change(), None),
            Err(ExecutorError::InvalidPolicy)
        );
        assert!(!ValidationPolicy::new(0.02, 0.0).beats_baseline(f64::NAN, 1.0));
        assert!(ValidationPolicy::new(0.0, 2.0).beats_baseline(103.0, 100.0));
        assert!(!ValidationPolicy::new(0.0, 2.0).beats_baseline(101.0, 100.0));
    }
}
