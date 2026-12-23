//! Publish returned bytes as one immutable, task-owned output. Only the
//! attachments enter the store. Console lines and the rest of the script's
//! result stay in the live reply.

use std::{
    collections::{BTreeMap, HashSet},
    io,
    sync::Mutex,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use browseros_mcp::output_store::OutputStore;
use rmcp::model::ContentBlock;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{AgentReply, bytes_brand, image_type, is_blob};

/// The read callback and reply builder share one task authority. Remember
/// fingerprints only for this invocation so returning a previously stored
/// picture as a preview does not consume a fresh quota slot on every read.
pub(crate) struct RunOutputs {
    store: OutputStore,
    images_read: Mutex<HashSet<[u8; 32]>>,
}

struct SavedOutput {
    manifest: Value,
    warning: Option<io::Error>,
}

impl RunOutputs {
    pub(crate) fn new(store: OutputStore) -> Self {
        Self {
            store,
            images_read: Mutex::default(),
        }
    }

    pub(crate) async fn read(&self, input: Value) -> Result<Value, String> {
        let result = browseros_mcp::tools::read_output::read(input, &self.store)
            .await
            .map_err(|error| format!("neo.readOutput failed. Check that the output belongs to this task and has not expired. {error}"))?;
        let mut value = result.structured_content.ok_or("Missing output metadata")?;
        // The SDK revives its bytes brand as a Buffer. Returning it from
        // the script then follows the normal screenshot presentation path.
        if let Some(ContentBlock::Image(image)) = result.content.into_iter().next() {
            let fingerprint = Sha256::digest(image.data.as_bytes()).into();
            self.images_read
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(fingerprint);
            value["image"] = json!({"$neo":"bytes", "base64":image.data});
        }
        Ok(value)
    }

    fn already_read(&self, bytes: &[u8]) -> bool {
        let read = self
            .images_read
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if read.is_empty() {
            return false;
        }
        let fingerprint: [u8; 32] = Sha256::digest(STANDARD.encode(bytes)).into();
        read.contains(&fingerprint)
    }

    pub(crate) async fn present(
        &self,
        mut reply: AgentReply,
        blobs: &BTreeMap<String, Vec<u8>>,
        sensitive: bool,
    ) -> AgentReply {
        let Some((value, suffix)) = super::returned_value(&reply) else {
            return reply;
        };
        let mut value = value.clone();
        let saved = self
            .save(
                &mut value,
                blobs,
                super::can_preview(&reply, blobs),
                sensitive,
            )
            .await;
        let (output, failure) = match saved {
            Ok(Some(saved)) => {
                let suffix = suffix.to_owned();
                super::replace_value(&mut reply, value, &suffix);
                (Some(saved.manifest), saved.warning)
            }
            Ok(None) => return super::present(reply, blobs),
            Err(error) => (None, Some(error)),
        };

        let mut reply = super::present(reply, blobs);
        if let Some(structured) = &mut reply.structured_content {
            if let Some(output) = output {
                reply.content.push(ContentBlock::text(format!(
                    "Read saved bytes in this task with neo.readOutput({{ outputId, part }}). {output}"
                )));
                structured["output"] = output;
            }
            if let Some(error) = failure {
                // A write on the page may already have succeeded. Report partial
                // storage separately and keep every id that did get published.
                let warning = format!("Could not save all returned bytes. {error}");
                reply.content.push(ContentBlock::text(warning.clone()));
                structured["outputError"] = Value::String(warning);
            }
        }
        reply
    }

    /// The SDK moves bytes over its JSON budget to the live blob map. A small
    /// non-image can still arrive inline, including alongside a spilled value.
    async fn save(
        &self,
        value: &mut Value,
        blobs: &BTreeMap<String, Vec<u8>>,
        preview: bool,
        sensitive: bool,
    ) -> io::Result<Option<SavedOutput>> {
        let store = &self.store;
        let mut pending = vec![value];
        let mut replacements = Vec::new();
        let mut written = BTreeMap::new();
        let mut count = 0;
        let mut failure = None;
        while let Some(node) = pending.pop() {
            let inline;
            let (name, bytes) = if is_blob(node) {
                let Some(id) = node["id"].as_str() else {
                    continue;
                };
                let Some(bytes) = blobs.get(id).filter(|bytes| node["size"] == bytes.len()) else {
                    continue;
                };
                // A script can repeat a blob marker thousands of times. Save
                // and fingerprint each distinct blob at most once.
                if let Some(index) = written.get(id) {
                    if let Some(index) = *index {
                        replacements.push((node, index));
                    }
                    continue;
                }
                (id, bytes.as_slice())
            } else if let Some(encoded) = bytes_brand(node) {
                let Ok(decoded) = STANDARD.decode(encoded) else {
                    continue;
                };
                if image_type(&decoded).is_some() {
                    continue;
                }
                inline = decoded;
                ("bytes", inline.as_slice())
            } else {
                match node {
                    Value::Array(items) => pending.extend(items.iter_mut().rev()),
                    Value::Object(fields) => pending.extend(fields.values_mut().rev()),
                    _ => {}
                }
                continue;
            };
            let image = image_type(bytes);
            // Preserve large image previews and their indices. The manifest
            // names the saved original even when the value shows a preview.
            let show_image = preview && image.is_some();
            if is_blob(node) {
                written.insert(name.to_owned(), (!show_image).then_some(count));
            }
            if show_image && self.already_read(bytes) {
                continue;
            }
            if sensitive {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Sensitive runs cannot save output. Keep private data out of the return value.",
                ));
            }
            if let Err(error) = store.write_part(name, extension(bytes, image), bytes).await {
                failure = Some(error);
                break;
            }
            if !show_image {
                replacements.push((node, count));
            }
            count += 1;
        }

        if count == 0 {
            return failure.map_or(Ok(None), Err);
        }
        // The store appends parts in write order. Publish before replacing any
        // bytes so a failed manifest never produces an unusable output id.
        let reference = store
            .finish_parts()
            .await?
            .ok_or_else(|| io::Error::other("No output parts were saved"))?;
        for (node, index) in replacements {
            let part = &reference.parts[index];
            *node = json!({
                "outputId": reference.id, "part": part.name,
                "bytes": part.bytes, "mimeType": part.mime_type,
            });
        }
        let output = json!({
            "outputId": reference.id, "parts": reference.parts, "expiresAt": reference.expires_at,
        });
        Ok(Some(SavedOutput {
            manifest: output,
            warning: failure,
        }))
    }
}

fn extension(bytes: &[u8], image: Option<&str>) -> &'static str {
    match image {
        Some("image/png") => "png",
        Some("image/jpeg") => "jpg",
        Some("image/webp") => "webp",
        _ if bytes.starts_with(b"%PDF-") => "pdf",
        _ if std::str::from_utf8(bytes).is_ok() => "txt",
        _ => "bin",
    }
}

#[cfg(test)]
mod tests;
