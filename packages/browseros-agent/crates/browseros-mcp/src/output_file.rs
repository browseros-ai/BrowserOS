//! Compatibility helpers for tool producers; storage, ownership and lifetime live in OutputStore.
use crate::{framework::OutputFileAccess, output_store::OutputStore};
use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub const TOOL_OUTPUT_DIR_MODE: u32 = 0o700;
pub const TOOL_OUTPUT_FILE_MODE: u32 = 0o600;

#[must_use]
pub fn create_browser_output_file_access() -> OutputFileAccess {
    OutputStore::new(output_root(), &Uuid::new_v4().to_string())
}

#[must_use]
pub fn output_root() -> PathBuf {
    output_root_with(|name| env::var_os(name))
}

/// With no home directory the root stays empty, so writes are refused rather than landing in a
/// shared location such as `/tmp`, which another local user could claim first.
fn output_root_with(lookup: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    non_empty(&lookup, "BROWSEROS_OUTPUT_DIR").map_or_else(
        || {
            browseros_dir_option(&lookup)
                .map(|dir| dir.join("tool-output"))
                .unwrap_or_default()
        },
        PathBuf::from,
    )
}

fn non_empty(lookup: impl Fn(&str) -> Option<OsString>, name: &str) -> Option<OsString> {
    lookup(name).filter(|value| !value.is_empty())
}

/// Windows does not set `HOME` by default, and a relative root makes every saved output fail.
fn home_dir_with(lookup: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let absolute = |value: OsString| Some(PathBuf::from(value)).filter(|path| path.is_absolute());
    let windows_home = || {
        let mut joined = non_empty(&lookup, "HOMEDRIVE")?;
        joined.push(non_empty(&lookup, "HOMEPATH")?);
        absolute(joined)
    };
    non_empty(&lookup, "HOME")
        .and_then(absolute)
        .or_else(|| non_empty(&lookup, "USERPROFILE").and_then(absolute))
        .or_else(windows_home)
}

#[must_use]
pub fn get_browseros_dir() -> PathBuf {
    browseros_dir_with(|name| env::var_os(name))
}

fn browseros_dir_with(lookup: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    browseros_dir_option(lookup).unwrap_or_default()
}

fn browseros_dir_option(lookup: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(override_dir) = non_empty(&lookup, "BROWSEROS_DIR") {
        return Some(PathBuf::from(override_dir));
    }
    let dir_name = if cfg!(debug_assertions) {
        ".browseros-dev"
    } else {
        ".browseros"
    };
    home_dir_with(lookup).map(|home| home.join(dir_name))
}

pub async fn write_temp_tool_output_file(
    access: &OutputFileAccess,
    tool_name: &str,
    extension: &str,
    content: &str,
) -> std::io::Result<PathBuf> {
    access
        .write_part(tool_name, extension, content.as_bytes())
        .await
}

pub async fn write_temp_tool_output_binary_file(
    access: &OutputFileAccess,
    tool_name: &str,
    extension: &str,
    content: &[u8],
) -> std::io::Result<PathBuf> {
    access.write_part(tool_name, extension, content).await
}

pub async fn record_browser_output_file(
    access: &OutputFileAccess,
    path: PathBuf,
) -> std::io::Result<()> {
    access
        .copy_file("download", Path::new(&path))
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::{browseros_dir_with, output_root_with, write_temp_tool_output_file};
    use crate::output_store::OutputStore;
    use std::{
        collections::BTreeMap,
        env,
        ffi::OsString,
        path::{Path, PathBuf},
    };

    fn env_of(pairs: &[(&str, &Path)]) -> impl Fn(&str) -> Option<OsString> + use<> {
        let vars: BTreeMap<String, OsString> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), value.as_os_str().to_owned()))
            .collect();
        move |name| vars.get(name).cloned()
    }

    /// Absolute on every platform: a slash-only path has no drive on Windows.
    fn absolute(name: &str) -> PathBuf {
        env::temp_dir().join(name)
    }

    fn dir_name() -> &'static str {
        if cfg!(debug_assertions) {
            ".browseros-dev"
        } else {
            ".browseros"
        }
    }

    #[test]
    fn home_wins_when_set() {
        let (home, profile) = (absolute("home"), absolute("profile"));
        let lookup = env_of(&[("HOME", &home), ("USERPROFILE", &profile)]);
        assert_eq!(browseros_dir_with(lookup), home.join(dir_name()));
    }

    #[test]
    fn userprofile_is_used_when_home_is_unset() {
        let profile = absolute("profile");
        let lookup = env_of(&[("USERPROFILE", &profile)]);
        assert_eq!(
            output_root_with(lookup),
            profile.join(dir_name()).join("tool-output")
        );
    }

    #[test]
    fn empty_home_falls_through_to_userprofile() {
        let profile = absolute("profile");
        let lookup = env_of(&[("HOME", Path::new("")), ("USERPROFILE", &profile)]);
        assert_eq!(browseros_dir_with(lookup), profile.join(dir_name()));
    }

    #[test]
    fn relative_home_falls_through_to_userprofile() {
        let profile = absolute("profile");
        let lookup = env_of(&[
            ("HOME", Path::new("relative/home")),
            ("USERPROFILE", &profile),
        ]);
        assert_eq!(browseros_dir_with(lookup), profile.join(dir_name()));
    }

    #[test]
    fn homedrive_and_homepath_are_joined_when_nothing_else_is_set() {
        let (drive, path, joined) = if cfg!(windows) {
            ("C:", "\\Users\\agent", "C:\\Users\\agent")
        } else {
            ("/drive", "/users/agent", "/drive/users/agent")
        };
        let lookup = env_of(&[
            ("HOMEDRIVE", Path::new(drive)),
            ("HOMEPATH", Path::new(path)),
        ]);
        assert_eq!(
            browseros_dir_with(lookup),
            PathBuf::from(joined).join(dir_name())
        );
    }

    #[test]
    fn root_is_left_unresolved_without_any_home_variable() {
        let root = output_root_with(env_of(&[]));
        assert!(
            !root.is_absolute(),
            "expected no root, got {}",
            root.display()
        );
    }

    #[tokio::test]
    async fn writes_explain_how_to_set_a_root_when_none_resolves() {
        let access = OutputStore::new(output_root_with(env_of(&[])), "unresolved");
        let error = write_temp_tool_output_file(&access, "run", "txt", "x")
            .await
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(
            error.contains("BROWSEROS_OUTPUT_DIR"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn explicit_output_dir_still_wins() {
        let (outputs, home) = (absolute("outputs"), absolute("home"));
        let lookup = env_of(&[("BROWSEROS_OUTPUT_DIR", &outputs), ("HOME", &home)]);
        assert_eq!(output_root_with(lookup), outputs);
    }
}
