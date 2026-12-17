//! The real-browser rig the BrowserOS tests share: a headless BrowserOS on a fresh profile, the
//! built `browseros-claw-sdk` launched the way Chromium launches it, an MCP client on its agent
//! port, and plain HTTP on its host socket the way the host reads it.
//!
//! Each test file includes it as `pub mod`, so the helpers one file does not use are not dead
//! code there.

use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use neo_server::test_support::CLOSED_XVNC;
use rmcp::ServiceExt;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientInfo, MetaObject, ProtocolVersion,
    RequestMetaObject,
};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UnixStream};
use tokio::process::{Child, Command};
use tokio::time;

#[path = "fork_lock.rs"]
mod fork_lock;

/// What every test here returns.
pub type TestResult = Result<(), Box<dyn Error>>;
/// Only Neo's own frame reads and worker subscriptions can bracket the script's operations.
/// A script's explicit reads of the same methods must still reach the trace assertions.
#[must_use]
pub fn is_monitoring_operation(op: &Value) -> bool {
    op.get("internal").and_then(Value::as_bool) == Some(true)
        && op.get("effect").and_then(Value::as_str) == Some("read")
        && op.get("delivery").and_then(Value::as_str) == Some("not_sent")
        && monitoring_target(
            op.get("name").and_then(Value::as_str).unwrap_or_default(),
            op.get("args"),
            op.get("tabId").and_then(Value::as_i64),
        )
}

/// The same narrow classification on persisted records, before the host's JSON projection.
#[must_use]
pub fn is_monitoring_record(op: &neo_trace::OperationRow) -> bool {
    op.is_internal()
        && op.effect == neo_trace::Effect::Read
        && op.delivery == Some(neo_trace::Delivery::NotSent)
        && monitoring_target(&op.name, op.args.as_ref(), op.tab.map(|tab| tab.0))
}

fn monitoring_target(name: &str, args: Option<&Value>, tab: Option<i64>) -> bool {
    match name {
        "page.frames" => args.is_some_and(|args| {
            tab.is_some()
                && args.pointer("/page/tab").and_then(Value::as_i64) == tab
                && args.pointer("/call/api").and_then(Value::as_str) == Some("page.frames")
        }),
        "events.next" => tab.is_none(),
        "events.listen" => args.is_some_and(|args| {
            let enabled = args.get("enabled").and_then(Value::as_bool);
            let target = args
                .pointer("/page/tab")
                .and_then(Value::as_i64)
                .or_else(|| {
                    if enabled == Some(false) {
                        args.get("retiredTab").and_then(Value::as_i64)
                    } else {
                        None
                    }
                });
            args.get("event").and_then(Value::as_str) == Some("workerstate")
                && target.is_some()
                && (target == tab
                    // Unsubscribing after close has no live native tab to annotate. It
                    // remains a known read, and cannot authorize another run trace tab.
                    || (tab.is_none() && enabled == Some(false)))
        }),
        _ => false,
    }
}

/// An MCP client on Neo's agent port.
pub type Client = RunningService<RoleClient, ClientInfo>;

const BIN: &str = env!("CARGO_BIN_EXE_browseros-claw-sdk");
/// Names the BrowserOS binary; unset, the tests do nothing.
pub const BROWSER_ENV: &str = "CLAW_SDK_E2E_BROWSER";
/// The `_meta` key a host's ids and the run's outcome ride under.
pub const RUN_META: &str = "com.browseros.neo/run";
/// A cold BrowserOS start plus the link's first connect, on a loaded machine.
pub const PATIENCE: Duration = Duration::from_secs(60);
/// The bearer token the host presents on the host socket; neo-http wants 32 bytes.
pub const HOST_TOKEN: &str = "e2e-host-token-0123456789-abcdefghij";
/// In the rig's root: the token's file, the CAPTCHA placeholder key's file, and the browser's
/// user-data dir. All three are among Neo's secret files, which no upload hands a page.
const TOKEN_FILE: &str = "host-token";
const CAPTCHA_KEY_FILE: &str = "capsolver-key";
const PROFILE_DIR: &str = "profile";

/// The BrowserOS binary `CLAW_SDK_E2E_BROWSER` names, or `None` after saying the test skipped.
#[must_use]
pub fn browser_or_skip() -> Option<PathBuf> {
    let browser = env::var_os(BROWSER_ENV).map(PathBuf::from);
    if browser.is_none() {
        skipped();
    }
    browser
}

/// Whether Neo starts with a CAPTCHA provider key.
#[derive(Clone, Copy, Debug)]
pub enum CaptchaKey {
    /// No key: `neo.solveCaptcha` is off.
    Absent,
    /// A placeholder key file and a provider URL nothing listens on.
    Placeholder,
}

/// One response from the host socket, its body as bytes, so a screenshot survives the read.
#[derive(Debug)]
pub struct HostResponse {
    /// The status code.
    pub status: u16,
    /// The status line and headers, as sent.
    pub head: String,
    /// The body, untouched.
    pub body: Vec<u8>,
}

impl HostResponse {
    /// The body as JSON.
    pub fn json(&self) -> Result<Value, Box<dyn Error>> {
        Ok(serde_json::from_slice(&self.body)?)
    }

    /// A header's value, by case-insensitive name.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    }

    /// The whole response as text, for a failure message.
    #[must_use]
    pub fn text(&self) -> String {
        format!(
            "{}\r\n\r\n{}",
            self.head,
            String::from_utf8_lossy(&self.body)
        )
    }
}

/// The two processes and their scratch directory. Fields drop in order: both children are
/// killed (`kill_on_drop`) before the directory they write into is removed, on every path out
/// of the test, a failed assertion included.
#[derive(Debug)]
pub struct Rig {
    neo: Child,
    _browser: Child,
    server_port: u16,
    cdp_port: u16,
    /// How Neo was started, so [`Rig::restart_neo`] starts it again the same way.
    captcha: CaptchaKey,
    env: Vec<(String, String)>,
    dir: TempDir,
}

impl Rig {
    /// BrowserOS on a fresh profile, then claw-sdk pointed at its CDP port.
    pub fn start(browser: &Path, captcha: CaptchaKey) -> Result<Self, Box<dyn Error>> {
        Self::start_with(browser, captcha, &[])
    }

    /// As [`Rig::start`], with `env` also set on claw-sdk, after the rig's own variables.
    pub fn start_with(
        browser: &Path,
        captcha: CaptchaKey,
        env: &[(&str, &str)],
    ) -> Result<Self, Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let cdp_port = fork_lock::free_port()?;
        let server_port = fork_lock::free_port()?;

        // The flags hosted Neo's image uses minus the display: no bundled server, updater or
        // extensions, which would race claw-sdk for the browser.
        let profile = dir.path().join(PROFILE_DIR);
        let browser = fork_lock::spawn(
            Command::new(browser)
                .arg("--headless=new")
                .arg(format!("--user-data-dir={}", profile.display()))
                .arg(format!("--remote-debugging-port={cdp_port}"))
                // The profile is throwaway. On macOS, Chromium's cookie store waits for the login
                // Keychain before the first HTTP request goes out, and that lookup can block under
                // a test launch, so every HTTP `page.goto` times out. The fake keychain skips the
                // lookup, as the SDK's own launcher (tools/browser-process.mjs) does.
                .args(cfg!(target_os = "macos").then_some("--use-mock-keychain"))
                .args([
                    "--disable-browseros-server",
                    "--disable-browseros-server-updater",
                    "--disable-browseros-extensions",
                    "--no-first-run",
                    "--no-default-browser-check",
                    "about:blank",
                ])
                .stdin(Stdio::null())
                .stdout(log_sink(&dir.path().join("browser.log"))?)
                .stderr(log_sink(&dir.path().join("browser.log"))?)
                .kill_on_drop(true),
        )?;

        // `execution` is Chromium's `<user-data-dir>/.browseros`, as every real launch writes it:
        // Neo places the browser profile from it, and uploads no file from its disk without it.
        let launch = dir.path().join("server_config.json");
        let launch_json = json!({
            "ports": { "server": server_port, "cdp": cdp_port },
            "directories": { "resources": "r", "execution": profile.join(".browseros") },
        });
        fs::write(&launch, launch_json.to_string())?;
        let token_file = dir.path().join(TOKEN_FILE);
        fs::write(&token_file, format!("{HOST_TOKEN}\n"))?;
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        let neo = spawn_neo(dir.path(), captcha, &env)?;
        Ok(Self {
            neo,
            _browser: browser,
            server_port,
            cdp_port,
            captcha,
            env,
            dir,
        })
    }

    /// Starts Neo again as it was started, on the same browser, state folder and ports, after
    /// [`Rig::stop_neo`]: a restart of the server alone, the browser and its tabs kept.
    pub fn restart_neo(&mut self) -> TestResult {
        self.neo = spawn_neo(self.dir.path(), self.captcha, &self.env)?;
        Ok(())
    }
}

/// Neo as the rig runs it, over the launch file, token and profile `start_with` wrote into `dir`.
fn spawn_neo(
    dir: &Path,
    captcha: CaptchaKey,
    env: &[(String, String)],
) -> Result<Child, Box<dyn Error>> {
    let launch = dir.join("server_config.json");
    let token_file = dir.join(TOKEN_FILE);
    let profile = dir.join(PROFILE_DIR);
    let mut neo = Command::new(BIN);
    neo.arg("--config")
        .arg(&launch)
        .env_clear()
        .env("HOME", dir.join("home"))
        .env("BROWSERCLAW_DIR", dir.join("state"))
        .env("CLAW_PROFILE_DIR", &profile)
        .env("CLAW_DOWNLOADS_DIR", dir.join("downloads"))
        .env("BROWSERCLAW_HOSTED_MODE", "1")
        .env("CLAW_HOST_TOKEN_FILE", &token_file)
        .env("CLAW_HOST_SOCKET", dir.join("host.sock"))
        // The headless browser has no Xvnc, and 5900 may be a developer's Screen Sharing.
        .env("CLAW_XVNC_ADDR", CLOSED_XVNC.addr.to_string());
    if let CaptchaKey::Placeholder = captcha {
        let key_file = dir.join(CAPTCHA_KEY_FILE);
        fs::write(&key_file, "placeholder")?;
        neo.env("BROWSEROS_CAPSOLVER_API_KEY_FILE", &key_file)
            .env("BROWSEROS_CAPSOLVER_API_URL", "http://127.0.0.1:9");
    }
    neo.envs(env.iter().map(|(name, value)| (name, value)));
    Ok(fork_lock::spawn(
        neo.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log_sink(&dir.join("neo.log"))?)
            .kill_on_drop(true),
    )?)
}

impl Rig {
    /// The browser's remote-debugging port, for `/json/list` and `/json/close`.
    #[must_use]
    pub fn cdp_port(&self) -> u16 {
        self.cdp_port
    }

    /// One GET on the host socket, as the host sends it, with the bearer token when given.
    pub async fn host_get(
        &self,
        path: &str,
        token: Option<&str>,
    ) -> Result<String, Box<dyn Error>> {
        self.host_call("GET", path, token, None).await
    }

    /// One request on the host socket, as the host sends it, with the bearer token when given.
    pub async fn host_call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<String, Box<dyn Error>> {
        Ok(self.host(method, path, token, body).await?.text())
    }

    /// One request on the host socket, its answer parsed into status, head and raw body.
    pub async fn host(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<HostResponse, Box<dyn Error>> {
        let mut stream = UnixStream::connect(self.dir.path().join("host.sock")).await?;
        let auth = token.map_or_else(String::new, |token| {
            format!("Authorization: Bearer {token}\r\n")
        });
        let body = body.map(Value::to_string).unwrap_or_default();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: neo\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await?;
        let mut response = Vec::new();
        time::timeout(PATIENCE, stream.read_to_end(&mut response)).await??;
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .ok_or_else(|| format!("not an HTTP response: {response:?}"))?;
        let head = String::from_utf8(response.get(..split).unwrap_or_default().to_vec())?;
        let status = head
            .split(' ')
            .nth(1)
            .and_then(|code| code.parse().ok())
            .ok_or_else(|| format!("no status line: {head}"))?;
        let body = response.get(split + 4..).unwrap_or_default().to_vec();
        Ok(HostResponse { status, head, body })
    }

    /// The host token's file, which Neo reads at start (`CLAW_HOST_TOKEN_FILE`).
    #[must_use]
    pub fn token_path(&self) -> PathBuf {
        self.dir.path().join(TOKEN_FILE)
    }

    /// The CAPTCHA placeholder key's file, written when the rig starts with
    /// [`CaptchaKey::Placeholder`].
    #[must_use]
    pub fn captcha_key_path(&self) -> PathBuf {
        self.dir.path().join(CAPTCHA_KEY_FILE)
    }

    /// The browser's user-data dir, where Chromium keeps the profile's cookies and `Local State`.
    #[must_use]
    pub fn profile_dir(&self) -> PathBuf {
        self.dir.path().join(PROFILE_DIR)
    }

    /// Where claw-sdk keeps its trace, readable once it stopped.
    #[must_use]
    pub fn trace_path(&self) -> PathBuf {
        self.dir
            .path()
            .join("state")
            .join("claw-sdk")
            .join("trace.db")
    }

    /// `/system/ready` answers 200 once the browser link is up.
    pub async fn until_ready(&self) -> TestResult {
        time::timeout(PATIENCE, async {
            loop {
                let ready = get(self.server_port, "/system/ready").await;
                if ready.is_ok_and(|response| response.starts_with("HTTP/1.1 200")) {
                    return;
                }
                time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .map_err(|_elapsed| format!("not ready within {PATIENCE:?}").into())
    }

    /// A client on the legacy protocol, as most hosts speak it today.
    pub async fn client(&self) -> Result<Client, Box<dyn Error>> {
        let mut info = ClientInfo::default();
        info.protocol_version = ProtocolVersion::V_2025_11_25;
        let url = format!("http://127.0.0.1:{}/mcp", self.server_port);
        let transport = StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(url),
        );
        Ok(info.serve(transport).await?)
    }

    /// SIGTERM, as Chromium stops it, and the exit code; the trace writer commits on this path.
    pub async fn stop_neo(&mut self) -> Result<Option<i32>, Box<dyn Error>> {
        let pid = self.neo.id().ok_or("claw-sdk exited before SIGTERM")?;
        let kill = fork_lock::spawn(Command::new("kill").args(["-TERM", &pid.to_string()]))?
            .wait()
            .await?;
        if !kill.success() {
            return Err(format!("kill -TERM {pid} failed").into());
        }
        Ok(time::timeout(PATIENCE, self.neo.wait()).await??.code())
    }

    /// What claw-sdk has written to stderr so far.
    pub fn neo_log(&self) -> Result<String, Box<dyn Error>> {
        Ok(fs::read_to_string(self.dir.path().join("neo.log"))?)
    }

    /// Both processes' output, for a failure message.
    #[must_use]
    pub fn logs(&self) -> String {
        let read = |name: &str| {
            fs::read_to_string(self.dir.path().join(name))
                .unwrap_or_else(|error| format!("<{name}: {error}>"))
        };
        format!(
            "--- claw-sdk ---\n{}\n--- BrowserOS ---\n{}",
            read("neo.log"),
            read("browser.log")
        )
    }
}

/// `run` with `_meta["com.browseros.neo/run"] = meta`.
pub async fn run(
    client: &Client,
    code: &str,
    meta: &Value,
) -> Result<CallToolResult, Box<dyn Error>> {
    let Value::Object(arguments) = json!({ "code": code }) else {
        return Err("arguments are an object".into());
    };
    let mut object = MetaObject::new();
    object.insert(RUN_META.to_owned(), meta.clone());
    let mut params = CallToolRequestParams::new("run").with_arguments(arguments);
    params.meta = Some(RequestMetaObject(object));
    Ok(time::timeout(PATIENCE, client.call_tool(params)).await??)
}

/// `_meta["com.browseros.neo/run"]` of a result.
pub fn outcome(result: &CallToolResult) -> Result<&Value, Box<dyn Error>> {
    result
        .meta
        .as_ref()
        .and_then(|meta| meta.get(RUN_META))
        .ok_or_else(|| "every result carries the run's _meta".into())
}

/// One plain HTTP/1.1 GET on 127.0.0.1: the head and a `Content-Length` body. Chromium's
/// remote-debugging HTTP server ignores `Connection: close` and keeps the socket open, so
/// reading to EOF would never end.
pub async fn get(port: u16, path: &str) -> Result<String, Box<dyn Error>> {
    request(port, "GET", path).await
}

/// One plain HTTP/1.1 PUT with no body, as [`get`] reads its answer. Chromium's
/// `/json/new?<url>` takes only PUT: a test opens a tab outside any script with it, as the owner
/// would.
pub async fn put(port: u16, path: &str) -> Result<String, Box<dyn Error>> {
    request(port, "PUT", path).await
}

async fn request(port: u16, method: &str, path: &str) -> Result<String, Box<dyn Error>> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        let read = stream.read(&mut chunk).await?;
        response.extend_from_slice(chunk.get(..read).unwrap_or_default());
        if read == 0 || complete(&response) {
            return Ok(String::from_utf8_lossy(&response).into_owned());
        }
    }
}

/// Whether `response` holds its whole head and as many body bytes as `Content-Length` says.
fn complete(response: &[u8]) -> bool {
    let text = String::from_utf8_lossy(response);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, length)| length.trim().parse::<usize>().ok())
        .is_some_and(|length| body.len() >= length)
}

/// A child's output, appended to `path`.
fn log_sink(path: &Path) -> Result<Stdio, Box<dyn Error>> {
    Ok(Stdio::from(
        File::options().create(true).append(true).open(path)?,
    ))
}

#[expect(
    clippy::print_stderr,
    reason = "live runner counts explicit precondition returns"
)]
fn skipped() {
    // The live runner separates this precondition return from an exercised libtest pass.
    eprintln!(
        "LIVE_TEST_EARLY_RETURN skipped: set {BROWSER_ENV} to a BrowserOS binary to run this test"
    );
}
