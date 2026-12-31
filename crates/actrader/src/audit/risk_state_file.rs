//! The per-Instance risk state, kept in a sidecar `risk_state.json` beside the trail so that
//! `status` and `risk` can show it without touching the trail and so a restart resumes the day's
//! counters and halts (research P10).
//!
//! The file is owner-only and replaced atomically, like `warnings.json`.

use std::io;
use std::path::{Path, PathBuf};

use rust_decimal::Decimal;
use time::OffsetDateTime;

use crate::paths::write_private_file_atomic;
use crate::policy::risk_state::{FORMAT, FORMAT_V1, InstanceRiskState};

const FILE_NAME: &str = "risk_state.json";

/// Where the sidecar of the Instance whose record store is `records_dir` lives.
pub fn file(records_dir: &Path) -> PathBuf {
    records_dir.join(FILE_NAME)
}

/// Replace the sidecar with `state`, atomically and owner-only.
pub fn write(records_dir: &Path, state: &InstanceRiskState) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(state).map_err(io::Error::other)?;
    bytes.push(b'\n');
    write_private_file_atomic(&file(records_dir), &bytes)
}

/// The state on file, or `None` when there is no file.
///
/// A file in an unknown `format`, or one that cannot be read as risk state, is an error: the
/// Instance does not guess at halts it cannot read.
pub fn read(records_dir: &Path) -> io::Result<Option<InstanceRiskState>> {
    let bytes = match std::fs::read(file(records_dir)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut state: InstanceRiskState = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("risk_state.json: {e}")))?;
    if !(FORMAT_V1..=FORMAT).contains(&state.format) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "risk_state.json: unknown format {} (this version reads {FORMAT_V1} to {FORMAT})",
                state.format
            ),
        ));
    }
    // A format 1 or 2 file reads with the later fields defaulted (`ai_spend_30d_armed` true,
    // `ai_spend_warning` false, then recomputed from the trail); the next write is format 3.
    state.format = FORMAT;
    Ok(Some(state))
}

/// The state on file, or a fresh one for `capital` at `now`. An unreadable file is an error.
pub fn load_or_fresh(
    records_dir: &Path,
    capital: Option<Decimal>,
    now: OffsetDateTime,
) -> io::Result<InstanceRiskState> {
    Ok(read(records_dir)?.unwrap_or_else(|| InstanceRiskState::fresh(capital, now)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::risk_state::OpenPosition;
    use std::os::unix::fs::PermissionsExt as _;
    use time::macros::datetime;

    fn state() -> InstanceRiskState {
        InstanceRiskState::fresh(
            Some(Decimal::from(1000)),
            datetime!(2026-06-01 12:00:00 UTC),
        )
    }

    #[test]
    fn a_missing_file_reads_as_none_and_loads_fresh() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()).unwrap(), None);
        let loaded = load_or_fresh(
            dir.path(),
            Some(Decimal::from(1000)),
            datetime!(2026-06-01 12:00:00 UTC),
        )
        .unwrap();
        assert_eq!(loaded, state());
    }

    #[test]
    fn the_state_round_trips_and_the_file_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = state();
        s.entries_today = 3;
        write(dir.path(), &s).unwrap();
        assert_eq!(read(dir.path()).unwrap(), Some(s));
        let mode = std::fs::metadata(file(dir.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_write_replaces_the_file_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &state()).unwrap();
        let mut s = state();
        s.entries_today = 1;
        write(dir.path(), &s).unwrap();
        assert_eq!(read(dir.path()).unwrap().unwrap().entries_today, 1);
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, [FILE_NAME]);
    }

    #[test]
    fn a_format_1_file_reads_with_the_new_position_fields_defaulted() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = state();
        s.position = Some(OpenPosition {
            quantity: Decimal::from(2),
            cost_basis: Decimal::from(200),
            stop_price: Decimal::from(98),
            ..OpenPosition::default()
        });
        let mut json: serde_json::Value = serde_json::to_value(&s).unwrap();
        json["format"] = 1.into();
        let position = json["position"].as_object_mut().unwrap();
        for key in ["average_entry", "target_price", "opened_at"] {
            assert!(position.remove(key).is_some(), "{key}");
        }
        std::fs::write(file(dir.path()), serde_json::to_vec(&json).unwrap()).unwrap();
        let read = read(dir.path()).unwrap().unwrap();
        assert_eq!(read.format, FORMAT);
        let position = read.position.unwrap();
        assert_eq!(position.quantity, Decimal::from(2));
        assert_eq!(position.average_entry, Decimal::ZERO);
        assert_eq!(position.target_price, None);
        assert_eq!(position.opened_at, None);
    }

    #[test]
    fn format_4_round_trips_the_new_position_fields() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = state();
        s.position = Some(OpenPosition {
            quantity: Decimal::from(2),
            cost_basis: Decimal::new(20020, 2),
            stop_price: Decimal::from(98),
            average_entry: Decimal::from(100),
            target_price: Some(Decimal::from(110)),
            opened_at: Some(datetime!(2026-06-01 12:05:00 UTC)),
        });
        assert_eq!(s.format, 4);
        write(dir.path(), &s).unwrap();
        let text = std::fs::read_to_string(file(dir.path())).unwrap();
        assert!(text.contains("\"format\":4"), "{text}");
        assert_eq!(read(dir.path()).unwrap(), Some(s));
    }

    #[test]
    fn format_4_round_trips_the_spend_fields() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = state();
        s.ai_spend_30d_armed = false;
        s.ai_spend_warning = true;
        write(dir.path(), &s).unwrap();
        let text = std::fs::read_to_string(file(dir.path())).unwrap();
        assert!(text.contains("\"ai_spend_30d_armed\":false"), "{text}");
        assert!(text.contains("\"ai_spend_warning\":true"), "{text}");
        assert_eq!(read(dir.path()).unwrap(), Some(s));
    }

    #[test]
    fn format_1_and_2_files_read_with_the_spend_fields_defaulted() {
        for old in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            let mut json = serde_json::to_value(state()).unwrap();
            json["format"] = old.into();
            let object = json.as_object_mut().unwrap();
            object.remove("ai_spend_30d_armed").unwrap();
            object.remove("ai_spend_warning").unwrap();
            std::fs::write(file(dir.path()), serde_json::to_vec(&json).unwrap()).unwrap();
            let read = read(dir.path()).unwrap().unwrap();
            assert_eq!(read.format, FORMAT, "from format {old}");
            assert!(read.ai_spend_30d_armed, "from format {old}");
            assert!(!read.ai_spend_warning, "from format {old}");
            assert_eq!(read, state(), "from format {old}");
        }
    }

    #[test]
    fn a_migrated_file_keeps_its_halts_and_is_written_as_format_4() {
        use crate::policy::risk_state::{Halt, HaltRule, ResumeCondition};
        let dir = tempfile::tempdir().unwrap();
        let mut s = state();
        s.active_halts.push(Halt {
            rule: HaltRule::InstanceDrawdown,
            measured: "9".into(),
            limit: "8".into(),
            since: datetime!(2026-06-01 12:30:00 UTC),
            resume: ResumeCondition::Operator,
        });
        let mut json = serde_json::to_value(&s).unwrap();
        json["format"] = 2.into();
        let object = json.as_object_mut().unwrap();
        object.remove("ai_spend_30d_armed");
        object.remove("ai_spend_warning");
        std::fs::write(file(dir.path()), serde_json::to_vec(&json).unwrap()).unwrap();
        let migrated = read(dir.path()).unwrap().unwrap();
        assert_eq!(migrated.active_halts, s.active_halts);
        write(dir.path(), &migrated).unwrap();
        let text = std::fs::read_to_string(file(dir.path())).unwrap();
        assert!(text.contains("\"format\":4"), "{text}");
    }

    #[test]
    fn an_unknown_format_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = state();
        s.format = FORMAT + 1;
        write(dir.path(), &s).unwrap();
        let error = read(dir.path()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("unknown format"), "{error}");
    }

    #[test]
    fn a_file_that_is_not_risk_state_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(file(dir.path()), b"{\"nope\":1}").unwrap();
        assert_eq!(
            read(dir.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
