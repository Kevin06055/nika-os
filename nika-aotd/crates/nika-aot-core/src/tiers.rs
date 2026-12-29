use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChangeTier {
    Tier0,
    Tier1,
    Tier2,
    Tier3,
}

impl ChangeTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tier0 => "Tier0",
            Self::Tier1 => "Tier1",
            Self::Tier2 => "Tier2",
            Self::Tier3 => "Tier3",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Tier0 => "runtime-reversible sysfs or sched_ext change",
            Self::Tier1 => "persistent configuration under /etc or /var/lib/nika-aotd",
            Self::Tier2 => "scoped-consent service or scheduler tweak",
            Self::Tier3 => "immutable bootc boundary (declarative image variant or kargs only)",
        }
    }

    pub fn runtime_reversible(self) -> bool {
        matches!(self, Self::Tier0)
    }

    pub fn requires_scoped_consent(self) -> bool {
        matches!(self, Self::Tier2)
    }

    pub fn runtime_allowed(self) -> bool {
        !matches!(self, Self::Tier3)
    }
}

impl fmt::Display for ChangeTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Tier3 boundary actions are always declarative recommendations. Nika never
/// performs runtime kernel builds or mutates the immutable host deployment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tier3Recommendation {
    ImageVariant { variant: String, reason: String },
    KernelArgs { kargs: Vec<String>, reason: String },
}

impl Tier3Recommendation {
    pub fn image_variant(variant: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::ImageVariant {
            variant: variant.into(),
            reason: reason.into(),
        }
    }

    pub fn kernel_args(args: impl IntoIterator<Item = impl Into<String>>, reason: impl Into<String>) -> Self {
        Self::KernelArgs {
            kargs: args.into_iter().map(Into::into).collect(),
            reason: reason.into(),
        }
    }

    /// Explicit guard: Tier3 is declarative-only and never triggers a runtime
    /// kernel build.
    pub fn is_runtime_kernel_build(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSpec {
    pub id: String,
    pub tier: ChangeTier,
    pub target: String,
    pub description: String,
}

impl ChangeSpec {
    pub fn new(
        id: impl Into<String>,
        tier: ChangeTier,
        target: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            tier,
            target: target.into(),
            description: description.into(),
        }
    }

    pub fn validate_runtime(&self) -> Result<(), TierError> {
        if !self.tier.runtime_allowed() {
            return Err(TierError::ImmutableBoundary {
                change_id: self.id.clone(),
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TierError {
    ImmutableBoundary { change_id: String },
    ConsentRequired { change_id: String },
}

impl fmt::Display for TierError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ImmutableBoundary { change_id } => write!(
                f,
                "change {change_id} crosses the immutable bootc boundary; emit a declarative image variant or kargs recommendation instead"
            ),
            Self::ConsentRequired { change_id } => {
                write!(f, "scoped consent is required for change {change_id}")
            }
        }
    }
}

impl std::error::Error for TierError {}

/// Gate a change against tier policy. Tier2 requires a scoped consent token
/// matching `change.id`; Tier3 is always rejected at runtime.
pub fn enforce_tier_policy(change: &ChangeSpec, consent_scope: Option<&str>) -> Result<(), TierError> {
    if !change.tier.runtime_allowed() {
        return Err(TierError::ImmutableBoundary {
            change_id: change.id.clone(),
        });
    }
    if change.tier.requires_scoped_consent() {
        match consent_scope {
            Some(scope) if scope == change.id => {}
            _ => {
                return Err(TierError::ConsentRequired {
                    change_id: change.id.clone(),
                })
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers_expose_expected_capabilities() {
        assert!(ChangeTier::Tier0.runtime_reversible());
        assert!(ChangeTier::Tier0.runtime_allowed());
        assert!(!ChangeTier::Tier0.requires_scoped_consent());

        assert!(ChangeTier::Tier1.runtime_allowed());
        assert!(!ChangeTier::Tier1.runtime_reversible());
        assert!(!ChangeTier::Tier1.requires_scoped_consent());

        assert!(ChangeTier::Tier2.runtime_allowed());
        assert!(ChangeTier::Tier2.requires_scoped_consent());

        assert!(!ChangeTier::Tier3.runtime_allowed());
        assert!(ChangeTier::Tier0 < ChangeTier::Tier3);
        assert_eq!(ChangeTier::Tier2.to_string(), "Tier2");
        for tier in [
            ChangeTier::Tier0,
            ChangeTier::Tier1,
            ChangeTier::Tier2,
            ChangeTier::Tier3,
        ] {
            assert!(!tier.description().is_empty());
        }
    }

    #[test]
    fn tier2_requires_matching_scoped_consent() {
        let change = ChangeSpec::new("sched-switch", ChangeTier::Tier2, "org.scx.Loader", "switch");
        assert_eq!(
            enforce_tier_policy(&change, None),
            Err(TierError::ConsentRequired {
                change_id: "sched-switch".to_string()
            })
        );
        assert_eq!(
            enforce_tier_policy(&change, Some("other-change")),
            Err(TierError::ConsentRequired {
                change_id: "sched-switch".to_string()
            })
        );
        assert_eq!(enforce_tier_policy(&change, Some("sched-switch")), Ok(()));
    }

    #[test]
    fn tier3_is_never_runtime_applicable() {
        let change = ChangeSpec::new("karg-change", ChangeTier::Tier3, "bootc", "add karg");
        assert_eq!(
            change.validate_runtime(),
            Err(TierError::ImmutableBoundary {
                change_id: "karg-change".to_string()
            })
        );
        assert_eq!(
            enforce_tier_policy(&change, Some("karg-change")),
            Err(TierError::ImmutableBoundary {
                change_id: "karg-change".to_string()
            })
        );
    }

    #[test]
    fn tier3_recommendations_are_declarative_only() {
        let variant = Tier3Recommendation::image_variant("bazzite-nvidia-open:stable", "driver");
        let kargs = Tier3Recommendation::kernel_args(
            ["nvidia-drm.modeset=1", "preempt=full"],
            "scheduling",
        );
        assert!(!variant.is_runtime_kernel_build());
        assert!(!kargs.is_runtime_kernel_build());
        match kargs {
            Tier3Recommendation::KernelArgs { kargs, .. } => {
                assert_eq!(kargs.len(), 2);
            }
            Tier3Recommendation::ImageVariant { .. } => panic!("expected kernel args"),
        }
    }
}
