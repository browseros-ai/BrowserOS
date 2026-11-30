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

fn output_root_with(lookup: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    non_empty(&lookup, "BROWSEROS_OUTPUT_DIR").map_or_else(
        || browseros_dir_with(&lookup).join("tool-output"),
        PathBuf::from,
    )
}

fn non_empty(lookup: impl Fn(&str) -> Option<OsString>, name: &str) -> Option<OsString> {
    lookup(name).filter(|value| !value.is_empty())
}

/// Windows does not set `HOME` by default, and a relative root makes every saved output fail.
fn home_dir_with(lookup: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    let windows_home = || {
        let mut joined = non_empty(&lookup, "HOMEDRIVE")?;
        joined.push(non_empty(&lookup, "HOMEPATH")?);
        Some(joined)
    };
    non_empty(&lookup, "HOME")
        .or_else(|| non_empty(&lookup, "USERPROFILE"))
        .or_else(windows_home)
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .unwrap_or_else(env::temp_dir)
}

#[must_use]
pub fn get_browseros_dir() -> PathBuf {
    browseros_dir_with(|name| env::var_os(name))
}

fn browseros_dir_with(lookup: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    if let Some(override_dir) = non_empty(&lookup, "BROWSEROS_DIR") {
        return PathBuf::from(override_dir);
    }
    let dir_name = if cfg!(debug_assertions) {
        ".browseros-dev"
    } else {
        ".browseros"
    };
    home_dir_with(lookup).join(dir_name)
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
    use super::{browseros_dir_with, output_root_with};
    use std::{collections::BTreeMap, ffi::OsString, path::PathBuf};

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let vars: BTreeMap<String, OsString> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), OsString::from(value)))
            .collect();
        move |name| vars.get(name).cloned()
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
        let lookup = env_of(&[("HOME", "/home/agent"), ("USERPROFILE", "/profiles/agent")]);
        assert_eq!(
            browseros_dir_with(lookup),
            PathBuf::from("/home/agent").join(dir_name())
        );
    }

    #[test]
    fn userprofile_is_used_when_home_is_unset() {
        let lookup = env_of(&[("USERPROFILE", "/profiles/agent")]);
        assert_eq!(
            output_root_with(lookup),
            PathBuf::from("/profiles/agent")
                .join(dir_name())
                .join("tool-output")
        );
    }

    #[test]
    fn empty_home_falls_through_to_userprofile() {
        let lookup = env_of(&[("HOME", ""), ("USERPROFILE", "/profiles/agent")]);
        assert_eq!(
            browseros_dir_with(lookup),
            PathBuf::from("/profiles/agent").join(dir_name())
        );
    }

    #[test]
    fn homedrive_and_homepath_are_joined_when_nothing_else_is_set() {
        let lookup = env_of(&[("HOMEDRIVE", "/drive"), ("HOMEPATH", "/users/agent")]);
        assert_eq!(
            browseros_dir_with(lookup),
            PathBuf::from("/drive/users/agent").join(dir_name())
        );
    }

    #[test]
    fn root_stays_absolute_without_any_home_variable() {
        let root = output_root_with(env_of(&[]));
        assert!(
            root.is_absolute(),
            "relative output root: {}",
            root.display()
        );
    }

    #[test]
    fn explicit_output_dir_still_wins() {
        let lookup = env_of(&[
            ("BROWSEROS_OUTPUT_DIR", "/outputs"),
            ("HOME", "/home/agent"),
        ]);
        assert_eq!(output_root_with(lookup), PathBuf::from("/outputs"));
    }
}
