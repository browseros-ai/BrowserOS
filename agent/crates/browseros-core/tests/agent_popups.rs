//! Only the agent's handle on a capable browser requests background popups.
use browseros_core::{
    NativeCapabilities, NativeFeature, ProtocolSession, SessionId, WithheldFeatures,
    testing::TestConnection,
};
use serde_json::json;

#[tokio::test]
async fn independent_commands_on_the_same_target_keep_their_original_params()
-> Result<(), Box<dyn std::error::Error>> {
    let native = NativeCapabilities::from_browseros_version(Some("0.54.0.1"));
    for method in [
        "Input.dispatchMouseEvent",
        "Input.dispatchKeyEvent",
        "Input.insertText",
        "Runtime.evaluate",
        "Runtime.callFunctionOn",
    ] {
        let transport = TestConnection::new([]);
        let frame = ProtocolSession::for_session(transport.clone(), SessionId::from("frame"));
        let agent = frame.clone().with_agent_popup_policy(native);
        transport.always(method, json!({}))?;
        let original = json!({"userGesture":false, "arguments":[{"value":"keep"}]});
        agent.send_value(method, original.clone()).await?;
        frame.send_value(method, original.clone()).await?;
        let calls = transport.calls()?;
        let [marked, independent] = calls.as_slice() else {
            panic!("each caller must issue exactly one command");
        };
        assert_eq!(marked.session.as_ref(), frame.session_id());
        assert_eq!(marked.session, independent.session);
        let mut expected = original.clone();
        expected["browserosBackgroundPopup"] = json!(true);
        assert_eq!(marked.params, expected, "{method}");
        assert_eq!(independent.params, original, "{method}");
    }
    Ok(())
}

#[test]
fn older_unknown_and_withheld_browsers_keep_standard_commands_available() {
    let capable = NativeCapabilities::from_browseros_version(Some("0.54.0.1"));
    let withheld = WithheldFeatures::none().with(NativeFeature::BackgroundPopups);
    for native in [
        NativeCapabilities::default(),
        NativeCapabilities::from_browseros_version(Some("0.54.0.0")),
        capable.withholding(withheld),
    ] {
        let mut params = json!({"type":"mouseReleased"});
        native.apply_agent_popup_policy("Input.dispatchMouseEvent", &mut params);
        assert_eq!(params, json!({"type":"mouseReleased"}));
        assert!(
            native
                .check_raw("Input.dispatchMouseEvent", &params)
                .is_ok()
        );
        assert!(
            native
                .check_raw(
                    "Input.dispatchMouseEvent",
                    &json!({"browserosBackgroundPopup":true})
                )
                .is_err()
        );
    }
}

#[test]
fn raw_policy_overrides_false_only_for_covered_commands() {
    let native = NativeCapabilities::from_browseros_version(Some("0.55"));
    let mut params = json!({"userGesture":true, "browserosBackgroundPopup":false});
    native.apply_agent_popup_policy("Runtime.evaluate", &mut params);
    assert_eq!(
        params,
        json!({"userGesture":true, "browserosBackgroundPopup":true})
    );
    let mut unrelated = json!({});
    native.apply_agent_popup_policy("Page.navigate", &mut unrelated);
    assert_eq!(unrelated, json!({}));
}
