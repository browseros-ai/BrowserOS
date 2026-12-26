//! Server-side file extraction, filename sanitization, and atomic non-colliding writes for
//! `FILE_READS` actions (design section 7.9).
//!
//! Actions listed in [`super::reviewed::FILE_READS`] answer with a provider-hosted signed
//! download link. This module extracts the link, optional name, and MIME type strictly from
//! the allow-listed JSON paths, cleans the filename so it cannot escape or hide inside the
//! Downloads folder, and writes the downloaded bytes atomically with `create_new(true)` so
//! nothing is ever overwritten. Neither the download link nor the raw provider reply is ever
//! logged or included in errors.

use super::reviewed::FileReadEntry;
use serde_json::Value;
use std::{
    io,
    path::{Component, Path, PathBuf},
};
use tokio::io::AsyncWriteExt;
use ulid::Ulid;
use url::Url;

/// Maximum downloaded file size accepted for a `FILE_READS` action (design section 7.9: 25 MB).
pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;

/// Maximum length in bytes of the cleaned filename before collision suffixes, leaving room
/// below the 255-byte filesystem component limit.
const MAX_FILENAME_BYTES: usize = 180;
const MAX_NUMERIC_SUFFIX_ATTEMPTS: u32 = 1000;
const DEFAULT_MIME_TYPE: &str = "application/octet-stream";

/// File metadata extracted from a `FILE_READS` reply before the raw reply is dropped.
#[derive(Debug, Clone)]
pub(crate) struct ExtractedFile {
    pub link: Url,
    pub requested_name: Option<String>,
    pub mime_type: String,
}

/// Reason a `FILE_READS` reply could not be extracted; never carries the link or raw reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum FileExtractError {
    #[error("file reply did not have the expected shape")]
    WrongShape,
}

/// Metadata for a file saved into the Downloads folder, returned to scripts as
/// `{ file: { name, type, bytes, path } }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SavedFile {
    pub name: String,
    pub bytes: usize,
    pub path: String,
}

/// Reason a downloaded file could not be written to disk; never carries sensitive data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum FileSaveError {
    #[error("no downloads folder is configured")]
    NoDownloadsDir,
    #[error("could not write file to downloads folder")]
    WriteFailed,
}

/// Extracts `(link, requested_name, mime_type)` strictly from `entry`'s documented JSON paths.
///
/// Any missing, empty, non-string, or unparseable link — or any non-string non-null `name` or
/// `type` field — returns [`FileExtractError::WrongShape`] so the caller drops the raw reply
/// and answers `done` with no `data` and a safe note.
pub(crate) fn extract_file_descriptor(
    reply: &Value,
    input: &Value,
    entry: &FileReadEntry,
) -> Result<ExtractedFile, FileExtractError> {
    let link_str = match lookup_path(reply, entry.link_path) {
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(FileExtractError::WrongShape);
            }
            trimmed
        }
        _ => return Err(FileExtractError::WrongShape),
    };
    let link = Url::parse(link_str).map_err(|_| FileExtractError::WrongShape)?;

    let reply_name = match lookup_path(reply, entry.name_path) {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Some(_) => return Err(FileExtractError::WrongShape),
    };
    let requested_name = reply_name.or_else(|| {
        entry
            .input_name_field
            .and_then(|field| input.get(field))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });

    let mime_type = match lookup_path(reply, entry.type_path) {
        None | Some(Value::Null) => DEFAULT_MIME_TYPE.to_owned(),
        Some(Value::String(raw)) => sanitize_mime_type(raw),
        Some(_) => return Err(FileExtractError::WrongShape),
    };

    Ok(ExtractedFile {
        link,
        requested_name,
        mime_type,
    })
}

/// Cleans an untrusted requested filename so it is a single visible normal filename component:
/// - strips directory prefixes across `/` and `\`,
/// - strips all control characters (including NUL, CR, LF, ESC, DEL),
/// - replaces Windows-reserved punctuation with `_`,
/// - collapses all `..` runs so traversal sequences never survive,
/// - trims leading/trailing dots and whitespace so the file cannot be hidden,
/// - guards Windows reserved device names (`CON`, `NUL`, `COM1`, ...),
/// - falls back to `attachment.<ext>` inferred from `mime_type` when empty.
#[must_use]
pub fn sanitize_filename(requested: Option<&str>, mime_type: &str) -> String {
    let raw = requested.unwrap_or_default();

    // Strip control characters first so embedded NUL/newlines cannot split segments strangely.
    let without_controls: String = raw.chars().filter(|c| !c.is_control()).collect();

    // Take the final non-empty path segment across both POSIX and Windows separators.
    let segment = without_controls
        .split(['/', '\\'])
        .rfind(|part| !part.trim().is_empty())
        .unwrap_or_default();

    // Replace cross-platform unsafe punctuation with `_`.
    let mut cleaned: String = segment
        .chars()
        .map(|c| match c {
            ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            other => other,
        })
        .collect();

    // Eliminate every `..` sequence (even in the middle of a filename like `a..b.pdf`).
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", ".");
    }

    // Trim leading/trailing dots and whitespace so leading dots cannot hide files and trailing
    // dots/spaces cannot cause Windows path normalization surprises.
    let trimmed = cleaned
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_owned();

    let mut result = if trimmed.is_empty() {
        format!("attachment.{}", extension_from_mime_type(mime_type))
    } else {
        trimmed
    };

    if is_windows_reserved_name(&result) {
        result = format!("file_{result}");
    }

    result = truncate_filename_preserving_ext(&result, MAX_FILENAME_BYTES);

    // Final invariant defense: must be exactly one normal path component with no leading dot,
    // no `..`, no separators, and no control characters.
    if !is_safe_single_component(&result) {
        return format!("attachment.{}", extension_from_mime_type(mime_type));
    }

    result
}

/// Atomically writes `bytes` into `dir` under `filename` or a non-colliding suffixed variant
/// (`name-2.ext`, `name-3.ext`, ...), never overwriting any existing file or symlink.
pub(crate) async fn save_non_colliding(
    dir: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<SavedFile, FileSaveError> {
    if !dir.is_absolute() {
        return Err(FileSaveError::NoDownloadsDir);
    }

    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|_| FileSaveError::WriteFailed)?;
    let meta = tokio::fs::metadata(dir)
        .await
        .map_err(|_| FileSaveError::WriteFailed)?;
    if !meta.is_dir() {
        return Err(FileSaveError::NoDownloadsDir);
    }

    let safe_name = if is_safe_single_component(filename) {
        filename.to_owned()
    } else {
        sanitize_filename(Some(filename), DEFAULT_MIME_TYPE)
    };
    let (stem, ext) = split_stem_and_ext(&safe_name);

    for attempt in 0..=MAX_NUMERIC_SUFFIX_ATTEMPTS {
        let candidate_name = match (attempt, ext) {
            (0, _) => safe_name.clone(),
            (n, Some(e)) => format!("{stem}-{}.{e}", n + 1),
            (n, None) => format!("{stem}-{}", n + 1),
        };
        if let Some(saved) = try_create_and_write(dir, &candidate_name, bytes).await? {
            return Ok(saved);
        }
    }

    let unique_name = match ext {
        Some(e) => format!("{stem}-{}.{e}", Ulid::new()),
        None => format!("{stem}-{}", Ulid::new()),
    };
    try_create_and_write(dir, &unique_name, bytes)
        .await?
        .ok_or(FileSaveError::WriteFailed)
}

async fn try_create_and_write(
    dir: &Path,
    candidate_name: &str,
    bytes: &[u8],
) -> Result<Option<SavedFile>, FileSaveError> {
    if !is_safe_single_component(candidate_name) {
        return Err(FileSaveError::WriteFailed);
    }
    let path: PathBuf = dir.join(candidate_name);
    let mut open_opts = tokio::fs::OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        // Owner-readable/writable only so downloaded mail attachments stay private to this OS user
        // while still readable by the local browser process during `setInputFiles`.
        open_opts.mode(0o600);
    }
    let mut file = match open_opts.open(&path).await {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Ok(None),
        Err(_) => return Err(FileSaveError::WriteFailed),
    };

    if let Err(_err) = async {
        file.write_all(bytes).await?;
        file.flush().await
    }
    .await
    {
        drop(file);
        let _ = tokio::fs::remove_file(&path).await;
        return Err(FileSaveError::WriteFailed);
    }

    Ok(Some(SavedFile {
        name: candidate_name.to_owned(),
        bytes: bytes.len(),
        path: path.to_string_lossy().into_owned(),
    }))
}

fn lookup_path<'a>(root: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut current = root;
    for segment in path {
        current = current.as_object()?.get(*segment)?;
    }
    Some(current)
}

fn sanitize_mime_type(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(128)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        DEFAULT_MIME_TYPE.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn extension_from_mime_type(mime_type: &str) -> String {
    let base = mime_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let known = match base.as_str() {
        "application/pdf" => Some("pdf"),
        "text/plain" => Some("txt"),
        "text/csv" => Some("csv"),
        "text/html" => Some("html"),
        "application/json" => Some("json"),
        "application/zip" => Some("zip"),
        "application/gzip" => Some("gz"),
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/svg+xml" => Some("svg"),
        "application/msword" => Some("doc"),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => Some("docx"),
        "application/vnd.ms-excel" => Some("xls"),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Some("xlsx"),
        "application/octet-stream" => Some("bin"),
        _ => None,
    };
    if let Some(ext) = known {
        return ext.to_owned();
    }
    if let Some((_kind, subtype)) = base.split_once('/')
        && !subtype.is_empty()
        && subtype.len() <= 16
        && subtype
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && subtype
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return subtype.to_owned();
    }
    "bin".to_owned()
}

fn split_stem_and_ext(filename: &str) -> (&str, Option<&str>) {
    if let Some((stem, ext)) = filename.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
        && ext.len() <= 16
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return (stem, Some(ext));
    }
    (filename, None)
}

fn truncate_filename_preserving_ext(name: &str, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name.to_owned();
    }
    let (stem, ext) = split_stem_and_ext(name);
    let suffix_len = ext.map_or(0, |e| e.len() + 1);
    let stem_budget = max_bytes.saturating_sub(suffix_len).max(1);
    let truncated_stem = truncate_utf8_bytes(stem, stem_budget)
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let final_stem = if truncated_stem.is_empty() {
        "attachment"
    } else {
        truncated_stem
    };
    match ext {
        Some(e) => format!("{final_stem}.{e}"),
        None => final_stem.to_owned(),
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn is_windows_reserved_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn is_safe_single_component(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::connectors::reviewed::FILE_READS;
    use serde_json::json;

    #[test]
    fn sanitize_filename_blocks_traversal_separators_controls_and_leading_dots() {
        assert_eq!(
            sanitize_filename(Some("ticket-42.pdf"), "application/pdf"),
            "ticket-42.pdf"
        );
        assert_eq!(
            sanitize_filename(Some("../../etc/passwd"), "application/octet-stream"),
            "passwd"
        );
        assert_eq!(
            sanitize_filename(Some("..\\..\\Windows\\evil.pdf"), "application/pdf"),
            "evil.pdf"
        );
        assert_eq!(
            sanitize_filename(Some("dir/sub/ticket.pdf"), "application/pdf"),
            "ticket.pdf"
        );
        assert_eq!(
            sanitize_filename(Some(".hidden.pdf"), "application/pdf"),
            "hidden.pdf"
        );
        assert_eq!(
            sanitize_filename(Some("..double-dot.pdf"), "application/pdf"),
            "double-dot.pdf"
        );
        assert_eq!(
            sanitize_filename(Some("a..b...c.pdf"), "application/pdf"),
            "a.b.c.pdf"
        );
        assert_eq!(
            sanitize_filename(Some("bad\0name\r\n\x1b\x7f.pdf"), "application/pdf"),
            "badname.pdf"
        );
        assert_eq!(
            sanitize_filename(Some(".."), "application/pdf"),
            "attachment.pdf"
        );
        assert_eq!(
            sanitize_filename(Some("..."), "text/plain"),
            "attachment.txt"
        );
        assert_eq!(
            sanitize_filename(Some("/"), "application/octet-stream"),
            "attachment.bin"
        );
        assert_eq!(
            sanitize_filename(Some("\0\r\n"), "image/png"),
            "attachment.png"
        );
        assert_eq!(
            sanitize_filename(Some("CON.pdf"), "application/pdf"),
            "file_CON.pdf"
        );

        let long_name = format!("{}.pdf", "a".repeat(300));
        let cleaned_long = sanitize_filename(Some(&long_name), "application/pdf");
        assert!(cleaned_long.len() <= MAX_FILENAME_BYTES);
        assert!(cleaned_long.ends_with(".pdf"));
        assert!(is_safe_single_component(&cleaned_long));
    }

    #[test]
    fn extract_file_descriptor_parses_valid_and_rejects_wrong_shapes() {
        let Some(entry) = FILE_READS
            .iter()
            .find(|e| e.action == "GMAIL_GET_ATTACHMENT")
        else {
            panic!("GMAIL_GET_ATTACHMENT must be listed in FILE_READS");
        };

        let ok = extract_file_descriptor(
            &json!({
                "file": {
                    "name": "ticket.pdf",
                    "mimetype": "application/pdf",
                    "s3url": "https://storage.composio.dev/projects/pr_1/ticket.pdf?sig=abc"
                }
            }),
            &json!({ "file_name": "fallback.pdf" }),
            entry,
        );
        let Ok(extracted) = ok else {
            panic!("expected valid extraction, got {ok:?}");
        };
        assert_eq!(
            extracted.link.as_str(),
            "https://storage.composio.dev/projects/pr_1/ticket.pdf?sig=abc"
        );
        assert_eq!(extracted.requested_name.as_deref(), Some("ticket.pdf"));
        assert_eq!(extracted.mime_type, "application/pdf");

        // Missing reply name falls back to input `file_name`; missing mimetype defaults safely.
        let fallback = extract_file_descriptor(
            &json!({
                "file": {
                    "s3url": "https://storage.composio.dev/projects/pr_1/raw"
                }
            }),
            &json!({ "file_name": "from-input.pdf" }),
            entry,
        );
        let Ok(fallback) = fallback else {
            panic!("expected fallback extraction, got {fallback:?}");
        };
        assert_eq!(fallback.requested_name.as_deref(), Some("from-input.pdf"));
        assert_eq!(fallback.mime_type, DEFAULT_MIME_TYPE);

        // Wrong shapes are all rejected.
        for bad in [
            json!({}),
            json!({ "file": "not-an-object" }),
            json!({ "file": { "url": "https://storage.composio.dev/wrong-key" } }),
            json!({ "file": { "s3url": "" } }),
            json!({ "file": { "s3url": "not a url" } }),
            json!({ "file": { "s3url": 12345 } }),
            json!({ "file": { "s3url": "https://storage.composio.dev/ok", "name": 42 } }),
            json!({ "file": { "s3url": "https://storage.composio.dev/ok", "mimetype": {} } }),
        ] {
            assert_eq!(
                extract_file_descriptor(&bad, &json!({}), entry).err(),
                Some(FileExtractError::WrongShape),
                "expected WrongShape for {bad}"
            );
        }
    }

    #[tokio::test]
    async fn save_non_colliding_never_overwrites_existing_files() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let downloads = dir.path().join("Downloads");

        let first = save_non_colliding(&downloads, "ticket.pdf", b"first-copy").await?;
        let second = save_non_colliding(&downloads, "ticket.pdf", b"second-copy").await?;
        let third = save_non_colliding(&downloads, "ticket.pdf", b"third-copy").await?;

        assert_eq!(first.name, "ticket.pdf");
        assert_eq!(second.name, "ticket-2.pdf");
        assert_eq!(third.name, "ticket-3.pdf");
        assert_ne!(first.path, second.path);
        assert_ne!(second.path, third.path);

        assert_eq!(tokio::fs::read(&first.path).await?, b"first-copy");
        assert_eq!(tokio::fs::read(&second.path).await?, b"second-copy");
        assert_eq!(tokio::fs::read(&third.path).await?, b"third-copy");

        // Relative downloads dir is rejected without creating files.
        assert_eq!(
            save_non_colliding(Path::new("relative/downloads"), "ticket.pdf", b"x").await,
            Err(FileSaveError::NoDownloadsDir)
        );
        Ok(())
    }
}
