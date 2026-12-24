#[path = "src/api/mcp/service/playwright/ledger.rs"]
mod ledger;

fn main() {
    // Validate the same embedded data the server loads, even in builds that skip tests.
    ledger::embedded();

    // The release checks inspect this marker in the final binary.
    println!(
        "cargo:rustc-env=CLAW_PLAYWRIGHT_RUN_MARKER=browseros-claw-playwright-run=1;browseros-claw-surface=run-only;"
    );

    println!("cargo:rerun-if-env-changed=CLAW_POSTHOG_KEY");
    let Some(key) = std::env::var_os("CLAW_POSTHOG_KEY").and_then(|value| value.into_string().ok())
    else {
        return;
    };
    let mut encoded = String::with_capacity(key.len() * 2);
    let hex = b"0123456789abcdef";
    for byte in key.bytes() {
        encoded.push(char::from(hex[usize::from(byte >> 4)]));
        encoded.push(char::from(hex[usize::from(byte & 0x0f)]));
    }
    println!("cargo:rustc-env=CLAW_POSTHOG_KEY_MARKER=browseros-claw-posthog-key={encoded};");
}
