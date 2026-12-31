//! US6 (011): saving the settings in force, with the pending ones, as a Configuration Profile
//! (US6-AS1, AS6, AS7, AS9; FR-030 to FR-033). Hermetic: manual clock, fake exchange, loopback.

mod common;

use std::os::unix::fs::PermissionsExt;

use actrader::config::file::profile_entries;
use common::settings::{SettingsRig, json_of};
use serde_json::{Value, json};

fn mode(path: &std::path::Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

async fn preview(rig: &SettingsRig, name: &str) -> (u16, Value) {
    let (status, body, _) = preview_with_id(rig, name).await;
    (status, body)
}

/// The preview, and the form's request id the token it issues is bound to.
async fn preview_with_id(rig: &SettingsRig, name: &str) -> (u16, Value, String) {
    let request_id = rig.request_id();
    let response = rig
        .post(
            "/api/settings/profile/preview",
            &json!({"request_id": request_id, "name": name}),
        )
        .await;
    (response.status, json_of(&response), request_id)
}

async fn save(rig: &SettingsRig, name: &str, token: Option<&str>) -> (u16, Value) {
    save_with_id(rig, name, token, &rig.request_id()).await
}

async fn save_with_id(
    rig: &SettingsRig,
    name: &str,
    token: Option<&str>,
    request_id: &str,
) -> (u16, Value) {
    let response = rig
        .post(
            "/api/settings/profile",
            &json!({"request_id": request_id, "name": name, "confirm_token": token}),
        )
        .await;
    (response.status, json_of(&response))
}

#[tokio::test(flavor = "multi_thread")]
async fn saving_cautious_writes_a_private_file_of_exactly_the_fifteen_settings() {
    let rig = SettingsRig::start().await;
    let before = rig.settings_json().await["settings"].clone();
    let (status, body) = save(&rig, "cautious", None).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["outcome"], "saved");
    let dir = rig.fixture.paths.profiles_dir();
    let path = dir.join("cautious.toml");
    assert_eq!(body["path"], path.display().to_string());
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&dir), 0o700);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.starts_with("# Saved from the dashboard of Instance "),
        "{text}"
    );
    let entries = profile_entries(&text).unwrap();
    assert_eq!(entries.len(), 15, "{entries:?}");
    assert_eq!(entries["risk_per_trade"], "1%");
    assert_eq!(entries["strategy_profile"], "trend_following");
    assert_eq!(entries["ai.tier.strategist"], "advanced");
    // The running Instance is unchanged.
    assert_eq!(rig.settings_json().await["settings"], before);
    // It is on the trail, with the values saved.
    let actions = rig.operator_actions();
    let saved = actions
        .iter()
        .find(|a| a["action_type"] == "config_profile_saved")
        .expect("saved entry");
    assert_eq!(saved["settings"]["profile"], "cautious");
    assert_eq!(saved["settings"]["profile_values"]["risk_per_trade"], "1%");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_change_is_part_of_what_is_saved() {
    let rig = SettingsRig::start().await;
    let change = rig.change("risk_per_trade", "0.5").await;
    assert_eq!(change.status, 200, "{}", change.body);
    let (status, _) = save(&rig, "next", None).await;
    assert_eq!(status, 200);
    let text = std::fs::read_to_string(rig.fixture.paths.profile_file("next")).unwrap();
    assert_eq!(profile_entries(&text).unwrap()["risk_per_trade"], "0.5%");
    // Still in force: the old value.
    assert_eq!(rig.row("risk_per_trade").await["value"], "1");
}

#[tokio::test(flavor = "multi_thread")]
async fn overwriting_needs_a_confirmation_that_restates_old_new_and_dropped_keys() {
    let rig = SettingsRig::start().await;
    let dir = rig.fixture.paths.profiles_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cautious.toml");
    let old = "allocation = \"500\"\n[limits]\nrisk_per_trade = \"0.2%\"\n";
    std::fs::write(&path, old).unwrap();

    let (status, shown, form) = preview_with_id(&rig, "cautious").await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["exists"], true);
    assert_eq!(shown["old_values"]["risk_per_trade"], "0.2%");
    assert_eq!(shown["dropped_keys"], json!(["allocation"]));
    let text = shown["text"].as_str().unwrap();
    assert!(
        text.contains("0.2%") && text.contains("allocation"),
        "{text}"
    );

    // Without the token nothing is written or recorded.
    let (status, refused) = save(&rig, "cautious", None).await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
    assert!(rig.operator_actions().is_empty());

    // Cancelled: the preview alone leaves the file unchanged.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), old);

    let token = shown["token"].as_str().unwrap().to_owned();
    let (status, done) = save_with_id(&rig, "cautious", Some(&token), &form).await;
    assert_eq!(status, 200, "{done}");
    assert_eq!(done["outcome"], "overwritten");
    let entries = profile_entries(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(entries.len(), 15);
    let actions = rig.operator_actions();
    let entry = actions
        .iter()
        .find(|a| a["action_type"] == "config_profile_overwritten")
        .expect("overwritten entry");
    assert_eq!(entry["settings"]["profile_values"]["allocation"], "500");
    // The token is spent.
    let (status, _) = save_with_id(&rig, "cautious", Some(&token), &form).await;
    assert_eq!(status, 409);
}

#[tokio::test(flavor = "multi_thread")]
async fn names_outside_the_accepted_form_are_refused_with_the_form() {
    let rig = SettingsRig::start().await;
    for name in [
        "bad/name".to_owned(),
        "x".repeat(41),
        String::new(),
        "a.b".to_owned(),
    ] {
        let (status, body) = save(&rig, &name, None).await;
        assert_eq!(status, 422, "{name:?}: {body}");
        assert!(
            body["accepted"]
                .as_str()
                .unwrap()
                .contains("1 to 40 letters, digits"),
            "{body}"
        );
        let (status, _) = preview(&rig, &name).await;
        assert_eq!(status, 422);
    }
    assert!(!rig.fixture.paths.profiles_dir().exists());
    assert!(rig.operator_actions().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_differing_only_in_case_is_the_existing_profile() {
    let rig = SettingsRig::start().await;
    let (status, _) = save(&rig, "cautious", None).await;
    assert_eq!(status, 200);
    let (status, shown) = preview(&rig, "Cautious").await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["exists"], true);
    assert_eq!(shown["name"], "cautious");
    assert!(shown["text"].as_str().unwrap().contains("cautious"));
    let (status, _) = save(&rig, "Cautious", None).await;
    assert_eq!(status, 409);
    let names: Vec<String> = std::fs::read_dir(rig.fixture.paths.profiles_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["cautious.toml"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trail_that_cannot_be_written_leaves_no_profile() {
    let rig = SettingsRig::start_failing(3).await;
    let (status, body) = save(&rig, "cautious", None).await;
    assert_eq!(status, 503, "{body}");
    assert!(!rig.fixture.paths.profile_file("cautious").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_offers_a_save_as_profile_form() {
    let rig = SettingsRig::start().await;
    let page = rig.get("/settings").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("class=\"profile-form\""),
        "{}",
        page.body
    );
}
