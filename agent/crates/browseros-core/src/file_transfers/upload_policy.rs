//! Which local files an upload may hand to a page. An upload path comes from an agent, and an
//! agent can be steered by the page it is reading (prompt injection), so a path is untrusted:
//! without a check, "upload ~/.ssh/id_ed25519 here" turns the upload tool into a way to send
//! any readable file to any website.
//!
//! Every path is resolved to the real file it names (following symlinks and `..`) and the
//! resolved path is what the browser receives, so a check on one name cannot be bypassed by
//! a link that points somewhere else. A resolved path inside a protected location (keys,
//! cloud credentials, browser profiles, BrowserClaw's own state) is refused. Everything
//! else stays allowed, because agents legitimately upload files from project folders that
//! no fixed allowlist can predict.
use crate::CoreError;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// Directory names that hold secrets wherever they appear in a path, such as a copied
/// `.ssh` folder inside a project.
const SECRET_DIR_NAMES: &[&str] = &[".ssh", ".gnupg"];

/// Paths under the user's home directory that hold credentials or browser profile data.
/// Each entry is a sequence of components joined onto the home directory.
const HOME_PROTECTED: &[&[&str]] = &[
    &[".ssh"],
    &[".gnupg"],
    &[".aws"],
    &[".azure"],
    &[".kube"],
    &[".docker"],
    &[".netrc"],
    &["_netrc"],
    &[".git-credentials"],
    &[".npmrc"],
    &[".pypirc"],
    &[".password-store"],
    &[".local", "share", "keyrings"],
    &[".cargo", "credentials"],
    &[".cargo", "credentials.toml"],
    &[".terraform.d"],
    &[".gem", "credentials"],
    &[".m2", "settings.xml"],
    &[".m2", "settings-security.xml"],
    &[".config", "op"],
    &[".config", "gcloud"],
    &[".config", "gh"],
    &[".config", "google-chrome"],
    &[".config", "chromium"],
    &[".config", "browseros"],
    &[".config", "BrowserOS"],
    &[".config", "BrowserClaw"],
    &[".config", "microsoft-edge"],
    &[".config", "BraveSoftware"],
    &[".mozilla"],
    // BrowserClaw's own state: session replays, audit history, credential store.
    &[".browserclaw"],
    &[".browserclaw-dev"],
    // macOS keychains and browser profiles.
    &["Library", "Keychains"],
    &["Library", "Cookies"],
    &["Library", "Application Support", "Google", "Chrome"],
    &["Library", "Application Support", "Chromium"],
    &["Library", "Application Support", "BrowserOS"],
    &["Library", "Application Support", "BrowserClaw"],
    &["Library", "Application Support", "Microsoft Edge"],
    &["Library", "Application Support", "BraveSoftware"],
    &["Library", "Application Support", "Firefox"],
];

/// Paths under `%LOCALAPPDATA%` and `%APPDATA%` on Windows that hold browser profiles and
/// credentials.
const WINDOWS_APPDATA_PROTECTED: &[&[&str]] = &[
    &["Google", "Chrome"],
    &["Chromium"],
    &["BrowserOS"],
    &["BrowserClaw"],
    &["Microsoft", "Edge"],
    &["Microsoft", "Credentials"],
    &["Microsoft", "Protect"],
    &["BraveSoftware"],
    &["Mozilla"],
];

/// Resolves every upload path to the real file it names and refuses any that is missing,
/// not a regular file, unreadable, or inside a protected location. Returns the resolved
/// paths in order; callers pass these, not the originals, to `DOM.setFileInputFiles`, so
/// the file that was checked is the file the browser reads.
pub(super) async fn resolve_upload_files(files: &[String]) -> Result<Vec<String>, CoreError> {
    let protected = protected_roots();
    let mut resolved = Vec::with_capacity(files.len());
    for file in files {
        resolved.push(resolve_one(file, &protected).await?);
    }
    Ok(resolved)
}

async fn resolve_one(file: &str, protected: &[PathBuf]) -> Result<String, CoreError> {
    let requested = Path::new(file);
    // A relative path resolves against the server's working directory, which the agent
    // cannot see. Requiring an absolute path keeps what was asked for and what is read alike.
    if !requested.is_absolute() {
        return Err(CoreError::Message(format!(
            "Upload path must be absolute: {file}"
        )));
    }
    let real = tokio::fs::canonicalize(requested)
        .await
        .map_err(|error| CoreError::Message(format!("Cannot upload {file}: {error}")))?;
    let metadata = tokio::fs::metadata(&real)
        .await
        .map_err(|error| CoreError::Message(format!("Cannot upload {file}: {error}")))?;
    if !metadata.is_file() {
        return Err(CoreError::Message(format!(
            "Upload path is not a file: {file}"
        )));
    }
    let real = strip_verbatim(real);
    if is_protected(&real, protected) {
        return Err(CoreError::Message(format!(
            "Upload refused: {file} is in a protected location (keys, credentials or browser \
             profile data). Copy the file somewhere else first if it is safe to share."
        )));
    }
    tokio::fs::File::open(&real)
        .await
        .map_err(|error| CoreError::Message(format!("Cannot read upload file {file}: {error}")))?;
    Ok(real.to_string_lossy().into_owned())
}

/// The protected locations on this machine, each in resolved form when it exists so it
/// compares with resolved upload paths (macOS `/var` vs `/private/var`, Windows short names).
fn protected_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    // Windows sets USERPROFILE; HOME may also be set (Git Bash, MSYS) to the same or another
    // folder. Protect under both so neither spelling of home is a way around the check.
    for var in ["HOME", "USERPROFILE"] {
        if let Some(home) = env_dir(var) {
            roots.extend(HOME_PROTECTED.iter().map(|parts| join(&home, parts)));
        }
    }
    if cfg!(windows) {
        for var in ["LOCALAPPDATA", "APPDATA"] {
            if let Some(base) = env_dir(var) {
                roots.extend(
                    WINDOWS_APPDATA_PROTECTED
                        .iter()
                        .map(|parts| join(&base, parts)),
                );
            }
        }
    }
    roots
        .into_iter()
        .map(|root| std::fs::canonicalize(&root).map_or(root, strip_verbatim))
        .collect()
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn join(base: &Path, parts: &[&str]) -> PathBuf {
    parts
        .iter()
        .fold(base.to_path_buf(), |path, part| path.join(part))
}

fn is_protected(path: &Path, protected: &[PathBuf]) -> bool {
    let components = folded_components(path);
    let in_secret_dir = components.iter().any(|component| {
        SECRET_DIR_NAMES
            .iter()
            .any(|name| *component == fold(OsString::from(name)))
    });
    in_secret_dir
        || protected
            .iter()
            .any(|root| components.starts_with(&folded_components(root)))
}

/// Path components for comparison. Windows and macOS file systems are case-insensitive by
/// default, so a differently cased spelling of a protected folder must still match.
fn folded_components(path: &Path) -> Vec<OsString> {
    path.components()
        .filter(|component| !matches!(component, Component::CurDir))
        .map(|component| fold(component.as_os_str().to_os_string()))
        .collect()
}

fn fold(component: OsString) -> OsString {
    if cfg!(any(windows, target_os = "macos")) {
        OsString::from(component.to_string_lossy().to_lowercase())
    } else {
        component
    }
}

/// `canonicalize` on Windows returns a `\\?\C:\...` path. Chrome's file input and error
/// messages expect the ordinary `C:\...` form, so drop the prefix for drive paths; UNC
/// (`\\?\UNC\...`) paths keep it, since stripping that would change their meaning.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A temporary directory removed when the test ends.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> std::io::Result<Self> {
            let path = std::env::temp_dir().join(format!("upload-policy-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path)?;
            Ok(Self(path))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn tests_that_an_ordinary_file_resolves_to_its_real_path() -> TestResult {
        let dir = TempDir::new()?;
        let file = dir.0.join("report.pdf");
        std::fs::write(&file, b"bytes")?;
        let dotted = dir.0.join(".").join("report.pdf");

        let resolved = resolve_upload_files(&[text(&dotted)]).await?;

        let expected = strip_verbatim(std::fs::canonicalize(&file)?);
        assert_eq!(resolved, [text(&expected)]);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_relative_path_is_refused() -> TestResult {
        let refused = resolve_upload_files(&["notes.txt".to_string()])
            .await
            .err()
            .ok_or("a relative path is ambiguous")?;
        assert!(
            refused.to_string().contains("must be absolute"),
            "{refused}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_directory_is_refused() -> TestResult {
        let dir = TempDir::new()?;
        let refused = resolve_upload_files(&[text(&dir.0)])
            .await
            .err()
            .ok_or("a directory is not a file")?;
        assert!(refused.to_string().contains("not a file"), "{refused}");
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_file_inside_an_ssh_folder_is_refused_anywhere() -> TestResult {
        let dir = TempDir::new()?;
        let ssh = dir.0.join("project").join(".ssh");
        std::fs::create_dir_all(&ssh)?;
        let key = ssh.join("id_ed25519");
        std::fs::write(&key, b"-----BEGIN OPENSSH PRIVATE KEY-----")?;

        let refused = resolve_upload_files(&[text(&key)])
            .await
            .err()
            .ok_or("a private key must not be uploaded")?;
        assert!(
            refused.to_string().contains("protected location"),
            "{refused}"
        );
        Ok(())
    }

    #[test]
    fn tests_that_protected_roots_match_their_contents_but_not_siblings() {
        let home = if cfg!(windows) {
            PathBuf::from(r"C:\Users\me")
        } else {
            PathBuf::from("/home/me")
        };
        let roots = vec![join(&home, &[".aws"]), join(&home, &[".config", "gcloud"])];

        assert!(is_protected(&join(&home, &[".aws", "credentials"]), &roots));
        assert!(is_protected(
            &join(
                &home,
                &[".config", "gcloud", "application_default_credentials.json"]
            ),
            &roots
        ));
        assert!(!is_protected(&join(&home, &[".aws-notes.txt"]), &roots));
        assert!(!is_protected(
            &join(&home, &["Documents", "cv.pdf"]),
            &roots
        ));
        assert!(!is_protected(
            &join(&home, &[".config", "other", "x"]),
            &roots
        ));
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn tests_that_protected_roots_match_regardless_of_case() {
        let home = if cfg!(windows) {
            PathBuf::from(r"C:\Users\me")
        } else {
            PathBuf::from("/Users/me")
        };
        let roots = vec![join(&home, &[".aws"])];
        assert!(is_protected(&join(&home, &[".AWS", "credentials"]), &roots));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tests_that_a_symlink_into_a_secret_folder_is_refused() -> TestResult {
        let dir = TempDir::new()?;
        let ssh = dir.0.join(".ssh");
        std::fs::create_dir_all(&ssh)?;
        let key = ssh.join("id_rsa");
        std::fs::write(&key, b"secret")?;
        let innocent = dir.0.join("photo.jpg");
        std::os::unix::fs::symlink(&key, &innocent)?;

        let refused = resolve_upload_files(&[text(&innocent)])
            .await
            .err()
            .ok_or("a link must not hide the file it points to")?;
        assert!(
            refused.to_string().contains("protected location"),
            "{refused}"
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn tests_that_verbatim_drive_paths_lose_their_prefix_but_unc_paths_keep_it() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\C:\Users\me\a.txt")),
            PathBuf::from(r"C:\Users\me\a.txt")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\UNC\server\share\a.txt")),
            PathBuf::from(r"\\?\UNC\server\share\a.txt")
        );
    }
}
