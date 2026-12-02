//! Drives model steps and the connection-test route through the real provider transport.

#[path = "support/fake_provider.rs"]
mod fake_provider;
mod support;

use browseros_server::model::Models;
use browseros_server::store::{Credentials, ProviderKind, Secret};
use browseros_server::turn::ChatErrorCode;
use http::{HeaderMap, Method, StatusCode};
use serde_json::json;
use tokio::net::TcpSocket;
use uuid::Uuid;

use fake_provider::{FakeProvider, Reply, provider, request};
use support::{TestServer, body_json};

#[tokio::test]
async fn probe_reports_only_the_host_when_connection_is_refused() -> anyhow::Result<()> {
    // Keep the port reserved without listening so another process cannot claim it.
    let socket = TcpSocket::new_v4()?;
    socket.bind("127.0.0.1:0".parse()?)?;
    let mut server = TestServer::start().await?;
    server.app.models = Models::new(server.app.store.clone(), None);
    server.router = browseros_server::http::router(server.app.clone());
    let body = json!({
        "provider": "openai-compatible", "model": "fixture",
        "baseUrl": format!("http://127.0.0.1:{}/fixture-secret-path", socket.local_addr()?.port()),
        "apiKey": "fixture-secret-key",
    });

    let response = server
        .send(server.json(Method::POST, "/test-provider", &body))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await,
        json!({"success":false,"message":"Could not connect to the provider at 127.0.0.1."})
    );
    Ok(())
}

#[tokio::test]
async fn probe_uses_the_saved_destination_and_makes_one_attempt() -> anyhow::Result<()> {
    let fake = FakeProvider::new(vec![
        Reply::events(&[
            json!({"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]}),
        ]),
        Reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            HeaderMap::new(),
            json!({"error":{"message":"Fixture unavailable"}}).to_string(),
        ),
    ])
    .await?;
    let mut server = TestServer::start().await?;
    server.app.models = Models::new(server.app.store.clone(), None);
    server.router = browseros_server::http::router(server.app.clone());
    let saved = server.send(server.json(Method::PUT, "/providers/fixture", &json!({
        "type": "openai-compatible", "name": "Fixture", "modelId": "fixture", "contextWindow": 8000,
        "baseUrl": fake.base, "apiKey": "fixture-saved-key",
    }))).await;
    assert!(saved.status().is_success());
    let body = json!({
        "providerId": "fixture", "provider": "openai-compatible", "model": "fixture",
        "baseUrl": "http://127.0.0.1:1", "apiKey": " ",
        "headers": {"x-conversation": "{{conversationId}}"},
    });
    let ok = server
        .send(server.json(Method::POST, "/test-provider", &body))
        .await;
    assert_eq!(ok.status(), StatusCode::OK);
    let ok = body_json(ok).await;
    assert_eq!(ok["success"], true);
    assert!(ok["responseTime"].is_u64());

    let failure = server
        .send(server.json(Method::POST, "/test-provider", &body))
        .await;
    assert_eq!(failure.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(failure).await,
        json!({"success":false,"message":"Fixture unavailable"})
    );
    let calls = fake
        .calls
        .lock()
        .map_err(|_| anyhow::anyhow!("capture lock"))?;
    assert_eq!(calls.len(), 2);
    for call in &*calls {
        assert_eq!(call.uri.path(), "/chat/completions");
        assert_eq!(call.headers["authorization"], "Bearer fixture-saved-key");
        uuid::Uuid::parse_str(call.headers["x-conversation"].to_str()?)?;
        assert_eq!(
            call.body["messages"],
            json!([{"role":"user","content":"Respond with exactly: 'ok'"}])
        );
        assert!(call.body.get("tools").is_none());
    }
    assert_ne!(
        calls[0].headers["x-conversation"],
        calls[1].headers["x-conversation"]
    );
    Ok(())
}

#[tokio::test]
async fn google_saved_urls_reach_chat_completions_in_a_turn_and_connection_test()
-> anyhow::Result<()> {
    let cases = [
        ("/v1beta", "/v1beta/openai/chat/completions"),
        ("/v1beta/", "/v1beta/openai/chat/completions"),
        ("/v1beta/openai", "/v1beta/openai/chat/completions"),
        (
            "/gateway/v2?tenant=fixture",
            "/gateway/v2/chat/completions?tenant=fixture",
        ),
    ];
    let fake = FakeProvider::new(
        (0..2 * cases.len())
            .map(|_| {
                Reply::events(&[
                    json!({"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]}),
                ])
            })
            .collect(),
    )
    .await?;
    let mut server = TestServer::start().await?;
    server.app.models = Models::new(server.app.store.clone(), None);
    server.router = browseros_server::http::router(server.app.clone());

    // Substitute the peer's origin while keeping the form's default path in the first case.
    // The connection test borrows the credential and URL from the same row as the turn.
    for (base_path, _) in cases {
        let saved = server
            .send(server.json(
                Method::PUT,
                "/providers/fixture",
                &json!({
                    "type": "google", "name": "Gemini", "modelId": "gemini-2.5-flash",
                    "contextWindow": 1048576, "baseUrl": format!("{}{base_path}", fake.base),
                    "apiKey": "fixture-key",
                }),
            ))
            .await;
        assert!(saved.status().is_success());
        let config = server
            .app
            .store
            .providers()
            .config(Some("fixture"))
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing saved provider"))?;
        let model = server.app.models.resolve(config, Uuid::new_v4()).await?;
        model.step(&request(&[]), &mut Vec::new()).await?;

        let response = server
            .send(server.json(
                Method::POST,
                "/test-provider",
                &json!({"providerId":"fixture","provider":"google","model":"gemini-2.5-flash"}),
            ))
            .await;
        assert_eq!(response.status(), StatusCode::OK, "{base_path}");
    }

    let calls = fake
        .calls
        .lock()
        .map_err(|_| anyhow::anyhow!("capture lock"))?;
    let expected = cases.map(|(_, path)| [path, path]).concat();
    let actual: Vec<_> = calls
        .iter()
        .filter_map(|call| call.uri.path_and_query().map(|path| path.as_str()))
        .collect();
    assert_eq!(actual, expected);
    Ok(())
}

#[tokio::test]
async fn azure_saved_gateway_reaches_responses_in_a_turn_and_connection_test() -> anyhow::Result<()>
{
    let rejected = || {
        Reply(
            StatusCode::UNAUTHORIZED,
            HeaderMap::new(),
            json!({"error":{"message":"Fixture credentials rejected"}}).to_string(),
        )
    };
    let fake = FakeProvider::new(vec![rejected(), rejected()]).await?;
    let mut server = TestServer::start().await?;
    server.app.models = Models::new(server.app.store.clone(), None);
    server.router = browseros_server::http::router(server.app.clone());
    let saved = server
        .send(server.json(
            Method::PUT,
            "/providers/fixture",
            &json!({
                "type": "azure", "name": "Azure", "modelId": "fixture-deployment",
                "contextWindow": 8000, "baseUrl": format!("{}/gateway?tenant=fixture", fake.base),
                "resourceName": "ignored-resource", "apiKey": "fixture-key",
            }),
        ))
        .await;
    assert!(saved.status().is_success());
    let config = server
        .app
        .store
        .providers()
        .config(Some("fixture"))
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing saved provider"))?;
    let model = server.app.models.resolve(config, Uuid::new_v4()).await?;
    assert!(model.step(&request(&[]), &mut Vec::new()).await.is_err());

    let response = server
        .send(server.json(
            Method::POST,
            "/test-provider",
            &json!({"providerId":"fixture","provider":"azure","model":"fixture-deployment"}),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await["message"],
        "Fixture credentials rejected"
    );

    let calls = fake
        .calls
        .lock()
        .map_err(|_| anyhow::anyhow!("capture lock"))?;
    assert_eq!(calls.len(), 2);
    for call in &*calls {
        assert_eq!(call.uri.path(), "/gateway/responses");
        assert_eq!(call.uri.query(), Some("tenant=fixture"));
        assert_eq!(call.headers["api-key"], "fixture-key");
        assert!(!call.headers.contains_key("authorization"));
        assert_eq!(call.body["model"], "fixture-deployment");
        assert!(call.body["input"].is_array());
    }
    Ok(())
}

#[tokio::test]
async fn google_invalid_key_reply_reaches_the_chat_card_and_connection_test() -> anyhow::Result<()>
{
    let message = "Please pass a valid API key";
    let rejected = || {
        Reply(
            StatusCode::BAD_REQUEST,
            HeaderMap::new(),
            json!([{"error":{"code":400,"message":message,"status":"INVALID_ARGUMENT"}}])
                .to_string(),
        )
    };
    let fake = FakeProvider::new(vec![rejected(), rejected()]).await?;
    let mut server = TestServer::start().await?;
    server.app.models = Models::new(server.app.store.clone(), None);
    server.router = browseros_server::http::router(server.app.clone());
    let base = format!("{}/v1beta", fake.base);
    let config = provider(
        ProviderKind::Google,
        base.clone(),
        Credentials::ApiKey(Secret::new("fixture-key")),
    );
    let model = server.app.models.resolve(config, Uuid::new_v4()).await?;
    let Err(card) = model.step(&request(&[]), &mut Vec::new()).await else {
        anyhow::bail!("the model must reject the credential");
    };
    assert_eq!(card.code, ChatErrorCode::AuthFailed);
    assert_eq!(card.status_code, Some(400));
    assert_eq!(card.message, message);

    let response = server
        .send(server.json(
            Method::POST,
            "/test-provider",
            &json!({"provider":"google","model":"fixture-model","baseUrl":base,"apiKey":"fixture-key"}),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await,
        json!({"success":false,"message":message})
    );
    Ok(())
}
