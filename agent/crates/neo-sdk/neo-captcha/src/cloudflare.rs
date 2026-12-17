//! Waits on Cloudflare's own full-page check, clicks its checkbox when it asks for one, and hands a
//! persistent wall to a person. A vendor token cannot clear this wall: its clearance cookie is
//! bound to this browser and its exit, so only this browser's own click can pass it.

use std::time::Duration;

use serde_json::json;
use tokio::time::{self, Instant};
use url::{Origin, Url};

use crate::{
    SolveCtx, detect,
    page::CaptchaPage,
    page_failure,
    providers::CaptchaBackend,
    terminal, turnstile,
    types::{
        CaptchaEventName, CaptchaKind, Challenge, DocumentId, FlowResult, PageError, SolveMethod,
        SolveReason, SolveStatus, SolveStep,
    },
};

const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(500);
/// How long Cloudflare gets to clear the page after each checkbox click, as for embedded Turnstile.
const VERIFY: Duration = Duration::from_secs(8);
const CLICKS: u32 = 2;
/// How long after a click the wait may follow Cloudflare verifying it: twice VERIFY, a runaway guard.
const HOLD: Duration = Duration::from_secs(16);

/// What the checkbox lookup found on the wall.
enum Checkbox {
    /// No checkbox: Cloudflare is running its check, or verifying a click.
    Gone,
    /// The checkbox is on screen, but no click is due yet.
    Shown,
    Clicked,
}

enum PageState {
    /// The wall, in the document it was read from.
    Wall(DocumentId),
    Cleared,
    Unconfirmed,
}

async fn page_state(
    page: &impl CaptchaPage,
    original: &DocumentId,
    origin: &Origin,
) -> Result<PageState, PageError> {
    let current = page.document().await?;
    if !Url::parse(&current.url).is_ok_and(|url| url.origin() == *origin) {
        return Ok(PageState::Unconfirmed);
    }
    let observed = async {
        match detect::cloudflare_wall(page).await? {
            Some(true) => return Ok(PageState::Wall(current.clone())),
            Some(false) if current != *original => {}
            _ => return Ok(PageState::Unconfirmed),
        }
        let cookies = page.cookie_names(&current.url).await?;
        Ok(if cookies.iter().any(|name| name == "cf_clearance") {
            PageState::Cleared
        } else {
            PageState::Unconfirmed
        })
    }
    .await;
    // A reload can invalidate a successful read or destroy its execution context mid-read.
    if page.document().await? != current {
        return Ok(PageState::Unconfirmed);
    }
    observed
}

pub(super) async fn observe<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
) -> FlowResult {
    let kind = CaptchaKind::CloudflareChallenge;
    ctx.lease.set_progress(Some(kind), SolveStep::AutoPass);
    ctx.events.emit(
        CaptchaEventName::Solving,
        json!({"type": kind, "method": SolveMethod::AutoPass, "attempt": 1}),
    );

    let Ok(url) = Url::parse(&ctx.document.url) else {
        return page_failure(PageError::Browser("Invalid challenge URL".into()));
    };
    let origin = url.origin();
    let mut until = Instant::now() + WAIT;
    let mut clicks = 0;
    let mut next_click = Instant::now();
    let mut last_click: Option<Instant> = None;
    // The checkbox left the wall after the last click: Cloudflare took it and is verifying.
    let mut verifying = false;
    let mut state = PageState::Unconfirmed;
    while Instant::now() < until {
        state = match time::timeout_at(until, page_state(ctx.page, &ctx.document, &origin)).await {
            Ok(Ok(state)) => state,
            Ok(Err(PageError::Navigated)) | Err(_) => PageState::Unconfirmed,
            Ok(Err(error)) => return page_failure(error),
        };
        if matches!(state, PageState::Cleared) {
            let mut result = if clicks > 0 {
                terminal(
                    SolveStatus::Solved,
                    SolveReason::CheckboxPassed,
                    "Cloudflare cleared the page after its checkbox. Continue the task.",
                )
            } else {
                terminal(
                    SolveStatus::Solved,
                    SolveReason::AutoPassed,
                    "Cloudflare cleared the page. Continue the task.",
                )
            };
            if clicks > 0 {
                result.method = SolveMethod::Checkbox;
                result.attempts.checkbox = clicks;
            }
            return result;
        }
        // Cloudflare shows its checkbox only when it wants a person's click; one from this browser
        // on this exit is what earns the clearance cookie. Each click gets VERIFY to clear. While
        // Cloudflare verifies a click (its checkbox gone), the wait follows it, up to HOLD after
        // the click: it either clears the page or shows the checkbox again, which is clicked at
        // once. A checkbox that never left gets its next click VERIFY after the last.
        if let PageState::Wall(wall) = &state
            && clicks < CLICKS
        {
            let due = verifying || Instant::now() >= next_click;
            let lookup = click_checkbox(ctx, challenge, wall, clicks + 1, due);
            match time::timeout_at(until, lookup).await {
                Ok(Ok(Checkbox::Clicked)) => {
                    clicks += 1;
                    verifying = false;
                    let now = Instant::now();
                    last_click = Some(now);
                    next_click = now + VERIFY;
                    until = until.max(next_click + POLL);
                }
                Ok(Ok(Checkbox::Gone)) => {
                    if let Some(click) = last_click {
                        verifying = true;
                        // One poll past the next, so that poll still runs and reads the page.
                        until = until.max((Instant::now() + 2 * POLL).min(click + HOLD));
                    }
                }
                Ok(Ok(Checkbox::Shown) | Err(PageError::Navigated | PageError::Browser(_)))
                | Err(_) => {}
                Ok(Err(PageError::Timeout)) if Instant::now() < ctx.deadline => {}
                Ok(Err(error)) => return page_failure(error),
            }
        }
        time::sleep_until(until.min(Instant::now() + POLL)).await;
    }
    if matches!(state, PageState::Wall(_)) {
        terminal(
            SolveStatus::NeedsHuman,
            SolveReason::ChallengeNotPassed,
            "Cloudflare's full-page check is still showing.",
        )
    } else {
        terminal(
            SolveStatus::Failed,
            SolveReason::AcceptanceUnconfirmed,
            "Cloudflare clearance could not be confirmed. Take a fresh snapshot.",
        )
    }
}

/// Looks for the checkbox on the wall document `wall` and, when `due`, clicks it.
async fn click_checkbox<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
    wall: &DocumentId,
    attempt: u32,
    due: bool,
) -> Result<Checkbox, PageError> {
    // Every read and the click check the wall's own document, as page_state just saw it (its
    // address may have changed in place): never a click on the site.
    let ctx = &SolveCtx {
        document: wall.clone(),
        page_url: ctx.page_url.clone(),
        user_agent: ctx.user_agent.clone(),
        ..*ctx
    };
    let Some((x, y)) = turnstile::checkbox(ctx, challenge)
        .await?
        .and_then(turnstile::checkbox_click_point)
    else {
        return Ok(Checkbox::Gone);
    };
    if !due {
        return Ok(Checkbox::Shown);
    }
    let kind = CaptchaKind::CloudflareChallenge;
    ctx.lease.set_progress(Some(kind), SolveStep::Checkbox);
    ctx.events.emit(
        CaptchaEventName::Solving,
        json!({"type": kind, "method": SolveMethod::Checkbox, "attempt": attempt}),
    );
    match turnstile::checked(ctx, ctx.page.click_at(x, y)).await {
        Ok(()) | Err(PageError::Navigated) => Ok(Checkbox::Clicked),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use browseros_core::PageId;
    use serde_json::Value;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{
        LiveDriver, SOLVE_DEADLINE,
        orchestration_tests::service,
        types::{Attempts, FrameRef, Rect, SolveOutcome},
    };

    #[derive(Clone, Copy)]
    enum Contents {
        Wall,
        Marker,
        Site,
    }

    #[derive(Clone, Copy)]
    struct Screen {
        loader: &'static str,
        url: &'static str,
        contents: Contents,
        clearance: bool,
        /// Cloudflare's interactive checkbox is on screen, in its challenge frame.
        checkbox: bool,
    }

    const WALL: Screen = Screen {
        loader: "original",
        url: "https://fixture.test/shop",
        contents: Contents::Wall,
        clearance: false,
        checkbox: false,
    };
    const ASKING: Screen = Screen {
        checkbox: true,
        ..WALL
    };
    const CLEARED: Screen = Screen {
        loader: "replacement",
        contents: Contents::Site,
        clearance: true,
        ..WALL
    };

    struct Page {
        opened: Instant,
        changes: Vec<(u64, Screen)>,
        cookie_delay: Duration,
        error_on_change: bool,
        /// What the page shows from 1.5 s after the first click on the checkbox.
        after_click: Option<Screen>,
        /// Cloudflare shows its checkbox again this long after the first click.
        reask_after: Option<Duration>,
        /// What the page shows from 1.5 s after the second click.
        after_second_click: Option<Screen>,
        clicks: Mutex<Vec<Instant>>,
        /// The checkbox lookup in Cloudflare's frame never answers.
        lookup_hangs: bool,
        /// The checkbox lookup fails the way a frame Cloudflare is reloading does.
        lookup_fails: bool,
        /// How long the checkbox lookup in Cloudflare's frame takes.
        lookup_delay: Duration,
    }

    impl Page {
        fn new(changes: Vec<(u64, Screen)>) -> Self {
            Self {
                opened: Instant::now(),
                changes,
                cookie_delay: Duration::ZERO,
                error_on_change: false,
                after_click: None,
                reask_after: None,
                after_second_click: None,
                clicks: Mutex::new(vec![]),
                lookup_hangs: false,
                lookup_fails: false,
                lookup_delay: Duration::ZERO,
            }
        }
        fn clicks(&self) -> usize {
            self.clicks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len()
        }
        fn current(&self) -> Screen {
            let clicks = self
                .clicks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let (Some(screen), Some(second)) = (self.after_second_click, clicks.get(1))
                && second.elapsed() >= Duration::from_millis(1500)
            {
                return screen;
            }
            if let (Some(after), Some(first)) = (self.reask_after, clicks.first())
                && first.elapsed() >= after
            {
                return ASKING;
            }
            if let (Some(screen), Some(first)) = (self.after_click, clicks.first())
                && first.elapsed() >= Duration::from_millis(1500)
            {
                return screen;
            }
            self.changes
                .iter()
                .rev()
                .find(|(ms, _)| self.opened.elapsed() >= Duration::from_millis(*ms))
                .map_or(WALL, |(_, screen)| *screen)
        }
        async fn solve(&self) -> anyhow::Result<SolveOutcome> {
            service()
                .solve_with(
                    self,
                    PageId(42),
                    CancellationToken::new(),
                    false,
                    Instant::now() + SOLVE_DEADLINE,
                    &LiveDriver,
                )
                .await
                .map_err(|error| anyhow::anyhow!("{error:?}"))
        }
    }

    impl CaptchaPage for Page {
        async fn eval_main(&self, _: &str) -> Result<Value, PageError> {
            Ok(json!({"complete":true}))
        }
        async fn frames(&self) -> Result<Vec<FrameRef>, PageError> {
            Ok(if self.current().checkbox {
                vec![FrameRef {
                    frame_id: "cf".into(),
                    url: "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile/if/ov2/av0/rcv/id/0x4AAAAAAA/light/normal".into(),
                    rect: Some(Rect { x: 200.0, y: 300.0, width: 300.0, height: 65.0 }),
                }]
            } else {
                vec![]
            })
        }
        async fn eval_in_frame(&self, _: &FrameRef, _: &str) -> Result<Value, PageError> {
            Ok(json!({}))
        }
        async fn scan_dom(
            &self,
            frame: Option<&FrameRef>,
            function: &str,
        ) -> Result<Value, PageError> {
            if frame.is_some() {
                return Ok(
                    json!({"widgets":[], "frames":[], "expired":false, "complete":true, "top":false}),
                );
            }
            let current = self.current();
            if function.contains("captcha:cloudflare-wall") {
                return Ok(json!(matches!(current.contents, Contents::Wall)));
            }
            let widgets = match current.contents {
                Contents::Site => vec![],
                Contents::Wall | Contents::Marker => vec![json!({
                    "kind":"cloudflare_challenge", "state":"active", "marker":matches!(current.contents, Contents::Marker),
                    "invisible":false, "enterprise":false,
                })],
            };
            Ok(
                json!({"widgets":widgets, "frames":[], "expired":false, "complete":true, "top":true, "url":current.url}),
            )
        }
        async fn document(&self) -> Result<DocumentId, PageError> {
            let current = self.current();
            Ok(DocumentId {
                loader_id: current.loader.into(),
                url: current.url.into(),
            })
        }
        async fn cookie_names(&self, url: &str) -> Result<Vec<String>, PageError> {
            let screen = self.current();
            assert_eq!(url, screen.url);
            time::sleep(self.cookie_delay).await;
            if self.error_on_change && self.current().loader != screen.loader {
                return Err(PageError::Browser("document replaced during read".into()));
            }
            Ok(if screen.clearance {
                vec!["cf_clearance".into()]
            } else {
                vec![]
            })
        }
        async fn click_at(&self, x: f64, y: f64) -> Result<(), PageError> {
            assert!(
                self.current().checkbox,
                "a click with no checkbox on screen"
            );
            assert!(
                (215.0..=245.0).contains(&x) && (317.0..=347.0).contains(&y),
                "click off the checkbox: {x},{y}"
            );
            self.clicks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(Instant::now());
            Ok(())
        }
        async fn query_rect_in_frame(
            &self,
            frame: &FrameRef,
            selector: &str,
        ) -> Result<Option<Rect>, PageError> {
            assert_eq!(
                (frame.frame_id.as_str(), selector),
                ("cf", "input[type=checkbox]")
            );
            if self.lookup_hangs {
                std::future::pending::<()>().await;
            }
            if self.lookup_fails {
                return Err(PageError::Browser("Frame is no longer available".into()));
            }
            time::sleep(self.lookup_delay).await;
            Ok(self.current().checkbox.then_some(Rect {
                x: 222.0,
                y: 324.0,
                width: 16.0,
                height: 16.0,
            }))
        }
        async fn screenshot_clip(&self, _: Rect) -> Result<String, PageError> {
            unreachable!("observing a page needs no screenshot")
        }
    }

    #[tokio::test(start_paused = true)]
    async fn observes_clearance_after_the_site_replaces_the_wall() -> anyhow::Result<()> {
        for contents in [Contents::Site, Contents::Marker] {
            let outcome = Page::new(vec![(
                1250,
                Screen {
                    contents,
                    ..CLEARED
                },
            )])
            .solve()
            .await?;
            assert_eq!(
                (outcome.status, outcome.reason, outcome.method),
                (
                    SolveStatus::Solved,
                    SolveReason::AutoPassed,
                    SolveMethod::AutoPass
                )
            );
            assert_eq!(outcome.kind, Some(CaptchaKind::CloudflareChallenge));
            assert_eq!(outcome.attempts, Attempts::default());
            assert_eq!(outcome.paid_tasks, 0);
            assert!((1250..10_000).contains(&outcome.duration_ms));
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn hands_persistent_and_reloaded_walls_to_a_person_even_with_a_cookie()
    -> anyhow::Result<()> {
        for screen in [
            WALL,
            Screen {
                clearance: true,
                ..WALL
            },
            Screen {
                loader: "fresh-wall",
                clearance: true,
                ..WALL
            },
        ] {
            let outcome = Page::new(vec![(500, screen)]).solve().await?;
            assert_eq!(
                (outcome.status, outcome.reason),
                (SolveStatus::NeedsHuman, SolveReason::ChallengeNotPassed)
            );
            assert_eq!(outcome.paid_tasks, 0);
            assert_eq!(outcome.duration_ms, 10_000);
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn clearance_requires_a_replacement_document_and_its_own_cookie() -> anyhow::Result<()> {
        for screen in [
            Screen {
                clearance: false,
                ..CLEARED
            },
            Screen {
                loader: WALL.loader,
                ..CLEARED
            },
            Screen {
                url: "https://unrelated.test/",
                ..CLEARED
            },
        ] {
            let outcome = Page::new(vec![(500, screen)]).solve().await?;
            assert_eq!(
                (outcome.status, outcome.reason),
                (SolveStatus::Failed, SolveReason::AcceptanceUnconfirmed)
            );
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_wall_that_returns_during_the_cookie_read_still_needs_a_person() -> anyhow::Result<()>
    {
        let mut page = Page::new(vec![
            (500, CLEARED),
            (
                750,
                Screen {
                    loader: "fresh-wall",
                    ..WALL
                },
            ),
        ]);
        page.cookie_delay = Duration::from_millis(400);
        for error_on_change in [false, true] {
            page.opened = Instant::now();
            page.error_on_change = error_on_change;
            let outcome = page.solve().await?;
            assert_eq!(
                (outcome.status, outcome.reason),
                (SolveStatus::NeedsHuman, SolveReason::ChallengeNotPassed)
            );
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_background_marker_alone_stays_unsupported_without_waiting() -> anyhow::Result<()> {
        let outcome = Page::new(vec![(
            0,
            Screen {
                contents: Contents::Marker,
                ..WALL
            },
        )])
        .solve()
        .await?;
        assert_eq!(
            (outcome.status, outcome.reason),
            (SolveStatus::Unsupported, SolveReason::UnsupportedType)
        );
        assert_eq!(outcome.method, SolveMethod::None);
        assert_eq!(outcome.duration_ms, 0);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn clicks_the_checkbox_cloudflare_asks_for_and_passes_once_it_clears()
    -> anyhow::Result<()> {
        let mut page = Page::new(vec![(2000, ASKING)]);
        page.after_click = Some(CLEARED);
        let outcome = page.solve().await?;
        assert_eq!(
            (outcome.status, outcome.reason, outcome.method),
            (
                SolveStatus::Solved,
                SolveReason::CheckboxPassed,
                SolveMethod::Checkbox
            )
        );
        assert_eq!(outcome.kind, Some(CaptchaKind::CloudflareChallenge));
        assert_eq!((page.clicks(), outcome.attempts.checkbox), (1, 1));
        assert_eq!(outcome.paid_tasks, 0);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_wall_that_stays_after_two_clicks_goes_to_a_person() -> anyhow::Result<()> {
        // The checkbox shows at once or a few seconds in: either way it gets its second click.
        for shows in [0, 2000, 9000] {
            let page = Page::new(vec![(shows, ASKING)]);
            let outcome = page.solve().await?;
            assert_eq!(
                (outcome.status, outcome.reason),
                (SolveStatus::NeedsHuman, SolveReason::ChallengeNotPassed)
            );
            assert_eq!(page.clicks(), 2, "checkbox at {shows} ms");
            assert_eq!(outcome.paid_tasks, 0);
            assert!(outcome.duration_ms <= 30_000, "{}", outcome.duration_ms);
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn clicks_the_checkbox_cloudflare_shows_again_after_verifying_a_click()
    -> anyhow::Result<()> {
        // Cloudflare takes the first click, verifies it, then asks again: soon, or past the first
        // 10 s. Each checkbox lookup takes 600 ms, as a real frame read can.
        for (shows, reask) in [(2_000, 3_000), (0, 10_500), (0, 14_000)] {
            let mut page = Page::new(vec![(shows, ASKING)]);
            page.after_click = Some(WALL);
            page.reask_after = Some(Duration::from_millis(reask));
            page.after_second_click = Some(CLEARED);
            page.lookup_delay = Duration::from_millis(600);
            let outcome = page.solve().await?;
            assert_eq!(
                (outcome.status, outcome.reason, page.clicks()),
                (SolveStatus::Solved, SolveReason::CheckboxPassed, 2),
                "checkbox at {shows} ms, again {reask} ms after the first click"
            );
            assert_eq!(outcome.paid_tasks, 0);
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_click_cloudflare_never_answers_goes_to_a_person_on_time() -> anyhow::Result<()> {
        let mut page = Page::new(vec![(0, ASKING)]);
        page.after_click = Some(WALL);
        let outcome = page.solve().await?;
        assert_eq!(
            (outcome.status, outcome.reason, page.clicks()),
            (SolveStatus::NeedsHuman, SolveReason::ChallengeNotPassed, 1)
        );
        assert_eq!(outcome.duration_ms, 16_000);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn clicks_a_wall_whose_address_changed_in_place() -> anyhow::Result<()> {
        // Cloudflare rewrites the wall's address in the same document before it shows its checkbox.
        let moved = Screen {
            url: "https://fixture.test/shop?__cf_chl_rt_tk=token",
            ..WALL
        };
        let mut page = Page::new(vec![
            (1500, moved),
            (
                2000,
                Screen {
                    checkbox: true,
                    ..moved
                },
            ),
        ]);
        page.after_click = Some(CLEARED);
        let outcome = page.solve().await?;
        assert_eq!(
            (outcome.status, outcome.reason, page.clicks()),
            (SolveStatus::Solved, SolveReason::CheckboxPassed, 1)
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_checkbox_lookup_that_hangs_still_hands_off_on_time() -> anyhow::Result<()> {
        let mut page = Page::new(vec![(0, ASKING)]);
        page.lookup_hangs = true;
        let outcome = page.solve().await?;
        assert_eq!(
            (outcome.status, outcome.reason, page.clicks()),
            (SolveStatus::NeedsHuman, SolveReason::ChallengeNotPassed, 0)
        );
        assert_eq!(outcome.duration_ms, 10_000);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_checkbox_lookup_that_fails_keeps_observing_the_wall() -> anyhow::Result<()> {
        // Cloudflare reloads its frame between "Verifying..." and the checkbox, so a lookup can
        // meet a detached frame: the wall still clears by itself, or goes to a person on time.
        for (changes, expected, ms) in [
            (
                vec![(0, ASKING), (3000, CLEARED)],
                (SolveStatus::Solved, SolveReason::AutoPassed),
                3000,
            ),
            (
                vec![(0, ASKING)],
                (SolveStatus::NeedsHuman, SolveReason::ChallengeNotPassed),
                10_000,
            ),
        ] {
            let mut page = Page::new(changes);
            page.lookup_fails = true;
            let outcome = page.solve().await?;
            assert_eq!(
                (outcome.status, outcome.reason, page.clicks()),
                (expected.0, expected.1, 0)
            );
            assert_eq!(outcome.duration_ms, ms);
        }
        Ok(())
    }
}
