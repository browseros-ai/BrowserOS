use std::error::Error;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use browseros_core::{BrowserSession, BrowserSessionHooks, BrowserView, NativeCapabilities};
use neo_trace::ErrorOwner;
use serde_json::{Value, json};
use tokio::sync::{Mutex, Notify};

use super::{BurstFailure, PageInput, TabInput};
use crate::input::input_devices::{InputDevices, InputStep, approach};
use crate::input::keyboard::{Modifier, Modifiers, Platform};
use crate::input::mouse::{ClickOptions, MouseButton, Point};
use crate::op::Op;
use crate::op_scope::OpScope;
use crate::target::CallHeader;
use crate::test_env::{EnvCall, Recording, TestEnv};
use crate::test_support::{
    ProbeAnswer, SCRIPTED_MAIN, SCRIPTED_OOPIF, ScriptedRun, ScriptedTab, TabScript, TestResult,
};
use crate::{ErrorCode, Refusal};

fn popup_env(recording: &Arc<Recording>) -> TestEnv {
    use browseros_core::CdpConnection;

    let browser = BrowserSession::new_with_native(
        Arc::clone(recording) as Arc<dyn CdpConnection>,
        BrowserSessionHooks::default(),
        NativeCapabilities::from_browseros_version(Some("0.54.0.1")),
    );
    TestEnv::over(BrowserView::unbound(browser, None))
}

#[derive(Clone, Copy, Debug)]
enum Pause {
    Probe(usize),
    Yield,
}

struct KeyboardPage {
    pause: Pause,
    probes: AtomicUsize,
    pending: Notify,
    keys: StdMutex<Vec<String>>,
}

fn replay_probe(method: &str, params: &Value) -> bool {
    method == "Runtime.callFunctionOn"
        && params["functionDeclaration"]
            .as_str()
            .is_some_and(|source| source.contains("function allowsInputReplay("))
}

impl TabScript for KeyboardPage {
    fn probe(&self, _frame: &str, request: &Value) -> ProbeAnswer {
        match request["op"].as_str() {
            Some("resolve") => {
                ProbeAnswer::reply(json!({ "kind": "element", "pin": 1, "preview": "<input>" }))
            }
            Some("edit") => ProbeAnswer::reply(json!({ "kind": "value", "value": "done" })),
            _ => ProbeAnswer::unexpected(),
        }
    }

    fn delay(&self, method: &str, params: &Value) -> Duration {
        let pause = if replay_probe(method, params) {
            let probe = self.probes.fetch_add(1, Ordering::Relaxed) + 1;
            matches!(self.pause, Pause::Probe(at) if at == probe)
        } else {
            matches!(self.pause, Pause::Yield)
                && method == "Runtime.evaluate"
                && params["expression"]
                    .as_str()
                    .is_some_and(|js| js.contains("o.yieldInput("))
        };
        if pause {
            self.pending.notify_one();
            return Duration::from_millis(100);
        }
        Duration::ZERO
    }

    fn cdp_reply(&self, method: &str, params: &Value) -> Option<Value> {
        if replay_probe(method, params) {
            return Some(json!({ "result": { "type": "boolean", "value": true } }));
        }
        if method == "Input.dispatchKeyEvent" {
            self.keys
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(format!(
                    "{} {}",
                    params["type"].as_str()?,
                    params["code"].as_str()?
                ));
        }
        None
    }
}

#[tokio::test(start_paused = true)]
async fn takeover_during_a_replay_probe_or_escape_yield_stops_the_next_key() -> TestResult {
    for (name, key, pause, already_sent) in [
        ("keyboard.press", "a", Pause::Probe(1), false),
        ("keyboard.type", "é", Pause::Probe(1), false),
        ("locator.press", "a", Pause::Probe(1), false),
        ("locator.press", "a", Pause::Probe(2), true),
        ("keyboard.press", "Shift+A", Pause::Probe(2), true),
        ("keyboard.press", "Shift", Pause::Probe(2), true),
        ("keyboard.press", "Escape", Pause::Yield, false),
        ("locator.press", "Escape", Pause::Yield, true),
    ] {
        let tab = ScriptedTab::new(KeyboardPage {
            pause,
            probes: AtomicUsize::default(),
            pending: Notify::new(),
            keys: StdMutex::default(),
        });
        let mut run = ScriptedRun::over(&tab).await?;
        run.playwright.enable_replay_protection();
        if matches!(pause, Pause::Yield) {
            run.env.overlay_session = Some(
                run.playwright
                    .browser()
                    .protocol_session(tab.session_for(SCRIPTED_MAIN)),
            );
        }
        let op = Op::from_name(name).ok_or("missing keyboard operation")?;
        let args = match name {
            "locator.press" => {
                json!({ "target": { "$neo": "locator", "page": run.page, "frame": null,
                "chunks": [{ "parts": [{ "name": "css", "body": "input", "source": "input" }] }],
                "display": "locator('input')" }, "strict": "strict", "key": key, "noWaitAfter": true })
            }
            "keyboard.type" => json!({ "page": run.page, "text": key, "delay": 10 }),
            _ => json!({ "page": run.page, "key": key }),
        };
        let press = run.playwright.invoke(&run.env, op, args);
        tokio::pin!(press);
        tokio::select! {
            answer = &mut press => panic!("{name} missed {pause:?}: {answer:?}"),
            () = tab.script().pending.notified() => {}
        }
        assert_eq!(tab.slowed_in_flight(), 1);
        run.env.refuse_rechecks(Some(Refusal {
            owner: ErrorOwner::Host,
            code: "owner_has_control".to_owned(),
            message: "tab is held".to_owned(),
            host_code: None,
        }));
        let refused = press.await.err().ok_or("takeover must stop the press")?;
        assert_eq!(refused.code(), "owner_has_control", "{name} {pause:?}");
        assert_eq!(tab.sent("Input.insertText"), 0, "{name} {pause:?}");
        assert_eq!(
            run.env.calls().contains(&EnvCall::MarkSent),
            already_sent,
            "{name} {pause:?}"
        );
        if key == "Escape" {
            assert_eq!(tab.script().probes.load(Ordering::Relaxed), 0);
        }
        if matches!(key, "Shift" | "Shift+A") {
            run.env.refuse_rechecks(None);
            run.playwright
                .invoke(&run.env, op, json!({ "page": run.page, "key": "Escape" }))
                .await?;
            assert_eq!(
                *tab.script()
                    .keys
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
                [
                    "rawKeyDown ShiftLeft",
                    "keyUp ShiftLeft",
                    "rawKeyDown Escape",
                    "keyUp Escape"
                ]
            );
        } else {
            assert_eq!(tab.sent("Input.dispatchKeyEvent"), 0, "{name} {pause:?}");
        }
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn abort_during_a_replay_probe_withholds_pictures_without_sending_input() -> TestResult {
    let tab = ScriptedTab::new(KeyboardPage {
        pause: Pause::Probe(1),
        probes: AtomicUsize::default(),
        pending: Notify::new(),
        keys: StdMutex::default(),
    });
    let run = ScriptedRun::over(&tab).await?;
    run.playwright.enable_replay_protection();
    let op = Op::from_name("keyboard.press").ok_or("missing keyboard.press")?;
    let press = run
        .playwright
        .invoke(&run.env, op, json!({ "page": run.page, "key": "a" }));
    tokio::pin!(press);
    tokio::select! {
        answer = &mut press => panic!("no replay probe: {answer:?}"),
        () = tab.script().pending.notified() => {}
    }
    run.env.abort("cancelled during target check");
    let aborted = press.await.err().ok_or("abort must stop the press")?;
    assert_eq!(aborted.error_code(), Some(ErrorCode::Aborted));
    assert!(run.playwright.withholds_replay(run.page.tab()));
    assert!(!run.env.calls().contains(&EnvCall::MarkSent));
    assert_eq!(tab.sent("Input.dispatchKeyEvent"), 0);
    Ok(())
}

/// Each recorded input event as `method type`.
fn events(recording: &Recording) -> Vec<String> {
    recording
        .sent()
        .into_iter()
        .map(|(method, params)| format!("{method} {}", params["type"].as_str().unwrap_or("")))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn tests_that_a_burst_stopped_part_way_releases_what_it_pressed_before_the_next_burst()
-> Result<(), Box<dyn Error>> {
    let recording = Arc::new(Recording::default());
    let session = recording.session("tab");
    let tab = Arc::new(Mutex::new(TabInput::new(Platform::Linux)));
    let env = TestEnv::new();
    let op = Op::from_name("locator.click").ok_or("locator.click is an op")?;
    let header = CallHeader {
        api: None,
        timeout_ms: Some(100),
        conformance: false,
        timeout_built_in: false,
    };
    let scope = OpScope::new(&env, op, header);
    let sent = scope.send_effect()?;

    let mut input = PageInput::hold(Arc::clone(&tab), session.clone(), 1.0).await;
    let mut planned = input.plan();
    let devices = &mut planned;
    let shift = Modifiers::default().with(Modifier::Shift);
    let (restore, mut steps) = devices.keyboard.ensure_modifiers(shift)?;
    let held = devices.keyboard.modifiers();
    steps.extend(devices.mouse.click(
        Point { x: 5.0, y: 5.0 },
        ClickOptions {
            delay: Duration::from_secs(1),
            ..ClickOptions::default()
        },
        held,
    ));
    let (_, release) = devices.keyboard.ensure_modifiers(restore)?;
    steps.extend(release);
    let stopped = input.send_planned(&sent, &scope, planned, steps).await;
    assert!(
        matches!(stopped, Err(BurstFailure::Expired)),
        "the op's 100 ms ran out inside the click's 1 s delay"
    );
    assert_eq!(
        events(&recording),
        [
            "Input.dispatchKeyEvent rawKeyDown",
            "Input.dispatchMouseEvent mouseMoved",
            "Input.dispatchMouseEvent mousePressed",
        ]
    );
    drop(input);

    let next = PageInput::hold(tab, session, 1.0).await;
    assert_eq!(
        events(&recording)[3..],
        [
            "Input.dispatchMouseEvent mouseReleased",
            "Input.dispatchKeyEvent keyUp",
        ],
        "the button and Shift are let go before the next holder sends anything"
    );
    assert_eq!(
        next.plan().keyboard.modifiers(),
        Modifiers::default(),
        "and the state already said so"
    );
    Ok(())
}

/// Ruling R24: the private entry types into a box in a cross-site frame on that frame's own
/// session. A burst there that stops after a key-down owes its key-up on that session: on the
/// tab's root session it would hand a key-up, and the key in it, to the page around the frame.
#[tokio::test(start_paused = true)]
async fn tests_that_a_key_owed_by_a_burst_on_a_frames_session_is_let_go_on_that_session()
-> Result<(), Box<dyn Error>> {
    let recording = Arc::new(Recording::default());
    let root = recording.session("tab");
    let frame = recording.session("frame");
    let tab = Arc::new(Mutex::new(TabInput::new(Platform::Linux)));
    let env = popup_env(&recording);
    let op = Op::from_name("locator.click").ok_or("locator.click is an op")?;
    let header = CallHeader {
        api: None,
        timeout_ms: Some(100),
        conformance: false,
        timeout_built_in: false,
    };
    let scope = OpScope::new(&env, op, header);
    let sent = scope.send_effect()?;

    let mut input = PageInput::hold(Arc::clone(&tab), root.clone(), 1.0).await;
    let mut planned = input.plan();
    let steps = planned.keyboard.type_text("7", Duration::from_secs(1));
    let stopped = input
        .send_planned_on(&sent, &scope, planned, steps, &frame)
        .await;
    assert!(
        matches!(stopped, Err(BurstFailure::Expired)),
        "the op's 100 ms ran out inside the key's 1 s delay"
    );
    drop(input);
    // The next holder on the root session flushes what the stopped burst owes first.
    let _next = PageInput::hold(tab, root, 1.0).await;

    let sent: Vec<String> = recording
        .sent_on()
        .into_iter()
        .map(|(method, params, session)| {
            if session.as_deref() == Some("frame") {
                assert_eq!(
                    params["browserosBackgroundPopup"], true,
                    "{method} can open a popup even on a key-up owed by a stopped frame burst"
                );
            }
            let kind = params["type"].as_str().unwrap_or("");
            format!("{method} {kind} on {}", session.unwrap_or_default())
        })
        .collect();
    assert_eq!(
        sent,
        [
            "Input.dispatchKeyEvent keyDown on frame",
            "Input.dispatchKeyEvent keyUp on frame",
        ],
        "the key-up goes out on the frame's session, never on the root session"
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_a_finished_burst_owes_nothing() -> Result<(), Box<dyn Error>> {
    let recording = Arc::new(Recording::default());
    let session = recording.session("tab");
    let tab = Arc::new(Mutex::new(TabInput::new(Platform::Linux)));
    let env = TestEnv::new();
    let op = Op::from_name("locator.click").ok_or("locator.click is an op")?;
    let scope = OpScope::new(&env, op, CallHeader::default());
    let sent = scope.send_effect()?;
    let mut input = PageInput::hold(Arc::clone(&tab), session.clone(), 2.0).await;
    let mut planned = input.plan();
    let modifiers = planned.keyboard.modifiers();
    let steps = planned
        .mouse
        .click(Point { x: 5.0, y: 6.0 }, ClickOptions::default(), modifiers);
    input
        .send_planned(&sent, &scope, planned, steps)
        .await
        .map_err(|failure| format!("{failure:?}"))?;
    drop(input);
    drop(PageInput::hold(tab, session, 2.0).await);
    let sent = recording.sent();
    assert_eq!(sent.len(), 3, "move, press, release, and nothing after");
    assert_eq!(
        (sent[1].1["x"].as_f64(), sent[1].1["y"].as_f64()),
        (Some(10.0), Some(12.0)),
        "positions take the pointer scale"
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_a_button_let_go_is_released_once_before_the_next_holder_sends()
-> Result<(), Box<dyn Error>> {
    let recording = Arc::new(Recording::default());
    let session = recording.session("tab");
    let tab = Arc::new(Mutex::new(TabInput::new(Platform::Linux)));
    let env = TestEnv::new();
    let op = Op::from_name("locator.dragTo").ok_or("locator.dragTo is an op")?;
    let scope = OpScope::new(&env, op, CallHeader::default());
    let sent = scope.send_effect()?;

    // A drag's press, whose release never came: the destination was not found.
    let mut input = PageInput::hold(Arc::clone(&tab), session.clone(), 1.0).await;
    let mut planned = input.plan();
    let modifiers = planned.keyboard.modifiers();
    let mut steps = planned
        .mouse
        .move_to(Point { x: 5.0, y: 5.0 }, 1, modifiers);
    steps.extend(planned.mouse.down(MouseButton::Left, 1, modifiers));
    input
        .send_planned(&sent, &scope, planned, steps)
        .await
        .map_err(|failure| format!("{failure:?}"))?;
    input.let_go(MouseButton::Left);
    input.let_go(MouseButton::Left);
    drop(input);

    let next = PageInput::hold(tab, session, 1.0).await;
    assert_eq!(
        events(&recording),
        [
            "Input.dispatchMouseEvent mouseMoved",
            "Input.dispatchMouseEvent mousePressed",
            "Input.dispatchMouseEvent mouseReleased",
        ],
        "the button went up once, before the next holder sent anything"
    );
    assert!(
        !next.plan().mouse.holds(MouseButton::Left),
        "and the state says it is up"
    );
    Ok(())
}

/// A Shift-click at (5, 5), as a pointer action with `modifiers: ['Shift']` builds it.
fn shift_click(devices: &mut InputDevices) -> Result<Vec<InputStep>, Box<dyn Error>> {
    let shift = Modifiers::default().with(Modifier::Shift);
    let (restore, mut steps) = devices.keyboard.ensure_modifiers(shift)?;
    let held = devices.keyboard.modifiers();
    steps.extend(
        devices
            .mouse
            .click(Point { x: 5.0, y: 5.0 }, ClickOptions::default(), held),
    );
    steps.extend(devices.keyboard.ensure_modifiers(restore)?.1);
    Ok(steps)
}

#[tokio::test]
async fn tests_that_a_burst_held_at_its_approach_repeats_only_the_move_and_owes_only_its_keys()
-> Result<(), Box<dyn Error>> {
    let recording = Arc::new(Recording::default());
    let session = recording.session("tab");
    let tab = Arc::new(Mutex::new(TabInput::new(Platform::Linux)));
    let env = TestEnv::new();
    let op = Op::from_name("locator.click").ok_or("locator.click is an op")?;
    let scope = OpScope::new(&env, op, CallHeader::default());
    let sent = scope.send_effect()?;
    let failed = |failure: BurstFailure| format!("{failure:?}");

    let mut input = PageInput::hold(Arc::clone(&tab), session.clone(), 1.0).await;
    let steps = shift_click(&mut input.plan())?;
    let to_press = approach(&steps).ok_or("a click has an approach")?;
    input
        .send_first(&sent, &scope, steps, to_press)
        .await
        .map_err(failed)?;
    input.repeat_move(&sent, &scope).await.map_err(failed)?;
    drop(input);
    drop(PageInput::hold(Arc::clone(&tab), session.clone(), 1.0).await);
    assert_eq!(
        events(&recording),
        [
            "Input.dispatchKeyEvent rawKeyDown",
            "Input.dispatchMouseEvent mouseMoved",
            "Input.dispatchMouseEvent mouseMoved",
            "Input.dispatchKeyEvent keyUp",
        ],
        "an attempt given up at its approach sent no button, and let Shift go"
    );

    let mut input = PageInput::hold(tab, session, 1.0).await;
    let mut planned = input.plan();
    let steps = shift_click(&mut planned)?;
    let to_press = approach(&steps).ok_or("a click has an approach")?;
    input
        .send_first(&sent, &scope, steps, to_press)
        .await
        .map_err(failed)?;
    input.repeat_move(&sent, &scope).await.map_err(failed)?;
    input.resume(&sent, &scope, planned).await.map_err(failed)?;
    assert_eq!(
        events(&recording).get(4..),
        Some(
            [
                "Input.dispatchKeyEvent rawKeyDown",
                "Input.dispatchMouseEvent mouseMoved",
                "Input.dispatchMouseEvent mouseMoved",
                "Input.dispatchMouseEvent mousePressed",
                "Input.dispatchMouseEvent mouseReleased",
                "Input.dispatchKeyEvent keyUp",
            ]
            .map(str::to_owned)
            .as_slice()
        ),
        "one that reached its frame sends the rest of its burst after the repeated move"
    );
    Ok(())
}

/// A pointer burst into an out-of-process frame (`pointer_action.rs`, `FrameInput`): its mouse
/// events on the frame's session, its modifier keys on the tab's root session, which hands them
/// to the focused frame as upstream's keyboard does. Stopped inside the click's delay, it owes
/// the button's release on the frame's session and Shift's on the root, and the next holder
/// sends both there before anything else.
#[tokio::test(start_paused = true)]
async fn tests_that_a_burst_into_a_frame_sends_its_mouse_there_and_its_keys_on_the_root()
-> Result<(), Box<dyn Error>> {
    let recording = Arc::new(Recording::default());
    let root = recording.session("tab");
    let frame = recording.session("frame");
    let tab = Arc::new(Mutex::new(TabInput::new(Platform::Linux)));
    let env = popup_env(&recording);
    let op = Op::from_name("locator.click").ok_or("locator.click is an op")?;
    let header = CallHeader {
        api: None,
        timeout_ms: Some(100),
        conformance: false,
        timeout_built_in: false,
    };
    let scope = OpScope::new(&env, op, header);
    let sent = scope.send_effect()?;

    let mut input = PageInput::hold(Arc::clone(&tab), root.clone(), 1.0).await;
    let mut planned = input.plan();
    let shift = Modifiers::default().with(Modifier::Shift);
    let (restore, mut steps) = planned.keyboard.ensure_modifiers(shift)?;
    let held = planned.keyboard.modifiers();
    steps.extend(planned.mouse.click(
        Point { x: 5.0, y: 5.0 },
        ClickOptions {
            delay: Duration::from_secs(1),
            ..ClickOptions::default()
        },
        held,
    ));
    steps.extend(planned.keyboard.ensure_modifiers(restore)?.1);
    let stopped = input
        .send_planned_mouse_on(&sent, &scope, planned, steps, &frame)
        .await;
    assert!(
        matches!(stopped, Err(BurstFailure::Expired)),
        "the op's 100 ms ran out inside the click's 1 s delay"
    );
    assert!(input.pressed(), "the press went out before the delay");
    drop(input);
    let _next = PageInput::hold(tab, root, 1.0).await;

    let sent: Vec<String> = recording
        .sent_on()
        .into_iter()
        .map(|(method, params, session)| {
            if session.as_deref() == Some("frame") {
                assert_eq!(
                    params["browserosBackgroundPopup"], true,
                    "{method} can trigger a frame click even when its release was deferred"
                );
            }
            let kind = params["type"].as_str().unwrap_or("");
            format!("{method} {kind} on {}", session.unwrap_or_default())
        })
        .collect();
    assert_eq!(
        sent,
        [
            "Input.dispatchKeyEvent rawKeyDown on tab",
            "Input.dispatchMouseEvent mouseMoved on frame",
            "Input.dispatchMouseEvent mousePressed on frame",
            "Input.dispatchMouseEvent mouseReleased on frame",
            "Input.dispatchKeyEvent keyUp on tab",
        ],
        "each event on its own session, the owed releases too"
    );
    Ok(())
}

/// The adopted tab already has a live cross-site field. Its first raw key
/// must not be sent if the child's endpoint cannot be identified safely.
#[derive(Clone, Copy, Debug)]
enum ChildRead {
    Unreadable,
    Reconnect,
}

struct InputFrames {
    fault: ChildRead,
    reads: AtomicUsize,
    reading_child: Notify,
}

impl TabScript for InputFrames {
    fn probe(&self, _frame: &str, _request: &Value) -> ProbeAnswer {
        ProbeAnswer::unexpected()
    }

    fn oopif(&self) -> bool {
        true
    }

    fn cdp_reply(&self, method: &str, _params: &Value) -> Option<Value> {
        // Supply the frame ancestry read by the browser-level target filter.
        (method == "Target.getTargets").then(|| {
            json!({"targetInfos":[{
                "type":"iframe", "targetId": SCRIPTED_OOPIF, "parentFrameId": SCRIPTED_MAIN,
                "url":"https://pay.a.test/"
            }]})
        })
    }

    fn delay(&self, method: &str, _params: &Value) -> Duration {
        if method == "Page.getFrameTree" && self.reads.fetch_add(1, Ordering::Relaxed) == 1 {
            self.reading_child.notify_one();
            return Duration::from_millis(20);
        }
        Duration::ZERO
    }

    fn cdp_error(&self, method: &str, _params: &Value) -> Option<&'static str> {
        (method == "Page.getFrameTree"
            && self.reads.load(Ordering::Relaxed) > 1
            && matches!(self.fault, ChildRead::Unreadable))
        .then_some("child cannot answer")
    }
}

#[tokio::test(start_paused = true)]
async fn raw_keys_require_live_children_to_be_readable() -> TestResult {
    check_interrupted_input(ChildRead::Unreadable).await
}

#[tokio::test(start_paused = true)]
async fn raw_keys_require_live_children_on_the_original_socket() -> TestResult {
    check_interrupted_input(ChildRead::Reconnect).await
}

async fn check_interrupted_input(fault: ChildRead) -> TestResult {
    let tab = ScriptedTab::new(InputFrames {
        fault,
        reads: AtomicUsize::default(),
        reading_child: Notify::new(),
    });
    let run = ScriptedRun::over(&tab).await?;
    let op = Op::from_name("keyboard.press").ok_or("missing keyboard operation")?;
    let press = run
        .playwright
        .invoke(&run.env, op, json!({"page":run.page, "key":"x"}));
    tokio::pin!(press);
    tokio::select! {
        answer = &mut press => return Err(format!("expected child discovery, got {answer:?}").into()),
        () = tab.script().reading_child.notified() => {}
    }
    if matches!(fault, ChildRead::Reconnect) {
        tab.reconnect();
    }
    let answer = press.await;
    assert_eq!(
        tab.sent("Input.dispatchKeyEvent"),
        0,
        "{fault:?}: an unverified child must not receive a key"
    );
    assert!(
        answer.is_err(),
        "{fault:?}: report failure so the caller can retry"
    );
    if matches!(fault, ChildRead::Reconnect) {
        assert_eq!(
            tab.sent("Emulation.setFocusEmulationEnabled"),
            1,
            "only the original root may acquire focus before discovery loses its socket"
        );
    }
    Ok(())
}
