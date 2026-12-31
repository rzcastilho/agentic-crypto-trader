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
    /// The operator killed the Instance (010): no entries, no agent cycles; resumed only by an
    /// explicit operator action, or stopped.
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

    /// Stopped and Failed end an Instance's run; the only way out is back to `Starting` when the
    /// same Instance is resumed at the next start (feature 014). Halted is not terminal: it can still be
    /// stopped (or found crashed).
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Stopped | Self::Failed)
    }

    pub fn can_transition_to(self, to: InstanceState) -> bool {
        use InstanceState::*;
        matches!(
            (self, to),
            (Starting, Running | Failed | Stopping)
                | (Running, Halted | Killed | Stopping | Failed)
                | (Halted, Running | Killed | Stopping | Failed)
                | (Killed, Running | Halted | Stopping | Failed)
                | (Stopping, Stopped | Failed)
                | (Failed | Stopped, Starting)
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

    const ALLOWED: [(InstanceState, InstanceState); 19] = [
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
        (Running, Killed),
        (Halted, Killed),
        (Killed, Running),
        (Killed, Halted),
        (Killed, Stopping),
        (Killed, Failed),
        (Failed, Starting),
        (Stopped, Starting),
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
    fn terminal_states_only_exit_to_starting_and_killed_is_not_terminal() {
        for t in [Stopped, Failed] {
            assert!(t.is_terminal());
            assert!(
                InstanceState::ALL
                    .iter()
                    .all(|&to| t.can_transition_to(to) == (to == Starting))
            );
        }
        assert!(!Killed.is_terminal());
        assert!(!Starting.is_terminal() && !Running.is_terminal() && !Stopping.is_terminal());
        assert!(!Halted.is_terminal());
    }

    #[test]
    fn killed_is_reached_only_from_running_or_halted_and_never_from_starting_or_terminal() {
        for from in InstanceState::ALL {
            assert_eq!(
                from.can_transition_to(Killed),
                matches!(from, Running | Halted),
                "{from} -> Killed"
            );
        }
        for to in [Running, Halted, Stopping, Failed] {
            assert!(Killed.can_transition_to(to), "Killed -> {to}");
        }
        for to in [Starting, Killed, Stopped] {
            assert!(!Killed.can_transition_to(to), "Killed -> {to}");
        }
    }

    #[test]
    fn halted_is_reached_from_running_or_killed_and_resumes_only_to_running() {
        for from in InstanceState::ALL {
            assert_eq!(
                from.can_transition_to(Halted),
                matches!(from, Running | Killed),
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
