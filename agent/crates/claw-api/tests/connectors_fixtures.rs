use claw_api::{
    ApiError, ConfirmConnectorRequest, ConnectorAccess, ConnectorEndedRequestStatus,
    ConnectorsOverview, ConnectorsSetupConflictError, CreateConnectorRequest,
};

const OVERVIEW_FIXTURES: &[(&str, &str)] = &[
    (
        "connectors-not-set-up.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-not-set-up.json"),
    ),
    (
        "connectors-key-rejected.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-key-rejected.json"),
    ),
    (
        "connectors-unreachable.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-unreachable.json"),
    ),
    (
        "connectors-environment-key.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-environment-key.json"),
    ),
    (
        "connectors-ready-empty.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-ready-empty.json"),
    ),
    (
        "connectors-accounts.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-accounts.json"),
    ),
    (
        "connectors-addresses.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-addresses.json"),
    ),
    (
        "connectors-duplicate-address.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-duplicate-address.json"),
    ),
    (
        "connectors-removing.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-removing.json"),
    ),
    (
        "connectors-plan-required.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-plan-required.json"),
    ),
    (
        "connectors-limit-reached.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-limit-reached.json"),
    ),
    (
        "connectors-request-asked.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-request-asked.json"),
    ),
    (
        "connectors-request-paused-closed.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-request-paused-closed.json"),
    ),
    (
        "connectors-request-paused-no-window.json",
        include_str!(
            "../../../contracts/claw-api/fixtures/connectors-request-paused-no-window.json"
        ),
    ),
    (
        "connectors-request-authorizing.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-request-authorizing.json"),
    ),
    (
        "connectors-request-confirm-different.json",
        include_str!(
            "../../../contracts/claw-api/fixtures/connectors-request-confirm-different.json"
        ),
    ),
    (
        "connectors-request-confirm-same.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-request-confirm-same.json"),
    ),
    (
        "connectors-ended-cancelled.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-ended-cancelled.json"),
    ),
    (
        "connectors-ended-timed-out.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-ended-timed-out.json"),
    ),
    (
        "connectors-ended-failed.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-ended-failed.json"),
    ),
];

#[test]
fn connectors_overview_fixtures_round_trip() -> Result<(), serde_json::Error> {
    for (name, raw) in OVERVIEW_FIXTURES {
        let overview: ConnectorsOverview = serde_json::from_str(raw)?;
        let encoded = serde_json::to_string(&overview)?;
        for marker in ["redirect", "link_token", "ca_", "ak_"] {
            assert!(
                !encoded.contains(marker),
                "{name} serialized output must not contain {marker}"
            );
        }
        let round_tripped: ConnectorsOverview = serde_json::from_str(&encoded)?;
        assert_eq!(round_tripped, overview, "fixture {name}");
    }

    let failed: ConnectorsOverview = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-ended-failed.json"
    ))?;
    assert_eq!(
        failed.ended.as_ref().map(|ended| ended.status),
        Some(ConnectorEndedRequestStatus::Failed)
    );
    let failed_json = serde_json::to_value(&failed)?;
    assert!(failed_json["ended"].get("cause").is_none());
    Ok(())
}

#[test]
fn connectors_error_fixtures_round_trip() -> Result<(), serde_json::Error> {
    let not_set_up: ApiError = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-error-not-set-up.json"
    ))?;
    assert_eq!(not_set_up.code, "not_set_up");

    let label_taken: ApiError = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-error-label-taken.json"
    ))?;
    assert_eq!(label_taken.code, "label_taken");

    let conflict: ConnectorsSetupConflictError = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-error-different-project.json"
    ))?;
    assert_eq!(conflict.code, "different_project");
    assert_eq!(conflict.account_count, Some(3));
    Ok(())
}

#[test]
fn connector_request_unions_enforce_required_fields() -> Result<(), serde_json::Error> {
    let continue_body: ConfirmConnectorRequest =
        serde_json::from_str(r#"{"access":"read_and_change","tabId":12}"#)?;
    assert!(matches!(
        continue_body,
        ConfirmConnectorRequest::ContinueConnectorRequest(ref inner)
            if inner.access == ConnectorAccess::ReadAndChange && inner.tab_id == 12
    ));

    let identity_body: ConfirmConnectorRequest =
        serde_json::from_str(r#"{"sameAccount":true,"access":"read"}"#)?;
    assert!(matches!(
        identity_body,
        ConfirmConnectorRequest::ConfirmConnectorIdentityRequest(ref inner)
            if inner.same_account && inner.access == ConnectorAccess::Read
    ));

    assert!(
        serde_json::from_str::<ConfirmConnectorRequest>(r#"{"sameAccount":true}"#).is_err(),
        "confirm_identity answer without access must fail deserialization"
    );

    let start: CreateConnectorRequest = serde_json::from_str(
        r#"{"connector":"gmail","label":"work","access":"read_and_change","tabId":7}"#,
    )?;
    assert!(matches!(
        start,
        CreateConnectorRequest::StartConnectorAccountRequest(_)
    ));

    let reconnect: CreateConnectorRequest =
        serde_json::from_str(r#"{"accountId":"acc_gmail_work","access":"read","tabId":7}"#)?;
    assert!(matches!(
        reconnect,
        CreateConnectorRequest::ReconnectConnectorAccountRequest(_)
    ));
    Ok(())
}
