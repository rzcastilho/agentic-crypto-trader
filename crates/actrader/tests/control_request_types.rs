//! `ControlRequest` / `ControlAnswer` types (feature 010, data-model.md §3-§4): serde round trip,
//! unknown fields rejected, every `ControlAction` payload rule accepted and violated. Hermetic.

use actrader::control::request::{
    CONTROL_REQUEST_FORMAT, ControlAction, ControlAnswer, ControlRequest, ControlStatus,
    HaltStatus, KillChoice, KillStatus, Origin, Outcome, PeakFlag, RefusalReason,
};
use actrader::domain::state::InstanceState;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::macros::datetime;
use uuid::Uuid;

const AT: time::OffsetDateTime = datetime!(2026-12-28 10:15:03 UTC);

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

fn request_id() -> Uuid {
    Uuid::now_v7()
}

fn request(origin: Origin, action: ControlAction) -> ControlRequest {
    ControlRequest {
        format: CONTROL_REQUEST_FORMAT,
        request_id: request_id(),
        origin,
        requested_at: AT,
        action,
        confirmation_text: "Stops the Instance trading.".to_owned(),
        confirmed: true,
    }
}

fn dashboard() -> Origin {
    Origin::dashboard("3f9a1c2b4d5e6f70")
}

fn every_action() -> Vec<ControlAction> {
    vec![
        ControlAction::Kill {
            choice: KillChoice::KeepPositions,
        },
        ControlAction::Kill {
            choice: KillChoice::Flatten,
        },
        ControlAction::ResumeKilled { acknowledged: true },
        ControlAction::ResumeDrawdown {
            peak: PeakFlag::ResetPeak,
            acknowledged: true,
        },
        ControlAction::ResumeDrawdown {
            peak: PeakFlag::KeepPeak,
            acknowledged: true,
        },
        ControlAction::ClosePosition,
        ControlAction::CancelEntry {
            order_id: Uuid::now_v7(),
        },
        ControlAction::TightenStop {
            new_stop: dec("98.50"),
        },
        ControlAction::RequestCycle,
    ]
}

#[test]
fn every_action_round_trips_through_json() {
    for action in every_action() {
        let sent = request(dashboard(), action);
        let text = serde_json::to_string(&sent).unwrap();
        assert_eq!(ControlRequest::from_json(&text).unwrap(), sent, "{text}");
    }
}

#[test]
fn the_wire_form_matches_the_data_model() {
    let sent = request(
        Origin::CommandLine,
        ControlAction::ResumeDrawdown {
            peak: PeakFlag::KeepPeak,
            acknowledged: true,
        },
    );
    let body: Value = serde_json::to_value(&sent).unwrap();
    assert_eq!(body["format"], 1);
    assert_eq!(body["origin"], json!({ "kind": "command_line" }));
    assert_eq!(
        body["action"],
        json!({ "kind": "resume_drawdown", "peak": "keep_peak", "acknowledged": true })
    );
    assert_eq!(body["requested_at"], "2026-12-28T10:15:03Z");
    assert_eq!(body["confirmed"], true);

    let tighten = request(
        dashboard(),
        ControlAction::TightenStop {
            new_stop: dec("98.50"),
        },
    );
    let body: Value = serde_json::to_value(&tighten).unwrap();
    assert_eq!(body["action"]["new_stop"], "98.50", "decimals are strings");
    assert_eq!(body["origin"]["session"], "3f9a1c2b4d5e6f70");
}

#[test]
fn an_unknown_field_anywhere_is_rejected() {
    let sent = request(
        dashboard(),
        ControlAction::Kill {
            choice: KillChoice::Flatten,
        },
    );
    let base: Value = serde_json::to_value(&sent).unwrap();
    for (path, key) in [
        (vec![], "extra"),
        (vec!["action"], "extra"),
        (vec!["origin"], "extra"),
    ] {
        let mut body = base.clone();
        let mut at = &mut body;
        for part in &path {
            at = &mut at[*part];
        }
        at[key] = json!(1);
        assert!(
            ControlRequest::from_json(&body.to_string()).is_err(),
            "{path:?}"
        );
    }
    let mut answer = serde_json::to_value(answer(Outcome::Done)).unwrap();
    answer["extra"] = json!(true);
    assert!(serde_json::from_value::<ControlAnswer>(answer).is_err());
}

#[test]
fn an_unknown_action_kind_or_choice_is_rejected() {
    let sent = request(
        dashboard(),
        ControlAction::Kill {
            choice: KillChoice::Flatten,
        },
    );
    let mut body: Value = serde_json::to_value(&sent).unwrap();
    body["action"]["kind"] = json!("kill_everything");
    assert!(ControlRequest::from_json(&body.to_string()).is_err());
    let mut body: Value = serde_json::to_value(&sent).unwrap();
    body["action"]["choice"] = json!("sell_half");
    assert!(ControlRequest::from_json(&body.to_string()).is_err());
}

#[test]
fn an_unconfirmed_request_is_rejected() {
    let mut sent = request(dashboard(), ControlAction::ClosePosition);
    sent.confirmed = false;
    let error = sent.validate().unwrap_err();
    assert_eq!(error.field, "confirmed");
}

#[test]
fn the_format_must_be_one() {
    let mut sent = request(dashboard(), ControlAction::ClosePosition);
    sent.format = 2;
    assert_eq!(sent.validate().unwrap_err().field, "format");
}

#[test]
fn the_request_id_must_be_a_uuid_v7() {
    let mut sent = request(dashboard(), ControlAction::ClosePosition);
    sent.request_id = Uuid::new_v4();
    assert_eq!(sent.validate().unwrap_err().field, "request_id");
    sent.request_id = Uuid::nil();
    assert_eq!(sent.validate().unwrap_err().field, "request_id");
}

#[test]
fn a_resume_must_be_acknowledged() {
    for action in [
        ControlAction::ResumeKilled {
            acknowledged: false,
        },
        ControlAction::ResumeDrawdown {
            peak: PeakFlag::ResetPeak,
            acknowledged: false,
        },
    ] {
        let error = request(dashboard(), action).validate().unwrap_err();
        assert_eq!(error.field, "acknowledged");
    }
}

#[test]
fn a_tightened_stop_must_be_a_positive_price() {
    for bad in ["0", "-1"] {
        let sent = request(
            dashboard(),
            ControlAction::TightenStop { new_stop: dec(bad) },
        );
        assert_eq!(sent.validate().unwrap_err().field, "new_stop", "{bad}");
    }
}

#[test]
fn the_command_line_may_kill_and_resume_only() {
    for action in every_action() {
        let allowed = matches!(
            action,
            ControlAction::Kill { .. }
                | ControlAction::ResumeKilled { .. }
                | ControlAction::ResumeDrawdown { .. }
        );
        let result = request(Origin::CommandLine, action.clone()).validate();
        assert_eq!(result.is_ok(), allowed, "{action:?}");
        assert!(
            request(dashboard(), action.clone()).validate().is_ok(),
            "the dashboard may issue {action:?}"
        );
    }
}

#[test]
fn a_missing_payload_field_is_rejected() {
    let text = json!({
        "format": 1,
        "request_id": request_id(),
        "origin": { "kind": "dashboard", "session": "3f9a1c2b4d5e6f70" },
        "requested_at": "2026-12-28T10:15:03Z",
        "action": { "kind": "cancel_entry" },
        "confirmation_text": "x",
        "confirmed": true
    })
    .to_string();
    assert!(ControlRequest::from_json(&text).is_err());
}

fn status() -> ControlStatus {
    ControlStatus {
        state: InstanceState::Killed,
        kill: Some(KillStatus {
            choice: KillChoice::Flatten,
            origin: Origin::CommandLine,
            at: AT,
            flatten: "unconfirmed: the sale was not filled".to_owned(),
            residual: Some(dec("0.0004")),
        }),
        position_qty: Some(dec("0.5")),
        open_orders: vec![Uuid::now_v7()],
        halts: vec![HaltStatus {
            rule: "instance-drawdown".to_owned(),
            measured: Some("9.2".to_owned()),
            limit: Some("8".to_owned()),
        }],
    }
}

fn answer(outcome: Outcome) -> ControlAnswer {
    ControlAnswer {
        request_id: request_id(),
        outcome,
        reason: (outcome == Outcome::Refused).then(|| RefusalReason {
            rule: "drawdown-beyond-limit".to_owned(),
            measured: Some("9.2".to_owned()),
            limit: Some("8".to_owned()),
            what: "drawdown 9.2 % is beyond the 8 % limit".to_owned(),
            did: "nothing was changed".to_owned(),
            next: "reset the peak instead".to_owned(),
        }),
        status: status(),
        answered_at: AT,
    }
}

#[test]
fn an_answer_round_trips_for_every_outcome() {
    for outcome in [Outcome::Done, Outcome::NoChange, Outcome::Refused] {
        let sent = answer(outcome);
        sent.validate().unwrap();
        let text = serde_json::to_string(&sent).unwrap();
        assert_eq!(serde_json::from_str::<ControlAnswer>(&text).unwrap(), sent);
    }
    let body: Value = serde_json::to_value(answer(Outcome::NoChange)).unwrap();
    assert_eq!(body["outcome"], "no_change");
    assert_eq!(body["status"]["state"], "Killed");
    assert_eq!(body["status"]["position_qty"], "0.5");
}

#[test]
fn only_a_refusal_carries_a_reason() {
    let mut refused = answer(Outcome::Refused);
    refused.reason = None;
    assert_eq!(refused.validate().unwrap_err().field, "reason");
    let mut done = answer(Outcome::Done);
    done.reason = answer(Outcome::Refused).reason;
    assert_eq!(done.validate().unwrap_err().field, "reason");
}
