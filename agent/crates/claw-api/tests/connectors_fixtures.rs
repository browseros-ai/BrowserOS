use claw_api::{
    ApiError, ConfirmConnectorRequest, ConnectorAccess, ConnectorConnectPolicy,
    ConnectorEndedRequestStatus, ConnectorsCatalog, ConnectorsHostedState, ConnectorsOverview,
    ConnectorsSetupState, CreateConnectorRequest,
};

const CATALOG_FIXTURES: &[(&str, &str)] = &[
    (
        "connectors-catalog-ready.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-catalog-ready.json"),
    ),
    (
        "connectors-catalog-plan-required.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-catalog-plan-required.json"),
    ),
    (
        "connectors-catalog-unreachable.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-catalog-unreachable.json"),
    ),
    (
        "connectors-catalog-not-set-up.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-catalog-not-set-up.json"),
    ),
];

const OVERVIEW_FIXTURES: &[(&str, &str)] = &[
    (
        "connectors-not-set-up.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-not-set-up.json"),
    ),
    (
        "connectors-unreachable.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-unreachable.json"),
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
    (
        "connectors-hosted-on.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-hosted-on.json"),
    ),
    (
        "connectors-hosted-needs-plan.json",
        include_str!("../../../contracts/claw-api/fixtures/connectors-hosted-needs-plan.json"),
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

    let hosted_on: ConnectorsOverview = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-hosted-on.json"
    ))?;
    assert_eq!(hosted_on.setup, ConnectorsSetupState::Ready);
    assert_eq!(hosted_on.hosted, ConnectorsHostedState::On);

    let unreachable: ConnectorsOverview = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-unreachable.json"
    ))?;
    assert_eq!(unreachable.setup, ConnectorsSetupState::Unreachable);
    assert_eq!(unreachable.hosted, ConnectorsHostedState::On);

    let hosted_needs_plan: ConnectorsOverview = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-hosted-needs-plan.json"
    ))?;
    assert_eq!(hosted_needs_plan.setup, ConnectorsSetupState::NotSetUp);
    assert_eq!(hosted_needs_plan.hosted, ConnectorsHostedState::NeedsPlan);

    let hosted_off: ConnectorsOverview = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-not-set-up.json"
    ))?;
    assert_eq!(hosted_off.setup, ConnectorsSetupState::NotSetUp);
    assert_eq!(hosted_off.hosted, ConnectorsHostedState::Off);
    Ok(())
}

#[test]
fn connectors_catalog_fixtures_round_trip() -> Result<(), serde_json::Error> {
    for (name, raw) in CATALOG_FIXTURES {
        let catalog: ConnectorsCatalog = serde_json::from_str(raw)?;
        let encoded = serde_json::to_string(&catalog)?;
        for marker in ["redirect", "link_token", "ca_", "ak_"] {
            assert!(
                !encoded.contains(marker),
                "{name} serialized output must not contain {marker}"
            );
        }
        let round_tripped: ConnectorsCatalog = serde_json::from_str(&encoded)?;
        assert_eq!(round_tripped, catalog, "fixture {name}");
    }

    let ready: ConnectorsCatalog = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-catalog-ready.json"
    ))?;
    assert_eq!(ready.setup, ConnectorsSetupState::Ready);
    assert_eq!(ready.connect, ConnectorConnectPolicy::Allowed);
    assert_eq!(ready.apps.len(), 150);
    assert!(ready.apps.iter().any(|app| app.logo_url.is_none()));
    assert!(ready.apps.iter().any(|app| app.category.is_none()));
    assert!(
        ready
            .apps
            .iter()
            .any(|app| app.summary.chars().count() >= 400)
    );

    let plan_required: ConnectorsCatalog = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-catalog-plan-required.json"
    ))?;
    assert_eq!(plan_required.connect, ConnectorConnectPolicy::PlanRequired);

    let unreachable: ConnectorsCatalog = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-catalog-unreachable.json"
    ))?;
    assert_eq!(unreachable.setup, ConnectorsSetupState::Unreachable);
    assert!(!unreachable.apps.is_empty());

    let not_set_up: ConnectorsCatalog = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-catalog-not-set-up.json"
    ))?;
    assert_eq!(not_set_up.setup, ConnectorsSetupState::NotSetUp);
    assert!(not_set_up.apps.is_empty());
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
