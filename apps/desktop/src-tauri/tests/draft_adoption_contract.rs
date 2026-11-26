//! The trusted UI's adoption action must not ask the user to approve a second time.

#[test]
fn adopting_from_the_draft_card_does_not_open_a_second_confirmation() {
    let commands = include_str!("../src/commands.rs");
    let (_, following) = commands.split_once("pub async fn adopt_draft(").unwrap();
    let (adopt, _) = following.split_once("\n#[tauri::command]").unwrap();
    assert!(
        !adopt.contains("native_confirmation") && !adopt.contains("draft_requires_confirmation"),
        "adopt_draft must pass the card's approval directly to the facade"
    );
    // The card's displayed warning is the only approval of state loss; an unwarned or
    // stale card must not approve it implicitly.
    assert!(adopt.contains(".adopt_draft(draft_id, acknowledged_warning)"));
    assert!(!adopt.contains(".adopt_draft(draft_id, true)"));
}
