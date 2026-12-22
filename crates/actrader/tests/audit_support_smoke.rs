//! Smoke test for the shared audit test support (tests/common/trail.rs).
mod common;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::envelope::{Envelope, GENESIS_PREV};
use common::trail::{TrailBuilder, local_zone, modify_line, read_lines, remove_line};

#[test]
fn builder_writes_a_chained_trail_and_matching_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(dir.path()).entries(4).build();
    let lines = read_lines(&built.trail);
    assert_eq!(lines.len(), 4);
    let envelopes: Vec<_> = lines.iter().map(|l| Envelope::parse(l).unwrap()).collect();
    assert_eq!(envelopes[0].prev, GENESIS_PREV);
    for (i, e) in envelopes.iter().enumerate() {
        assert_eq!(e.seq, i as u64 + 1);
        assert_eq!(e.hash, built.hashes[i]);
        assert!(e.hash_matches());
        if i > 0 {
            assert_eq!(e.prev, envelopes[i - 1].hash);
        }
    }
    let cp = Checkpoint::read(&built.checkpoint).unwrap();
    assert_eq!(cp.count, 4);
    assert_eq!(cp.last_hash.as_deref(), Some(built.hashes[3].as_str()));
}

#[test]
fn builds_are_deterministic() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let first = TrailBuilder::new(a.path()).entries(3).build();
    let second = TrailBuilder::new(b.path()).entries(3).build();
    assert_eq!(first.hashes, second.hashes);
    assert_eq!(read_lines(&first.trail), read_lines(&second.trail));
}

#[test]
fn line_helpers_edit_and_remove() {
    let dir = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(dir.path()).entries(3).build();
    modify_line(&built.trail, 1, |l| l.replace("no_action", "skipped_"));
    assert!(
        !Envelope::parse(&read_lines(&built.trail)[1])
            .unwrap()
            .hash_matches()
    );
    remove_line(&built.trail, 0);
    assert_eq!(read_lines(&built.trail).len(), 2);
}

#[test]
fn zone_helper_pins_named_zones() {
    assert_eq!(local_zone("Asia/Kolkata").iana_name(), Some("Asia/Kolkata"));
}
