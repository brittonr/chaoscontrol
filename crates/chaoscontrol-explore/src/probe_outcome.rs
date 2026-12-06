//! Bounded outcome classification for restore-probe seeks.
//!
//! The classification is descriptive: it names why the seek stopped. It is not a
//! replay verdict and does not imply the guest reached a failure.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Why a seek stopped.
///
/// Raw strings cannot be passed where a [`SeekOutcome`] is required, and
/// matches must be exhaustive:
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_outcome::SeekOutcome;
///
/// fn takes_outcome(_outcome: SeekOutcome) {}
/// takes_outcome("reached");
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_outcome::SeekOutcome;
///
/// fn incomplete(outcome: SeekOutcome) -> &'static str {
///     match outcome {
///         SeekOutcome::NoTarget => "no_target",
///         SeekOutcome::Reached => "reached",
///         SeekOutcome::RoundCap => "round_cap",
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeekOutcome {
    /// No target tick was requested; only the requested rounds ran.
    NoTarget,
    /// The target tick was reached.
    Reached,
    /// The requested round bound was exhausted before the target.
    RoundCap,
    /// The target was not reached because no VM was running.
    AllVmsStopped,
}

impl SeekOutcome {
    /// Parse an exact snake_case seek outcome label.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "no_target" => Some(Self::NoTarget),
            "reached" => Some(Self::Reached),
            "round_cap" => Some(Self::RoundCap),
            "all_vms_stopped" => Some(Self::AllVmsStopped),
            _ => None,
        }
    }

    /// Stable lower-snake-case label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoTarget => "no_target",
            Self::Reached => "reached",
            Self::RoundCap => "round_cap",
            Self::AllVmsStopped => "all_vms_stopped",
        }
    }
}

impl fmt::Display for SeekOutcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for SeekOutcome {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw).ok_or_else(|| format!("invalid seek outcome {raw:?}"))
    }
}

// r[impl chaoscontrol.agent_investigation.restore_seek_outcome]
/// Classify a completed seek.
///
/// `rounds_run` counts executed rounds; `rounds_requested` is the bounded cap.
/// `vms_running` is the final running count. A reached target always wins.
pub fn classify(
    target: Option<u64>,
    reached: bool,
    rounds_run: u64,
    rounds_requested: u64,
    vms_running: u32,
) -> SeekOutcome {
    if reached {
        return SeekOutcome::Reached;
    }
    if target.is_none() {
        return SeekOutcome::NoTarget;
    }
    if vms_running == 0 {
        return SeekOutcome::AllVmsStopped;
    }
    if rounds_run >= rounds_requested {
        return SeekOutcome::RoundCap;
    }
    SeekOutcome::NoTarget
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reached_target_wins() {
        assert_eq!(classify(Some(10), true, 2, 100, 0), SeekOutcome::Reached);
    }

    #[test]
    fn missing_target_is_distinct_from_round_cap() {
        assert_eq!(classify(None, false, 5, 5, 2), SeekOutcome::NoTarget);
        assert_eq!(classify(Some(10), false, 5, 5, 2), SeekOutcome::RoundCap);
    }

    #[test]
    fn stopped_vms_are_distinct() {
        assert_eq!(
            classify(Some(10), false, 1, 5, 0),
            SeekOutcome::AllVmsStopped
        );
    }
}
