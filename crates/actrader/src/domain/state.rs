//! Instance lifecycle state machine (data-model.md §5).

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InstanceState {
    Starting,
    Running,
    /// Unreachable in this version (FR-016).
    Halted,
    /// Unreachable in this version (FR-016).
    Killed,
    Stopping,
    Stopped,
    Failed,
}

impl InstanceState {
    pub const ALL: [InstanceState; 7] = [
        Self::Starting,
        Self::Running,
        Self::Halted,
        Self::Killed,
        Self::Stopping,
        Self::Stopped,
        Self::Failed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "Starting",
            Self::Running => "Running",
            Self::Halted => "Halted",
            Self::Killed => "Killed",
            Self::Stopping => "Stopping",
            Self::Stopped => "Stopped",
            Self::Failed => "Failed",
        }
    }

    /// Stopped and Failed have no exits in this version.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Stopped | Self::Failed)
    }

    pub fn can_transition_to(self, to: InstanceState) -> bool {
        use InstanceState::*;
        matches!(
            (self, to),
            (Starting, Running | Failed | Stopping)
                | (Running, Stopping | Failed)
                | (Stopping, Stopped | Failed)
        )
    }
}

impl fmt::Display for InstanceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use InstanceState::*;

    const ALLOWED: [(InstanceState, InstanceState); 7] = [
        (Starting, Running),
        (Starting, Failed),
        (Starting, Stopping),
        (Running, Stopping),
        (Stopping, Stopped),
        (Running, Failed),
        (Stopping, Failed),
    ];

    #[test]
    fn there_are_exactly_seven_states() {
        assert_eq!(InstanceState::ALL.len(), 7);
    }

    #[test]
    fn every_allowed_transition_is_accepted() {
        for (from, to) in ALLOWED {
            assert!(
                from.can_transition_to(to),
                "{from} -> {to} should be allowed"
            );
        }
    }

    #[test]
    fn every_other_pair_is_refused() {
        for from in InstanceState::ALL {
            for to in InstanceState::ALL {
                if !ALLOWED.contains(&(from, to)) {
                    assert!(
                        !from.can_transition_to(to),
                        "{from} -> {to} should be refused"
                    );
                }
            }
        }
    }

    #[test]
    fn terminal_states_have_no_exits_and_halted_killed_are_unreachable() {
        for t in [Stopped, Failed] {
            assert!(t.is_terminal());
            assert!(
                InstanceState::ALL
                    .iter()
                    .all(|&to| !t.can_transition_to(to))
            );
        }
        for from in InstanceState::ALL {
            assert!(!from.can_transition_to(Halted));
            assert!(!from.can_transition_to(Killed));
        }
        assert!(!Starting.is_terminal() && !Running.is_terminal() && !Stopping.is_terminal());
    }

    #[test]
    fn display_and_serde_use_capitalised_names() {
        for (s, st) in [
            ("Starting", Starting),
            ("Running", Running),
            ("Halted", Halted),
            ("Killed", Killed),
            ("Stopping", Stopping),
            ("Stopped", Stopped),
            ("Failed", Failed),
        ] {
            assert_eq!(st.to_string(), s);
            assert_eq!(serde_json::to_string(&st).unwrap(), format!("\"{s}\""));
            assert_eq!(
                serde_json::from_str::<InstanceState>(&format!("\"{s}\"")).unwrap(),
                st
            );
        }
    }
}
