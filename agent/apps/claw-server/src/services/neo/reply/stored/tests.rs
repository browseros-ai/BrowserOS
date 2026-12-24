//! Edge cases at the boundary between SDK byte brands and immutable outputs.

use std::time::Duration;

use super::*;

async fn present(
    reply: AgentReply,
    blobs: &BTreeMap<String, Vec<u8>>,
    store: &OutputStore,
) -> AgentReply {
    RunOutputs::new(store.clone())
        .present(reply, blobs, false)
        .await
}

fn reply(value: Value) -> AgentReply {
    let mut reply = AgentReply::structured(json!({"value": value}));
    reply.content = vec![ContentBlock::text(format!("{value}\nconsole:\nkept"))];
    reply
}

fn bytes(data: &[u8]) -> Value {
    json!({"$neo":"bytes","base64":STANDARD.encode(data)})
}

#[tokio::test]
async fn named_parts_are_unique_and_only_real_returned_bytes_are_saved() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let store = OutputStore::new(home.path().join("output"), "owner");
    let blob = json!({"$neo":"blob","id":"b0","size":8});
    let fake = json!({"$neo":"bytes","base64":"YQ==","more":true});
    let value = json!([
        blob,
        bytes(b"one"),
        bytes(b"two"),
        blob,
        fake,
        bytes(b"\xff\xd8\xff")
    ]);
    let blobs = BTreeMap::from([("b0".to_owned(), b"%PDF-1.4".to_vec())]);
    let result = present(reply(value), &blobs, &store).await;
    let structured = result
        .structured_content
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing reply"))?;
    let value = &structured["value"];
    assert_eq!(value[0], value[3], "one part for repeated blob ids");
    assert_eq!(value[0]["mimeType"], "application/pdf");
    assert_ne!(value[1]["part"], value[2]["part"]);
    assert_eq!(value[4], fake);
    assert_eq!(value[5], "[image at content[1] (image/jpeg)]");
    let id = value[0]["outputId"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no id"))?;
    let output = store.describe(id).await?;
    assert_eq!(output.parts.len(), 3);
    assert_eq!(
        result.content[0].as_text().map(|text| &text.text),
        Some(&format!("{value}\nconsole:\nkept"))
    );
    assert!(!serde_json::to_string(&result)?.contains("Blob bytes are not available"));
    Ok(())
}

#[tokio::test]
async fn stored_output_obeys_expiration_and_session_quota() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let store = OutputStore::new(home.path().join("output"), "owner");
    let expired = store.begin_call().with_retention(Duration::ZERO);
    let result = present(reply(bytes(b"expired")), &BTreeMap::new(), &expired).await;
    let structured = result.structured_content.unwrap_or_default();
    let id = &structured["value"]["outputId"];
    assert!(id.is_string());
    let read = RunOutputs::new(store.begin_call())
        .read(json!({"outputId": id}))
        .await;
    assert!(read.is_err_and(|error| error.contains("expired")));

    // Fill the session with a sparse file. Admission rescans the same directory
    // for the next run, just as it does for a reconnected catalog caller.
    let path = store.write_part("full", "bin", b"x").await?;
    store.finish_parts().await?;
    std::fs::File::options()
        .write(true)
        .open(path)?
        .set_len(128 * 1024 * 1024)?;
    let result = present(
        reply(bytes(b"over quota")),
        &BTreeMap::new(),
        &store.begin_call(),
    )
    .await;
    let structured = result.structured_content.unwrap_or_default();
    assert!(structured.get("output").is_none());
    assert!(
        structured["outputError"]
            .as_str()
            .is_some_and(|message| message.contains("quota"))
    );
    assert!(result.content.iter().any(|block| {
        block
            .as_text()
            .is_some_and(|text| text.text.contains("quota"))
    }));
    Ok(())
}

#[tokio::test]
async fn partial_publication_keeps_available_parts_and_reports_the_limit() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let store = OutputStore::new(home.path().join("output"), "owner");
    let result = present(
        reply(Value::Array(vec![bytes(b"x"); 65])),
        &BTreeMap::new(),
        &store,
    )
    .await;
    let structured = result.structured_content.unwrap_or_default();
    let id = structured["value"][0]["outputId"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing published parts"))?;
    let saved = store.describe(id).await?;
    assert!(saved.parts.len() <= 64);
    assert!(
        saved
            .warnings
            .iter()
            .all(|message| !message.contains("read_output"))
    );
    assert!(
        structured["outputError"]
            .as_str()
            .is_some_and(|message| message.contains("64-part limit"))
    );
    assert!(structured["value"][64].get("outputId").is_none());
    Ok(())
}

#[tokio::test]
async fn a_blob_beyond_the_preview_budget_stays_readable_to_the_last_byte() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let store = OutputStore::new(home.path().join("output"), "owner");
    let size = 16 * 1024 * 1024 + 1;
    let mut image = vec![0; size];
    image[..3].copy_from_slice(b"\xff\xd8\xff");
    image[size - 1] = 42;
    let blobs = BTreeMap::from([("b0".to_owned(), image)]);
    let original = reply(json!({"$neo":"blob", "id":"b0", "size":size}));
    let result = present(original, &blobs, &store).await;
    assert!(!serde_json::to_string(&result)?.contains("Blob bytes are not available"));
    let structured = result.structured_content.unwrap_or_default();
    let value = &structured["value"];
    assert_eq!(value["mimeType"], "image/jpeg");
    let reader = RunOutputs::new(store.begin_call());
    let mut args = json!({"outputId":value["outputId"],"part":value["part"]});
    assert!(
        reader
            .read(args.clone())
            .await
            .is_err_and(|message| message.contains("4 MiB"))
    );
    args["encoding"] = json!("base64");
    args["offset"] = json!(size - 1);
    let chunk = reader.read(args).await.map_err(anyhow::Error::msg)?;
    assert_eq!(chunk["data"], "Kg==");
    assert_eq!(chunk["eof"], true);
    Ok(())
}
