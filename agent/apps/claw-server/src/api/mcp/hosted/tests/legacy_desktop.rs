use super::*;

// legacy-desktop-surface: The desktop catalog tip sends agents to name_session.
#[test]
fn the_desktop_tip_names_the_session_tool() {
    let desktop = rename_tip(ServerMode::Desktop, "codex/agile-alpaca");
    assert_eq!(
        desktop,
        "Tip: this session is \"codex/agile-alpaca\" — rename it with name_session name=\"<2-3 word task label>\""
    );
}
