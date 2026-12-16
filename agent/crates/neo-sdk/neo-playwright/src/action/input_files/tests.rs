use std::error::Error;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use std::{env, fs, process};

use neo_trace::ErrorOwner;
use serde_json::{Value, json};

use super::{
    FilesInput, FilesSet, HostPath, InputFiles, SetInputFilesInput, Threw, client_stat, inspect,
    recheck, set_input_files,
};
use crate::op_scope::OpScope;
use crate::target::CallHeader;
use crate::test_env::{TestEnv, offline_session};
use crate::{ErrorCode, FileAccess, Op, Playwright, PlaywrightError};

type TestResult = Result<(), Box<dyn Error>>;

#[test]
fn tests_that_the_named_files_reply_keeps_null_values_and_decode_errors() -> TestResult {
    for encoded in [
        "null",
        r#"{"threw":"the input refused the files"}"#,
        r#"{"threw":1}"#,
        r#"{"extra":true}"#,
        r#""not a setFiles reply""#,
    ] {
        let value: Value = serde_json::from_str(encoded)?;
        let before = serde_json::from_value::<Option<Threw>>(value.clone())
            .map(|reply| reply.map(|failure| failure.threw))
            .map_err(|error| error.to_string());
        let after = serde_json::from_value::<FilesSet>(value.clone())
            .map(|FilesSet(reply)| reply.map(|failure| failure.threw))
            .map_err(|error| error.to_string());
        assert_eq!(
            after, before,
            "naming the transparent reply must preserve values and refusal diagnostics for {value}"
        );
    }
    Ok(())
}

/// A directory of its own under the system's temp dir, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = env::temp_dir().join(format!("input-files-{name}-{}-{stamp}", process::id()));
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _removed = fs::remove_dir_all(&self.0);
    }
}

/// Classifies paths as the upload action does before admitting a page.
async fn classified(paths: &[&str]) -> Result<InputFiles, PlaywrightError> {
    let paths = paths.iter().map(|path| (*path).to_owned()).collect();
    classified_input(FilesInput::Paths(paths)).await
}

async fn classified_input(files: FilesInput) -> Result<InputFiles, PlaywrightError> {
    let env = TestEnv::new();
    let op = Op::from_name("locator.setInputFiles")
        .ok_or_else(|| PlaywrightError::new(ErrorCode::Internal, "missing upload op".to_owned()))?;
    let scope = OpScope::new(&env, op, CallHeader::default());
    InputFiles::classify(&scope, files).await
}

/// The client's error a classification fails with, as the script sees it.
async fn refusal(
    paths: &[&str],
) -> Result<(ErrorOwner, Option<ErrorCode>, String), Box<dyn Error>> {
    let error = classified(paths)
        .await
        .err()
        .ok_or(format!("{paths:?} is refused"))?;
    Ok((
        error.owner(),
        error.error_code(),
        error.message().to_owned(),
    ))
}

fn cwd() -> Result<String, Box<dyn Error>> {
    Ok(env::current_dir()?
        .to_str()
        .ok_or("the test runs in a UTF-8 directory")?
        .to_owned())
}

#[cfg(unix)]
/// Each case is Node 26's `path.resolve` (measured), with `/w/d` as the working directory.
#[test]
fn tests_that_paths_resolve_as_nodes_path_resolve() {
    for (path, resolved) in [
        ("a.txt", "/w/d/a.txt"),
        ("a//b/../c/", "/w/d/a/c"),
        ("./", "/w/d"),
        ("a/./b/.", "/w/d/a/b"),
        ("..", "/w"),
        ("../..", "/"),
        ("../../../x", "/x"),
        ("a/..", "/w/d"),
        ("/../x", "/x"),
        ("//x//y", "/x/y"),
        ("/", "/"),
        ("/a/b/../../..", "/"),
        ("a\\b", "/w/d/a\\b"),
        ("space name.txt", "/w/d/space name.txt"),
    ] {
        assert_eq!(
            super::resolve_like_node("/w/d", path),
            resolved,
            "path.resolve({path:?})"
        );
    }
}

/// Node quotes a path in its argument errors with `util.inspect`.
#[test]
fn tests_that_a_quoted_path_reads_as_nodes_inspect() {
    for (text, quoted) in [
        ("a\0b", "'a\\x00b'"),
        ("it's", "\"it's\""),
        ("'\"", "`'\"`"),
        ("a\\b\nc\td", "'a\\\\b\\nc\\td'"),
        ("\u{1b}\u{7f}\u{b}", "'\\x1B\\x7F\\x0B'"),
    ] {
        assert_eq!(inspect(text), quoted, "util.inspect({text:?})");
    }
}

/// The messages are Node 26's for the same calls on macOS (measured), which take libuv's words.
#[tokio::test]
async fn tests_that_a_failed_stat_reads_as_nodes_error() -> TestResult {
    let scratch = Scratch::new("stat")?;
    let file = scratch.path("file.txt");
    fs::write(&file, "hi")?;
    let missing = scratch.path("missing.txt");
    let through_file = format!("{file}/x");
    let long = scratch.path(&"a".repeat(300));
    for (path, message) in [
        (
            missing.clone(),
            format!("ENOENT: no such file or directory, stat '{missing}'"),
        ),
        (
            through_file.clone(),
            format!("ENOTDIR: not a directory, stat '{through_file}'"),
        ),
        (
            long.clone(),
            format!("ENAMETOOLONG: name too long, stat '{long}'"),
        ),
        (
            String::new(),
            "ENOENT: no such file or directory, stat ''".to_owned(),
        ),
    ] {
        let error = client_stat(&path)
            .await
            .err()
            .ok_or(format!("{path} fails"))?;
        assert_eq!(error.message(), message, "the client's stat of {path:?}");
    }
    let nul = client_stat("a\0b").await.err().ok_or("a NUL byte fails")?;
    assert_eq!(
        nul.message(),
        "The argument 'path' must be a string, Uint8Array, or URL without null bytes. Received \
         'a\\x00b'",
        "Node refuses the path before the system call"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn tests_that_a_symlink_loop_and_a_locked_directory_read_as_nodes_errors() -> TestResult {
    use std::os::unix::fs::{self as unix_fs, PermissionsExt};

    let scratch = Scratch::new("unix")?;
    let first = scratch.path("loop1");
    unix_fs::symlink(scratch.path("loop2"), &first)?;
    unix_fs::symlink(&first, scratch.path("loop2"))?;
    let looped = client_stat(&first).await.err().ok_or("a loop fails")?;
    assert_eq!(
        looped.message(),
        format!("ELOOP: too many symbolic links encountered, stat '{first}'")
    );
    let locked = scratch.path("locked");
    fs::create_dir(&locked)?;
    fs::write(format!("{locked}/inner.txt"), "secret")?;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000))?;
    let inner = format!("{locked}/inner.txt");
    let denied = client_stat(&inner).await;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755))?;
    // Root reads through any mode, so the case holds only for an ordinary user.
    if fs::read_dir(&locked).is_ok() && denied.is_ok() {
        return Ok(());
    }
    assert_eq!(
        denied.err().ok_or("a locked directory fails")?.message(),
        format!("EACCES: permission denied, stat '{inner}'")
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_paths_classify_as_upstreams_client_resolves_them() -> TestResult {
    let cwd = cwd()?;
    let InputFiles::Paths(paths) = classified(&["Cargo.toml", "./src/../Cargo.toml"]).await? else {
        return Err("two files are paths".into());
    };
    let resolved: Vec<&str> = paths.iter().map(|path| path.0.as_str()).collect();
    let manifest = format!("{cwd}/Cargo.toml");
    assert_eq!(
        resolved,
        [manifest.as_str(), manifest.as_str()],
        "relative paths resolve against the working directory"
    );
    let InputFiles::Directory(directory) = classified(&["src/"]).await? else {
        return Err("a directory is a directory".into());
    };
    assert_eq!(directory.0, format!("{cwd}/src"));
    let absolute = format!("{cwd}/Cargo.toml");
    let InputFiles::Paths(paths) = classified(&[&absolute]).await? else {
        return Err("an absolute file is a path".into());
    };
    assert_eq!(
        paths.first().map(|path| path.0.as_str()),
        Some(absolute.as_str())
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_the_clients_refusals_are_unprefixed_and_in_its_order() -> TestResult {
    let client = |message: &str| {
        (
            ErrorOwner::Script,
            Some(ErrorCode::InvalidInput),
            message.to_owned(),
        )
    };
    assert_eq!(
        refusal(&["src", "tests"]).await?,
        client("Multiple directories are not supported")
    );
    assert_eq!(
        refusal(&["src", "Cargo.toml"]).await?,
        client("File paths must be all files or a single directory")
    );
    assert_eq!(
        refusal(&["Cargo.toml", "src"]).await?,
        client("File paths must be all files or a single directory")
    );
    // Each path is stat'ed in order: the first that fails is the error.
    assert_eq!(
        refusal(&["Cargo.toml", "nope.txt", "a\0b"]).await?,
        client("ENOENT: no such file or directory, stat 'nope.txt'")
    );
    assert_eq!(
        refusal(&["src", "tests", "nope.txt"]).await?,
        client("Multiple directories are not supported"),
        "a second directory fails at once, before the paths after it"
    );
    let payloads = classified_input(FilesInput::Payloads(serde_json::from_value(json!([
        { "name": "a.txt", "mimeType": "text/plain", "buffer": "YQ==" }
    ]))?))
    .await?;
    assert!(
        matches!(&payloads, InputFiles::Payloads(payloads) if payloads.len() == 1),
        "payloads touch no disk"
    );
    Ok(())
}

/// A host serves an op unheld unless its spec declares `HostFiles`, so the file action
/// refuses any other op before it admits a page, while `locator.setInputFiles` goes on to
/// admit its page, which fails here for want of a browser. Paused: core waits out its own
/// attach timeout before it gives up on the page.
#[tokio::test(start_paused = true)]
async fn tests_that_only_an_op_declaring_host_files_reaches_the_page() -> TestResult {
    let playwright = Playwright::new(offline_session());
    let env = TestEnv::new();
    let input = || {
        serde_json::from_value::<SetInputFilesInput>(json!({
            "target": { "$neo": "locator", "page": { "$neo": "page", "tab": 1007 },
                        "display": "getByRef('f7e3')",
                        "chunks": [{ "parts": [{ "name": "aria-ref", "body": "f7e3",
                                                 "source": "f7e3" }] }] },
            "strict": "strict",
            "files": { "payloads": [{ "name": "a.txt", "mimeType": "text/plain",
                                      "buffer": "YQ==" }] },
        }))
    };
    let click = Op::from_name("locator.click").ok_or("locator.click is an op")?;
    let undeclared = OpScope::new(&env, click, CallHeader::default());
    let refused = set_input_files(&playwright, &undeclared, input()?)
        .await
        .err()
        .ok_or("an op that does not declare HostFiles must not reach the page")?;
    assert_eq!(
        (refused.owner(), refused.error_code()),
        (ErrorOwner::Neo, Some(ErrorCode::Internal)),
        "{refused}"
    );
    let upload = Op::from_name("locator.setInputFiles").ok_or("setInputFiles is an op")?;
    let declared = OpScope::new(&env, upload, CallHeader::default());
    let admitting = set_input_files(&playwright, &declared, input()?)
        .await
        .err()
        .ok_or("no browser, no page")?;
    assert_eq!(
        admitting.error_code(),
        Some(ErrorCode::BrowserDisconnected),
        "the declared op goes on to admit its page: {admitting}"
    );
    assert!(
        env.calls().is_empty(),
        "neither op noted, rechecked or marked anything sent"
    );
    Ok(())
}

/// `locator('#f').setInputFiles(files)` as the prelude sends it.
fn upload_of(files: &Value) -> Result<SetInputFilesInput, serde_json::Error> {
    serde_json::from_value(json!({
        "target": { "$neo": "locator", "page": { "$neo": "page", "tab": 1007 },
                    "display": "locator('#f')",
                    "chunks": [{ "parts": [{ "name": "css", "body": "#f", "source": "#f" }] }] },
        "strict": "strict",
        "files": files,
    }))
}

/// A missing path is refused before the page is admitted, so a host sees nothing sent and no
/// page asked for.
#[tokio::test]
async fn tests_that_a_missing_path_is_refused_before_any_page_work() -> TestResult {
    let playwright = Playwright::new(offline_session());
    let env = TestEnv::new();
    let upload = Op::from_name("locator.setInputFiles").ok_or("setInputFiles is an op")?;
    let scope = OpScope::new(&env, upload, CallHeader::default());
    let input = upload_of(&json!({ "paths": ["missing.txt"] }))?;
    let refused = set_input_files(&playwright, &scope, input)
        .await
        .err()
        .ok_or("a missing path is refused")?;
    assert_eq!(
        refused.message(),
        "ENOENT: no such file or directory, stat 'missing.txt'",
        "upstream's client error: no prefix, no call log"
    );
    assert!(env.calls().is_empty(), "nothing was noted or sent");
    Ok(())
}

/// Right before the send, each path is `access`ed again, in order: one still there passes, and
/// the first one gone by now is upstream's access error with its absolute path, which a
/// locator retries on.
#[tokio::test]
async fn tests_that_the_recheck_reads_a_path_gone_by_now_as_upstreams_access_error() -> TestResult {
    let scratch = Scratch::new("recheck")?;
    let present = scratch.path("present.txt");
    fs::write(&present, "here")?;
    let missing = scratch.path("missing.txt");
    let paths = [HostPath(present), HostPath(missing.clone())];
    assert_eq!(recheck(&paths[..1]).await, None);
    assert_eq!(
        recheck(&paths).await,
        Some(format!(
            "ENOENT: no such file or directory, access '{missing}'"
        ))
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_upload_failures_keep_libuvs_code_and_the_callers_path() {
    use std::io;

    let path = r"C:\upload\sample.txt";
    for (win32, message) in [
        (2, "ENOENT: no such file or directory"),
        (3, "ENOENT: no such file or directory"),
        (5, "EPERM: operation not permitted"),
        (32, "EBUSY: resource busy or locked"),
        (87, "EINVAL: invalid argument"),
        (206, "ENAMETOOLONG: name too long"),
        (1921, "ELOOP: too many symbolic links encountered"),
    ] {
        let error = io::Error::from_raw_os_error(win32);
        for syscall in ["stat", "access"] {
            assert_eq!(
                super::node_error(&error, syscall, path),
                format!("{message}, {syscall} '{path}'"),
                "Node must report Win32 error {win32} from {syscall} on {path}"
            );
        }
    }
}

#[cfg(windows)]
#[tokio::test]
async fn windows_upload_preserves_the_drive_and_normalizes_the_chromium_path() -> TestResult {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("a b.txt");
    fs::write(&file, "payload")?;
    let spelling = dir.path().join("sub/../a b.txt");
    let InputFiles::Paths(paths) = classified(&[spelling.to_str().ok_or("UTF-8")?]).await? else {
        return Err("expected upload paths".into());
    };
    let [HostPath(sent)] = paths.as_slice() else {
        return Err("expected one upload".into());
    };
    assert_eq!(
        PathBuf::from(sent),
        file,
        "Chromium needs the absolute path with the drive preserved and .. resolved in {spelling:?}"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn native_upload_checks_both_os_and_node_spellings_and_rechecks_live_roots() -> TestResult {
    use crate::ProtectedPath;
    use std::os::unix::fs::symlink;
    use std::sync::{Arc, PoisonError, RwLock};

    let dir = tempfile::tempdir()?;
    let allowed = dir.path().join("allowed");
    let own = dir.path().join("own");
    fs::create_dir_all(allowed.join("sub"))?;
    fs::create_dir_all(own.join("sub"))?;
    fs::write(allowed.join("item.txt"), "allowed")?;
    fs::write(own.join("item.txt"), "private")?;
    symlink(own.join("sub"), allowed.join("hop"))?;
    symlink(allowed.join("sub"), own.join("hop"))?;
    symlink(allowed.join("item.txt"), allowed.join("alias.txt"))?;
    let roots = Arc::new(RwLock::new(vec![PathBuf::from("/")]));
    let live = Arc::clone(&roots);
    let env = TestEnv::new().with_file_access(FileAccess::new(
        move || live.read().unwrap_or_else(PoisonError::into_inner).clone(),
        vec![ProtectedPath::Directory(own.clone())],
    ));
    let op = Op::from_name("locator.setInputFiles").ok_or("upload op")?;
    let scope = OpScope::new(&env, op, CallHeader::default());
    for path in [allowed.join("hop/../item.txt"), own.join("hop/../item.txt")] {
        let error = InputFiles::classify(
            &scope,
            FilesInput::Paths(vec![path.to_string_lossy().into_owned()]),
        )
        .await
        .err()
        .ok_or("both spellings must pass")?;
        assert_eq!(error.owner(), ErrorOwner::Script);
        assert_eq!(error.error_code(), Some(ErrorCode::InvalidInput));
        assert!(error.message().contains("Neo's own files"));
        assert!(
            !error
                .message()
                .contains(&path.to_string_lossy().into_owned())
        );
    }
    let alias = allowed.join("alias.txt");
    let files = InputFiles::classify(
        &scope,
        FilesInput::Paths(vec![alias.to_string_lossy().into_owned()]),
    )
    .await?;
    assert!(
        matches!(&files, InputFiles::Paths(paths) if paths.first().is_some_and(|HostPath(path)| path.ends_with("/alias.txt")))
    );
    roots
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    assert!(
        files.authorize(&scope).await.is_err(),
        "a host revocation after classification applies before delivery"
    );
    assert!(
        env.calls().is_empty(),
        "a refused file never marks delivery"
    );
    Ok(())
}

#[tokio::test]
async fn allowed_missing_files_keep_upstreams_client_error() -> TestResult {
    let dir = tempfile::tempdir()?;
    let missing = dir.path().join("does-not-exist.txt");
    let env = TestEnv::new().with_file_access(FileAccess::new(
        move || vec![dir.path().to_owned()],
        Vec::new(),
    ));
    let op = Op::from_name("locator.setInputFiles").ok_or("upload op")?;
    let scope = OpScope::new(&env, op, CallHeader::default());
    let path = missing.to_string_lossy().into_owned();
    let error = InputFiles::classify(&scope, FilesInput::Paths(vec![path.clone()]))
        .await
        .err()
        .ok_or("missing file must fail")?;
    assert_eq!(
        error.message(),
        format!("ENOENT: no such file or directory, stat '{path}'"),
        "the host allows {path}, so only the client's stat should refuse it"
    );
    Ok(())
}
