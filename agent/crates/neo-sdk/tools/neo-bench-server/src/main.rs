//! Serves neo-server's real MCP router and wiring over a fake browser (`test-support`) so a
//! benchmark can measure MCP + QuickJS + dispatcher latency on a machine with no browser.
//! Also starts the host API on a second loopback port with a throwaway bearer token, so
//! neo-bench can read the trace's per-operation durations (`GET /v1/runs/{id}`).
//! Prints one JSON line once ready:
//!   {"mcpUrl":"...","hostApi":"http://127.0.0.1:<port>","hostTokenFile":"...","memoryUrl":"http://127.0.0.1:<port>/memory"}
//! Serves until SIGTERM or Ctrl-C. State lives in a temp dir removed at exit. `memoryUrl` serves
//! the server-side memory window sampler (`GET /memory`, `POST /memory/reset`; see `memory.rs`).

mod memory;

use std::io::Write;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use neo_server::App;
use neo_server::test_support::{FakeCdp, test_config_with_env};
use serde_json::json;

fn free_port() -> Result<u16, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let state = std::env::var_os("NEO_BENCH_STATE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("neo-bench-server-{}", std::process::id()))
        });
    std::fs::create_dir_all(&state)?;

    // A throwaway host API token: 48 visible ASCII bytes, unique per process start.
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let token = format!("neobench{:032x}{:08x}", stamp, std::process::id());
    let token_file = state.join("host-token");
    std::fs::write(&token_file, &token)?;
    let host_port = free_port()?;
    let host_tcp = format!("127.0.0.1:{host_port}");
    let token_text = token_file.to_string_lossy().into_owned();
    // The benchmark samples every 100-250 ms (default 200 ms); Neo's own cached snapshot feeds
    // the `/v1/metrics` gauges, so align its sampler with the observer cadence for the duration
    // of this benchmark process only (production default stays NEO_MEMORY_SAMPLE_INTERVAL_MS=5000).
    let interval_ms = std::env::var("NEO_BENCH_MEMORY_INTERVAL_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(200)
        .clamp(20, 5_000);
    let interval_text = interval_ms.to_string();
    let vars = [
        ("CLAW_HOST_TCP", host_tcp.as_str()),
        ("CLAW_HOST_TOKEN_FILE", token_text.as_str()),
        ("NEO_MEMORY_SAMPLE_INTERVAL_MS", interval_text.as_str()),
    ];
    let config = test_config_with_env(&state, &vars)?;
    let fake = FakeCdp::new();
    let app = App::start_with_fake_browser(config, Arc::clone(&fake)).await?;
    let address = app.local_addr()?;
    let server = tokio::spawn(app.serve());

    // Poll /system/ready over plain TCP so the printed line means it can serve a call.
    for _ in 0..500 {
        if probe_ready(address).await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let memory_url = memory::start(host_port, token.clone(), Duration::from_millis(interval_ms))
        .await
        .map_err(|error| format!("memory observer failed to start: {error}"))?;

    println!(
        "{}",
        json!({
            "mcpUrl": format!("http://{address}/mcp"),
            "hostApi": format!("http://127.0.0.1:{host_port}"),
            "hostTokenFile": token_text,
            "memoryUrl": memory_url,
        })
    );
    let _ = std::io::stdout().flush();

    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        result = server => {
            if let Err(error) = result {
                eprintln!("serve failed: {error}");
                return Err(error.into());
            }
        }
    }
    let _ = std::fs::remove_dir_all(&state);
    Ok(())
}

async fn probe_ready(address: std::net::SocketAddr) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Ok(mut stream) = tokio::net::TcpStream::connect(address).await else {
        return false;
    };
    let _ = stream
        .write_all(b"GET /system/ready HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await;
    let mut body = String::new();
    let _ = stream.read_to_string(&mut body).await;
    body.starts_with("HTTP/1.1 200")
}
