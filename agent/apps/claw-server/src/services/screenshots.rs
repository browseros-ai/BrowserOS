use crate::{
    db::{AuditLog, audit_log::SessionScreenshotRow},
    error::{AppError, AppResult, IoPath},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::future::BoxFuture;
use std::{path::PathBuf, sync::Arc};
use tokio::{fs, sync::oneshot};

pub type PendingJpeg = BoxFuture<'static, Option<Vec<u8>>>;

/// Either the audit insert or the SDK camera can finish first. If either
/// producer drops its sender there is nothing to attach.
pub struct StepPicture {
    pub row: oneshot::Receiver<i64>,
    pub jpeg: PendingJpeg,
}

#[derive(Clone)]
pub struct ScreenshotService {
    root: PathBuf,
    audit_log: Arc<AuditLog>,
}

impl ScreenshotService {
    #[must_use]
    pub fn new(root: PathBuf, audit_log: Arc<AuditLog>) -> Self {
        Self { root, audit_log }
    }

    pub async fn list(&self, session_id: &str) -> AppResult<Option<Vec<SessionScreenshotRow>>> {
        self.audit_log.list_session_screenshots(session_id).await
    }

    /// Requires an audit row authorizing the `(session, screenshot)` pair before either the
    /// session-qualified or legacy file lookup, so compatibility does not weaken isolation.
    pub async fn read(&self, session_id: &str, screenshot_id: i64) -> AppResult<Vec<u8>> {
        if !self
            .audit_log
            .session_owns_screenshot(session_id, screenshot_id)
            .await?
        {
            return Err(AppError::not_found("screenshot not found"));
        }
        let session_path = self.path_for(session_id, screenshot_id);
        match fs::read(&session_path).await {
            Ok(bytes) => return Ok(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(AppError::Io {
                    path: Some(session_path),
                    source,
                });
            }
        }
        let legacy_path = self.legacy_path_for(screenshot_id);
        match fs::read(&legacy_path).await {
            Ok(bytes) => Ok(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(AppError::not_found("screenshot not found"))
            }
            Err(source) => Err(AppError::Io {
                path: Some(legacy_path),
                source,
            }),
        }
    }

    pub async fn write(&self, session_id: &str, screenshot_id: i64, bytes: &[u8]) -> AppResult<()> {
        let path = self.path_for(session_id, screenshot_id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).await.with_path(parent)?;
        }
        fs::write(&path, bytes).await.with_path(path)
    }

    /// One background task per run. Camera work and file writes stay out of
    /// both the run reply and the audit actor's session flush.
    pub fn attach_steps(self: &Arc<Self>, session: String, pictures: Vec<StepPicture>) {
        if pictures.is_empty() {
            return;
        }
        let service = Arc::clone(self);
        tokio::spawn(async move {
            for picture in pictures {
                let Ok(row) = picture.row.await else {
                    continue;
                };
                let Some(bytes) = picture.jpeg.await else {
                    continue;
                };
                if let Err(error) = service.attach(&session, row, &bytes).await {
                    tracing::warn!(%error, row, "step screenshot attachment failed");
                }
            }
        });
    }

    async fn attach(&self, session: &str, row: i64, bytes: &[u8]) -> AppResult<()> {
        let result = async {
            self.write(session, row, bytes).await?;
            self.audit_log.mark_session_screenshot(session, row).await
        }
        .await;
        // A retention sweep can delete the session while the picture is in flight.
        if !matches!(result, Ok(true)) {
            let _ = fs::remove_file(self.path_for(session, row)).await;
        }
        result.map(|_| ())
    }

    #[must_use]
    pub fn path_for(&self, session_id: &str, screenshot_id: i64) -> PathBuf {
        self.root
            .join(safe_session_key(session_id))
            .join(format!("{screenshot_id}.jpg"))
    }

    #[must_use]
    pub fn legacy_path_for(&self, screenshot_id: i64) -> PathBuf {
        self.root.join(format!("{screenshot_id}.jpg"))
    }
}

fn safe_session_key(session_id: &str) -> String {
    format!("s-{}", URL_SAFE_NO_PAD.encode(session_id.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::safe_session_key;

    #[tokio::test]
    async fn a_picture_without_a_live_dispatch_leaves_no_file() -> anyhow::Result<()> {
        use crate::db::{AuditLog, Database};
        use std::sync::Arc;

        let dir = tempfile::tempdir()?;
        let db = Database::open(dir.path().join("audit.db")).await?;
        let service =
            super::ScreenshotService::new(dir.path().join("shots"), Arc::new(AuditLog::new(db)));
        service.attach("expired", 1, &[1, 2, 3]).await?;
        assert!(!service.path_for("expired", 1).exists());
        Ok(())
    }

    #[test]
    fn session_storage_key_is_one_path_safe_segment() {
        for session_id in [
            "session-live",
            "../../escape",
            "slashes/and\\backslashes",
            "",
        ] {
            let key = safe_session_key(session_id);
            assert!(key.starts_with("s-"));
            assert!(!key.contains('/'));
            assert!(!key.contains('\\'));
            assert_ne!(key, ".");
            assert_ne!(key, "..");
        }
    }
}
