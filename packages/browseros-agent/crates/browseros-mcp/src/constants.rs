use std::time::Duration;

/// Default page-text budget in UTF-8 bytes, about 5,000 estimated tokens.
pub const INLINE_PAGE_CONTENT_MAX_CHARS: usize = 15_000;
/// Caller-requested inline text is bounded independently of script return values
/// and saved parts, so a large accepted result can still be retained in full.
pub const MAX_INLINE_OVERRIDE_BYTES: usize = 150_000;
pub const GREP_MAX_MATCHES: usize = 200;
pub const GREP_MATCH_LINE_MAX_CHARS: usize = 500;
/// Default extraction cap for granular/SDK `read` when the caller passes no
/// `maxChars` (UTF-8 bytes, like the caps above): mirrors `run`'s 30,000-byte
/// inline default. Explicit `maxChars` is clamped to
/// [`MAX_INLINE_OVERRIDE_BYTES`]; explicit `null` means uncapped.
pub const READ_DEFAULT_MAX_CHARS: usize = 30_000;
/// Default grep scan cap (UTF-8 bytes of extracted text) when the caller
/// passes no `maxScanChars`. Bounds regex work so a multi-MB page degrades to
/// flagged partial hits instead of a whole-call timeout; explicit `null`
/// means uncapped.
pub const GREP_DEFAULT_MAX_SCAN_CHARS: usize = 200_000;
pub const TOOL_POST_ACTION_CAPTURE_TIMEOUT: Duration = Duration::from_millis(5_000);
