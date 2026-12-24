//! A retired setting must never prevent the real desktop server from listening.
use super::{Home, Server};
use std::ffi::OsStr;

#[test]
fn only_zero_logs_the_retirement_once() -> anyhow::Result<()> {
    for value in ["0", "1", "nonsense", ""] {
        let home = Home::seeded()?;
        let server =
            Server::launch_with_env(&home, true, &[("CLAW_PLAYWRIGHT_RUN", OsStr::new(value))])?;
        let messages = server.wait_for_any(&["claw-server listening"])?;
        assert_eq!(
            messages
                .iter()
                .filter(|line| line.contains(
                    "The old desktop tools were retired. BrowserOS neo now serves only run."
                ))
                .count(),
            usize::from(value == "0"),
            "setting {value:?}"
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn non_unicode_leftover_does_not_stop_startup() -> anyhow::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let home = Home::seeded()?;
    let server = Server::launch_with_env(
        &home,
        true,
        &[("CLAW_PLAYWRIGHT_RUN", OsStr::from_bytes(b"\xff"))],
    )?;
    server.wait_for_any(&["claw-server listening"])?;
    Ok(())
}

#[test]
fn build_always_bakes_the_run_marker() {
    assert_eq!(
        env!("CLAW_PLAYWRIGHT_RUN_MARKER"),
        "browseros-claw-playwright-run=1;browseros-claw-surface=run-only;"
    );
}
