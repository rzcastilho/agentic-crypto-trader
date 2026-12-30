//! The latest policy evaluation on a trail, read from the tail so `actrader risk` stays fast on a
//! long trail.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use super::envelope::EntryKind;
use super::formats;
use super::spend_entry::CycleMode;
use crate::policy::PolicyEvaluation;

/// The first window read from the end of the file; it doubles until an evaluation is found or the
/// whole file has been read.
const FIRST_WINDOW: u64 = 256 * 1024;

/// The last policy evaluation recorded on the trail at `path`, or `None` when the file is absent
/// or holds none. Entries that cannot be decoded are skipped: `verify` is where they are judged.
pub fn latest_evaluation(path: &Path) -> io::Result<Option<PolicyEvaluation>> {
    latest_decision(path, evaluation_of)
}

/// How the latest Decision Record on the trail at `path` ran against the AI spend controls
/// (feature 012): its cycle mode and, for an escalated cycle, why. `None` when the trail holds no
/// record with an `ai_spend` block.
pub fn latest_cycle_mode(path: &Path) -> io::Result<Option<(CycleMode, Option<String>)>> {
    latest_decision(path, cycle_mode_of)
}

fn latest_decision<T>(path: &Path, read: fn(&[u8]) -> Option<T>) -> io::Result<Option<T>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let len = file.metadata()?.len();
    let mut window = FIRST_WINDOW;
    loop {
        let start = len.saturating_sub(window);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::with_capacity(usize::try_from(len - start).unwrap_or(0));
        file.by_ref().take(len - start).read_to_end(&mut bytes)?;
        // A window that starts mid-file begins inside a line; drop that partial line.
        let text = if start > 0 {
            bytes
                .iter()
                .position(|b| *b == b'\n')
                .map_or(&bytes[..0], |newline| &bytes[newline + 1..])
        } else {
            &bytes[..]
        };
        let found = text
            .split(|b| *b == b'\n')
            .rev()
            .filter(|line| !line.is_empty())
            .find_map(read);
        if found.is_some() || start == 0 {
            return Ok(found);
        }
        window = window.saturating_mul(2);
    }
}

fn evaluation_of(line: &[u8]) -> Option<PolicyEvaluation> {
    let envelope = formats::decode_envelope(line).ok()?;
    if envelope.kind != EntryKind::Decision {
        return None;
    }
    formats::decode_decision_v3(&envelope)
        .ok()?
        .policy_evaluations
        .pop()
}

fn cycle_mode_of(line: &[u8]) -> Option<(CycleMode, Option<String>)> {
    let envelope = formats::decode_envelope(line).ok()?;
    if envelope.kind != EntryKind::Decision {
        return None;
    }
    let spend = formats::decode_decision_v4(&envelope).ok()?.ai_spend?;
    Some((spend.cycle_mode, spend.escalation_reason))
}
