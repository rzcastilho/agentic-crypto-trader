//! Instance lifecycle state machine (data-model.md §5).

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InstanceState {
    Starting,
    Running,
    /// A halt is active: the audit trail could not be written (003 FR-022), or a loss limit
    /// tripped (005). Entries are blocked; the Instance returns to Running only when every
    /// policy halt is cleared and the audit trail is writable again (005 FR-038).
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

    /// Stopped and Failed have no exits in this version. Halted is not terminal: it can still be
    /// stopped (or found crashed).
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Stopped | Self::Failed)
    }

    pub fn can_transition_to(self, to: InstanceState) -> bool {
        use InstanceState::*;
        matches!(
            (self, to),
            (Starting, Running | Failed | Stopping)
                | (Running, Halted | Stopping | Failed)
                | (Halted, Running | Stopping | Failed)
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

    const ALLOWED: [(InstanceState, InstanceState); 11] = [
        (Starting, Running),
        (Starting, Failed),
        (Starting, Stopping),
        (Running, Stopping),
        (Running, Halted),
        (Halted, Running),
        (Halted, Stopping),
        (Halted, Failed),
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
    fn terminal_states_have_no_exits_and_killed_is_unreachable() {
        for t in [Stopped, Failed] {
            assert!(t.is_terminal());
            assert!(
                InstanceState::ALL
                    .iter()
                    .all(|&to| !t.can_transition_to(to))
            );
        }
        for from in InstanceState::ALL {
            assert!(!from.can_transition_to(Killed));
        }
        assert!(!Starting.is_terminal() && !Running.is_terminal() && !Stopping.is_terminal());
        assert!(!Halted.is_terminal());
    }

    #[test]
    fn halted_is_reached_only_from_running_and_resumes_only_to_running() {
        for from in InstanceState::ALL {
            assert_eq!(
                from.can_transition_to(Halted),
                from == Running,
                "{from} -> Halted"
            );
        }
        assert!(Running.can_transition_to(Halted));
        assert!(Halted.can_transition_to(Stopping));
        assert!(Halted.can_transition_to(Failed));
        assert!(Halted.can_transition_to(Running));
        assert!(!Halted.can_transition_to(Starting));
        assert!(!Halted.can_transition_to(Stopped));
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
