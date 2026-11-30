/*
 * Playwright v1.64.1 (cfe490d941f992655948eee8fd4fd94e1c4234bf), packages/isomorphic helpers and packages/protocol value
 * serializers, for Neo's QuickJS prelude.
 * Playwright: Copyright (c) Microsoft Corporation. Licensed under the Apache License, Version 2.0.
 * mime: Copyright (c) 2023 Robert Kieffer. Licensed under the MIT License.
 * yaml: Copyright Eemeli Aro. Licensed under the ISC License.
 * Built from crates/neo-sdk/neo-playwright/third_party/playwright,
 * crates/neo-sdk/neo-playwright/third_party/mime and crates/neo-sdk/neo-playwright/third_party/yaml,
 * with crates/neo-sdk/neo-playwright-js/src/prelude, by crates/neo-sdk/neo-playwright-js/scripts/build.ts.
 * Changed by Neo: isomorphic/utilityScriptSerializers.ts and protocol/src/serializers.ts import
 * Neo's Buffer view, which QuickJS lacks; URL, atob and btoa use the realm globals. yaml's
 * log.js is replaced by a stand-in that names no console.
 * Every other upstream module, mime and yaml are built unmodified.
 * Do not edit. Notices: crates/neo-sdk/neo-playwright/THIRD_PARTY_NOTICES.md.
 */
(() => {
  // crates/neo-sdk/neo-playwright-js/src/prelude/generated/ops.ts
  var OPS = {
    "locator.click": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.dblclick": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.hover": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.check": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.uncheck": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.dragTo": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.drop": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.fill": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.press": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.pressSequentially": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.selectOption": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.selectText": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.focus": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.blur": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.setInputFiles": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.dispatchEvent": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.scrollIntoViewIfNeeded": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.textContent": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.innerText": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.innerHTML": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.getAttribute": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.inputValue": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.ref": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.isEnabled": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.isDisabled": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.isEditable": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.isChecked": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.isVisible": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.isHidden": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.count": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.allTextContents": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.allInnerTexts": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.boundingBox": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.waitFor": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.elementHandle": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.elementHandles": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "locator.normalize": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "page.ariaSnapshot": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "locator.ariaSnapshot": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "page.ariaSnapshotJSON": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "locator.ariaSnapshotJSON": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "page.snapshotBaseline": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "page.snapshotPending": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "expect.locator": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "expect.page": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "keyboard.down": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "keyboard.up": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "keyboard.press": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "keyboard.type": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "keyboard.insertText": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "mouse.move": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "mouse.down": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "mouse.up": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "mouse.click": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "mouse.wheel": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.goto": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.reload": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.goBack": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.goForward": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.waitForNavigation": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "page.waitForURL": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "page.waitForLoadState": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "page.title": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "page.content": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "page.setContent": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.addScriptTag": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.addStyleTag": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.emulateMedia": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.requestGC": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.close": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.runBeforeUnload": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.opener": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "page.frames": {
      effect: "read",
      target: "page",
      lifetime: "background"
    },
    "page.evaluate": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "worker.evaluate": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "locator.evaluate": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "page.evalOnSelector": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "locator.evaluateAll": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "page.waitForFunction": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "locator.waitForFunction": {
      effect: "write",
      target: "target",
      lifetime: "operation"
    },
    "page.screenshot": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "page.saveScreenshot": {
      effect: "write",
      target: null,
      lifetime: "operation"
    },
    "page.pdf": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "page.setViewportSize": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.addInitScript": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.exposeBinding": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "bindingCall.resolve": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "webStorage.items": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "webStorage.getItem": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "webStorage.setItem": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "webStorage.removeItem": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "webStorage.clear": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "page.consoleMessages": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "page.pageErrors": {
      effect: "read",
      target: "page",
      lifetime: "operation"
    },
    "context.pages": {
      effect: "read",
      target: null,
      lifetime: "operation"
    },
    "context.newPage": {
      effect: "write",
      target: null,
      lifetime: "operation"
    },
    "context.addInitScript": {
      effect: "write",
      target: null,
      lifetime: "operation"
    },
    "context.exposeBinding": {
      effect: "write",
      target: null,
      lifetime: "operation"
    },
    "disposable.dispose": {
      effect: "write",
      target: null,
      lifetime: "operation"
    },
    "events.listen": {
      effect: "read",
      target: null,
      lifetime: "background"
    },
    "events.next": {
      effect: "read",
      target: null,
      lifetime: "background"
    },
    "events.wait": {
      effect: "read",
      target: null,
      lifetime: "operation"
    },
    "events.interceptFileChooser": {
      effect: "read",
      target: null,
      lifetime: "operation"
    },
    "dialog.accept": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "dialog.dismiss": {
      effect: "write",
      target: "page",
      lifetime: "operation"
    },
    "download.path": {
      effect: "read",
      target: null,
      lifetime: "operation"
    },
    "download.saveAs": {
      effect: "write",
      target: null,
      lifetime: "operation"
    },
    "page.addLocatorHandler": {
      effect: "read",
      target: "target",
      lifetime: "operation"
    },
    "page.removeLocatorHandler": {
      effect: "read",
      target: null,
      lifetime: "operation"
    },
    "page.locatorHandlerTriggered": {
      effect: "read",
      target: null,
      lifetime: "background"
    },
    "page.resolveLocatorHandler": {
      effect: "read",
      target: null,
      lifetime: "operation"
    }
  };

  // crates/neo-sdk/neo-playwright-js/src/prelude/chooser-setup.ts
  var pending = new Set;
  function trackChooserSetup(page, setup) {
    const entry = { page, done: setup };
    pending.add(entry);
    const remove = () => {
      pending.delete(entry);
    };
    setup.then(remove, remove);
  }
  function readyChoosers(op, input) {
    if (OPS[op].effect === "read")
      return null;
    const brand = pageBrand(input);
    if (brand == null)
      return null;
    const tab = typeof brand === "object" && "tab" in brand && typeof brand.tab === "number" ? brand.tab : null;
    const held = [...pending].filter(({ page }) => tab === null || page._tab === null || page._tab === tab).map(({ done }) => done);
    return held.length ? Promise.all(held) : null;
  }
  function pageBrand(input) {
    if ("page" in input && input.page != null)
      return input.page;
    if (!("target" in input))
      return;
    const { target } = input;
    return typeof target === "object" && target !== null && "page" in target ? target.page : undefined;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/cover.ts
  var ON_TOP = `
  On top: `;
  function shapeCovered(error) {
    const cover = Reflect.get(error, "cover");
    if (typeof cover !== "object" || cover === null)
      return;
    const block = Reflect.get(cover, "block");
    if (typeof block === "string" && block !== "")
      error.message = underOnTop(error.message, block);
    const { block: _left, ...kept } = cover;
    Reflect.set(error, "cover", kept);
  }
  function underOnTop(message, lines) {
    const at = message.indexOf(ON_TOP);
    if (at < 0)
      return message;
    const end = message.indexOf(`
`, at + ON_TOP.length);
    return end < 0 ? `${message}
${lines}` : `${message.slice(0, end)}
${lines}${message.slice(end)}`;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/host.ts
  function localTimeout(message) {
    const neo = Reflect.get(globalThis, "__neo");
    if (typeof neo !== "object" || neo === null)
      return null;
    const make = Reflect.get(neo, "timeoutError");
    return typeof make === "function" ? Reflect.apply(make, neo, [message]) : null;
  }
  function host() {
    const neo = Reflect.get(globalThis, "__neo");
    if (typeof neo !== "object" || neo === null)
      throw new Error("The Playwright prelude needs claw-sdk's bootstrap (globalThis.__neo), which was not installed");
    return neo;
  }
  function refuser() {
    const neo = Reflect.get(globalThis, "__neo");
    if (typeof neo !== "object" || neo === null)
      return null;
    const refuse = Reflect.get(neo, "refuse");
    return typeof refuse === "function" ? (api, code, reason) => Reflect.apply(refuse, neo, [api, code, reason]) : null;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/errors.ts
  var FIELDS = [
    "code",
    "diagnosticCode",
    "owner",
    "delivery",
    "retryable",
    "operationId",
    "timeout"
  ];

  class PlaywrightError extends Error {
  }

  class TimeoutError extends PlaywrightError {
    constructor(message) {
      super(message);
      this.name = "TimeoutError";
    }
  }

  class AbortError extends PlaywrightError {
    constructor(message, cause) {
      super(message, { cause });
      this.name = "AbortError";
    }
  }
  function withFields(error, fields) {
    for (const field of FIELDS)
      if (fields[field] !== undefined)
        Reflect.set(error, field, fields[field]);
    return error;
  }
  function readFields(thrown) {
    const fields = {};
    if (typeof thrown !== "object" || thrown === null)
      return fields;
    for (const field of FIELDS) {
      const value = Reflect.get(thrown, field);
      if (value !== undefined)
        Reflect.set(fields, field, value);
    }
    return fields;
  }
  function apiMessage(api, op, message) {
    if (message.startsWith(`${api}: `))
      return message;
    if (op !== api && message.startsWith(`${op}: `))
      return `${api}: ${message.slice(op.length + 2)}`;
    return `${api}: ${message}`;
  }
  function shapeBridgeError(op, api, thrown) {
    const read = readFields(thrown);
    const timedOut = read.timeout === true || thrown instanceof Error && thrown.name === "TimeoutError";
    const assertion = op === "expect.locator" || op === "expect.page";
    const named = assertion ? "Error" : read.code === "aborted" ? "AbortError" : timedOut ? "TimeoutError" : "Error";
    if (thrown instanceof Error) {
      if (!assertion)
        thrown.message = apiMessage(api, op, thrown.message);
      shapeCovered(thrown);
      thrown.name = named;
      return withFields(thrown, { timeout: timedOut });
    }
    const message = typeof thrown === "object" && thrown !== null ? String(Reflect.get(thrown, "message") ?? thrown) : String(thrown);
    const shaped = assertion ? message : apiMessage(api, op, message);
    return withFields(named === "TimeoutError" ? new TimeoutError(shaped) : named === "AbortError" ? new AbortError(shaped, undefined) : new PlaywrightError(shaped), { ...read, timeout: timedOut });
  }
  function withAbortCause(error, signal) {
    if (signal?.aborted && error.name === "AbortError")
      Object.defineProperty(error, "cause", {
        value: signal.reason,
        writable: true,
        configurable: true
      });
    return error;
  }
  function abortedError(api, signal) {
    return withFields(new AbortError(`${api}: The operation was aborted`, signal.reason), {
      code: "aborted",
      owner: "script",
      delivery: "not_sent",
      retryable: true,
      timeout: false
    });
  }
  var REFUSED_ARGUMENTS = {
    code: "invalid_input",
    owner: "script",
    delivery: "not_sent",
    retryable: false,
    timeout: false
  };
  var UNSUPPORTED = {
    code: "unsupported",
    owner: "neo",
    delivery: "not_sent",
    retryable: false,
    timeout: false
  };
  function refusal(api, code, message, fallback, name = "Error") {
    const refuse = refuser();
    if (refuse === null)
      return withFields(name === "TypeError" ? new TypeError(message) : new PlaywrightError(message), fallback);
    const error = refuse(api, code, message);
    error.name = name;
    return withFields(error, { timeout: false });
  }
  function clientError(api, message) {
    return refusal(api, "invalid_input", `${api}: ${message}`, REFUSED_ARGUMENTS);
  }
  function unprefixedClientError(api, message, kind = "Error") {
    return refusal(api, "invalid_input", message, REFUSED_ARGUMENTS, kind);
  }
  function plainError(api, message) {
    return refusal(api, "invalid_input", message, REFUSED_ARGUMENTS);
  }
  function internalError(api, message) {
    return new PlaywrightError(`${api}: ${message}`);
  }
  function waitTimeoutError(api, message) {
    const text = `${api}: ${message}`;
    return withFields(localTimeout(text) ?? new TimeoutError(text), {
      code: "wait_timeout",
      owner: "website",
      delivery: "not_sent",
      retryable: true,
      timeout: true
    });
  }
  function unsupportedError(api, hint) {
    return refusal(api, "method_unavailable", `${api}: ${hint}`, UNSUPPORTED);
  }
  function assertionError(message) {
    return new PlaywrightError(message);
  }
  function answerError(api, thrown) {
    const message = thrown instanceof Error ? thrown.message : String(thrown);
    return new PlaywrightError(`${api}: ${message}`);
  }
  function prefixed(api, error) {
    if (error instanceof Error && !error.message.startsWith(`${api}: `))
      error.message = `${api}: ${error.message}`;
    return error;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/output-policy.ts
  var upstreamSnapshots = Reflect.get(globalThis, "__neo_upstream_snapshots") === true;

  // crates/neo-sdk/neo-playwright-js/src/prelude/publication.ts
  var producers = new Map;
  var acknowledged = new Set;
  var nextPublication = 0;
  function completedPublications(ids) {
    if (!Array.isArray(ids))
      return;
    for (const id of ids) {
      if (typeof id !== "number")
        continue;
      const entry = producers.get(id);
      if (entry)
        entry.ready = true;
      acknowledged.add(id);
    }
  }

  class Publications {
    pending = new Set;
    track(work) {
      let finish;
      const id = ++nextPublication;
      const entry = {
        id,
        ready: false,
        done: new Promise((resolve) => {
          finish = resolve;
        })
      };
      producers.set(id, entry);
      this.pending.add(entry);
      const published = () => {
        this.pending.delete(entry);
        producers.delete(id);
        finish();
      };
      return Promise.resolve().then(() => {
        const receipts = [...acknowledged];
        acknowledged.clear();
        return work(() => {
          entry.ready = true;
        }, { id, acknowledged: receipts });
      }).then((value) => {
        published();
        return value;
      }, (error) => {
        published();
        throw error;
      });
    }
    async publishReady() {
      const ready = [...this.pending].filter((entry) => entry.ready);
      await Promise.all(ready.map((entry) => entry.done));
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/bridge.ts
  function requestInput(call, args) {
    const header = upstreamSnapshots ? { ...call, conformance: true } : call;
    return Object.assign({ call: header, ...args }, { call: header });
  }
  var settle = async () => {};
  function onSettle(step) {
    settle = step;
  }
  async function settled(site) {
    if (site.value !== "")
      await settle().catch(() => {});
  }
  async function invoke(op, site, call, args, signal) {
    try {
      const input = requestInput(call, args);
      const ready = readyChoosers(op, input);
      if (ready)
        await ready;
      countPumps();
      const value = await host().invoke(op, input, {
        signal,
        site: site.value
      });
      const held = pumpsCaughtUp(op);
      if (held)
        await held;
      await settled(site);
      return value;
    } catch (thrown) {
      const held = pumpsCaughtUp(op);
      if (held)
        await held;
      await settled(site);
      throw withAbortCause(shapeBridgeError(op, call.api, thrown), signal);
    }
  }
  async function invokeObserved(op, site, call, args, onResult, signal, apply) {
    try {
      const input = requestInput(call, args);
      const ready = readyChoosers(op, input);
      if (ready)
        await ready;
      countPumps();
      const reply = await host().invoke(op, input, {
        site: site.value,
        observed: true,
        signal,
        onResult: onResult && ((value, observed) => onResult(value, readObservation(observed)))
      });
      const held = pumpsCaughtUp(op);
      if (held)
        await held;
      const value = field(reply, "value");
      const observed = readObservation(field(reply, "observed"));
      apply?.(value, observed);
      await settled(site);
      return { value, observed };
    } catch (thrown) {
      const held = pumpsCaughtUp(op);
      if (held)
        await held;
      await settled(site);
      throw withAbortCause(shapeBridgeError(op, call.api, thrown), signal);
    }
  }
  var PUMP_HOLD_MS = 1000;
  var pumpsNeeded = 0;
  var pumpsDispatched = 0;
  var countingPumps = false;
  var pumpHolds = [];
  function countPumps() {
    if (countingPumps)
      return;
    countingPumps = true;
    host().onReply((envelope) => {
      completedPublications(field(envelope, "completedNavigations"));
      const pumped = field(envelope, "pumped");
      if (typeof pumped === "number" && pumped > pumpsNeeded)
        pumpsNeeded = pumped;
    });
  }
  function pumpDispatched() {
    pumpsDispatched = Math.max(pumpsDispatched, pumpsNeeded);
    for (const hold of pumpHolds.filter((hold) => hold.needed <= pumpsDispatched))
      hold.release();
  }
  function pumpsCaughtUp(op) {
    const needed = pumpsNeeded;
    if (op.startsWith("events.") || pumpsDispatched >= needed)
      return;
    return new Promise((resolve) => {
      let cancel = () => {};
      const release = () => {
        cancel();
        const index = pumpHolds.indexOf(hold);
        if (index >= 0)
          pumpHolds.splice(index, 1);
        resolve();
      };
      const hold = { needed, release };
      pumpHolds.push(hold);
      cancel = startTimer(PUMP_HOLD_MS, release);
    });
  }
  function registerBrand(brand, fromJson) {
    host().brands.register(brand, fromJson);
  }
  function onReply(listener) {
    host().onReply((envelope) => {
      const observed = readObservation(field(envelope, "observed"));
      const result = field(envelope, "ok");
      if (observed && (Array.isArray(field(result, "events")) || typeof field(result, "event") === "string"))
        observed.deferWorkers = true;
      if (observed && field(envelope, "err") !== undefined)
        observed.closes = [];
      listener({
        observed,
        pages: readPageFacts(field(envelope, "pages")),
        defaultPage: readTab(field(envelope, "defaultPage")),
        pickedPage: readTab(field(envelope, "pickedPage")),
        frames: readFrameVersions(field(envelope, "frames"))
      });
    });
  }
  function provide(name, build) {
    host().provide(name, (init) => {
      const page = readTab(field(init, "page"));
      return build({
        page: page ? { $neo: "page", ...page } : null,
        pages: readPageFacts(field(init, "pages")),
        observed: readObservation(field(init, "observed")),
        frames: readFrameVersions(field(init, "frames"))
      });
    });
  }
  function awaitsProviders() {
    return refuser() !== null;
  }
  function field(value, name) {
    return typeof value === "object" && value !== null ? Reflect.get(value, name) : undefined;
  }
  function readTab(value) {
    const tab = field(value, "tab");
    return typeof tab === "number" ? { tab } : null;
  }
  function readObservation(value) {
    const seq = field(value, "seq");
    const events = field(value, "events");
    if (typeof seq !== "number" || !Number.isFinite(seq) || typeof events !== "number" || !Number.isFinite(events))
      return null;
    const result = { seq, events };
    const payloadCurrent = field(value, "payloadCurrent");
    if (typeof payloadCurrent === "boolean")
      result.payloadCurrent = payloadCurrent;
    const closes = field(value, "closes");
    if (Array.isArray(closes)) {
      result.closes = [];
      for (const close of closes) {
        const tab = field(close, "tab");
        const at = field(close, "seq");
        if (typeof tab === "number" && Number.isFinite(tab) && typeof at === "number" && Number.isFinite(at))
          result.closes.push({ tab, seq: at });
      }
    }
    return result;
  }
  function readPageFacts(pages) {
    if (!Array.isArray(pages))
      return [];
    const facts = [];
    for (const page of pages) {
      const tab = field(page, "tab");
      if (typeof tab !== "number")
        continue;
      const fact = { tab };
      const taskId = field(page, "taskId");
      const url = field(page, "url");
      const title = field(page, "title");
      const closed = field(page, "closed");
      const viewport = field(page, "viewportSize");
      if (typeof url === "string")
        fact.url = url;
      if (taskId === null || typeof taskId === "string")
        fact.taskId = taskId;
      if (typeof title === "string")
        fact.title = title;
      if (typeof closed === "boolean")
        fact.closed = closed;
      const width = field(viewport, "width");
      const height = field(viewport, "height");
      if (typeof width === "number" && typeof height === "number")
        fact.viewportSize = { width, height };
      const workers = readWorkers(field(page, "workers"));
      if (workers)
        fact.workers = workers;
      facts.push(fact);
    }
    return facts;
  }
  function readFrameVersions(value) {
    if (!Array.isArray(value))
      return [];
    return value.flatMap((entry) => {
      const tab = field(entry, "tab");
      const version = field(entry, "version");
      return typeof tab === "number" && typeof version === "number" ? [{ tab, version }] : [];
    });
  }
  function readWorkers(value) {
    if (!Array.isArray(value))
      return null;
    const workers = [];
    for (const worker of value) {
      const id = field(worker, "id");
      const url = field(worker, "url");
      if (typeof id === "string" && typeof url === "string")
        workers.push({ id, url });
    }
    return workers;
  }
  function logError(text) {
    const log = Reflect.get(globalThis, "__neo_log");
    if (typeof log === "function")
      Reflect.apply(log, globalThis, ["error", text]);
  }
  function clock() {
    const sleep = Reflect.get(globalThis, "__neo_sleep");
    return typeof sleep === "function" ? (ms) => Promise.resolve(Reflect.apply(sleep, globalThis, [ms])) : null;
  }
  function sleep(api, ms) {
    const after = clock();
    if (!after)
      return Promise.reject(unsupportedError(api, "this runtime has no timers; wait on the page instead"));
    return after(ms).then(() => {
      return;
    });
  }
  function startTimer(ms, fire) {
    const after = clock();
    if (!after)
      return () => {};
    let live = true;
    after(ms).then(() => {
      if (live)
        fire();
    });
    return () => {
      live = false;
    };
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/emitter.ts
  class EventEmitter {
    #registered = new Map;
    #maxListeners = 10;
    #pending = new Map;
    #rejectionHandler;
    _checkEvent(_event) {}
    _listenersChanged(_event, _listening) {}
    addListener(event, listener) {
      return this.#add(event, listener, false, false);
    }
    on(event, listener) {
      return this.#add(event, listener, false, false);
    }
    once(event, listener) {
      return this.#add(event, listener, true, false);
    }
    prependListener(event, listener) {
      return this.#add(event, listener, false, true);
    }
    prependOnceListener(event, listener) {
      return this.#add(event, listener, true, true);
    }
    removeListener(event, listener) {
      const list = this.#registered.get(event);
      if (!list)
        return this;
      const index = list.findLastIndex((entry) => entry.listener === listener);
      if (index === -1)
        return this;
      list.splice(index, 1);
      if (list.length === 0) {
        this.#registered.delete(event);
        this._listenersChanged(event, false);
      }
      return this;
    }
    off(event, listener) {
      return this.removeListener(event, listener);
    }
    removeAllListeners(event, options) {
      const events = event === undefined ? [...this.#registered.keys()] : [event];
      for (const name of events) {
        if (!this.#registered.delete(name))
          continue;
        this._listenersChanged(name, false);
      }
      if (!options)
        return this;
      if (options.behavior === "wait") {
        const errors = [];
        this.#rejectionHandler = (error) => errors.push(error);
        return this.#settled(event).then(() => {
          if (errors.length > 0)
            throw errors[0];
        });
      }
      if (options.behavior === "ignoreErrors")
        this.#rejectionHandler = () => {};
      return Promise.resolve();
    }
    emit(event, ...args) {
      const list = this.#registered.get(event);
      if (!list || list.length === 0)
        return false;
      for (const entry of [...list]) {
        if (entry.once)
          this.removeListener(event, entry.listener);
        let returned;
        try {
          returned = Reflect.apply(entry.listener, this, args);
        } catch (error) {
          Promise.reject(error);
          continue;
        }
        if (returned instanceof Promise)
          this.#track(event, returned);
      }
      return true;
    }
    #track(event, call) {
      let calls = this.#pending.get(event);
      if (!calls) {
        calls = new Set;
        this.#pending.set(event, calls);
      }
      const pending = calls;
      pending.add(call);
      call.catch((error) => {
        const handler = this.#rejectionHandler;
        if (!handler)
          throw error;
        handler(error);
      }).finally(() => {
        pending.delete(call);
        if (pending.size === 0 && this.#pending.get(event) === pending)
          this.#pending.delete(event);
      });
    }
    async#settled(event) {
      const calls = event === undefined ? [...this.#pending.values()].flatMap((pending) => [...pending]) : [...this.#pending.get(event) ?? []];
      await Promise.all(calls);
    }
    listeners(event) {
      return (this.#registered.get(event) ?? []).map((entry) => entry.listener);
    }
    rawListeners(event) {
      return this.listeners(event);
    }
    listenerCount(event) {
      return this.#registered.get(event)?.length ?? 0;
    }
    eventNames() {
      return [...this.#registered.keys()];
    }
    setMaxListeners(count) {
      this.#maxListeners = count;
      return this;
    }
    getMaxListeners() {
      return this.#maxListeners;
    }
    #add(event, listener, once, prepend) {
      this._checkEvent(event);
      const list = this.#registered.get(event) ?? [];
      const first = list.length === 0;
      if (prepend)
        list.unshift({ listener, once });
      else
        list.push({ listener, once });
      this.#registered.set(event, list);
      if (first)
        this._listenersChanged(event, true);
      return this;
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/options.ts
  function pick(source, keys) {
    const picked = {};
    if (!source)
      return picked;
    for (const key of keys)
      if (source[key] !== undefined)
        picked[key] = source[key];
    return picked;
  }
  var handles = new WeakSet;
  function markHandle(object) {
    handles.add(object);
  }
  var inspectCustom = Symbol.for("nodejs.util.inspect.custom");
  function isHandle(value) {
    return typeof value === "object" && value !== null && handles.has(value);
  }
  function selectOption(api, path, item) {
    if (typeof item !== "object" || item === null)
      throw clientError(api, `${path}: expected object, got ${item === null ? "null" : typeof item}`);
    const option = item;
    const picked = {};
    for (const key of ["valueOrLabel", "value", "label"]) {
      const given = option[key];
      if (given === undefined)
        continue;
      if (given instanceof String)
        picked[key] = given.valueOf();
      else if (typeof given === "string")
        picked[key] = given;
      else
        throw clientError(api, `${path}.${key}: expected string, got ${typeof given}`);
    }
    const index = option.index;
    if (index !== undefined) {
      const value = index instanceof Number ? index.valueOf() : typeof index === "number" ? index : null;
      if (value === null)
        throw clientError(api, `${path}.index: expected integer, got ${typeof index}`);
      if (!Number.isInteger(value))
        throw clientError(api, `${path}.index: expected integer, got float ${value}`);
      picked.index = value;
    }
    return picked;
  }
  function selectOptionValues(api, values) {
    if (values === null || values === undefined)
      return { options: [], elements: [] };
    const list = Array.isArray(values) ? values : [values];
    const options = [];
    const elements = [];
    for (const [index, item] of list.entries()) {
      if (item === null)
        throw clientError(api, `options[${index}]: expected object, got null`);
      if (typeof item === "string") {
        options.push({ valueOrLabel: item });
        continue;
      }
      const brand = typeof item === "object" ? Reflect.get(item, "_brand") : undefined;
      if (handles.has(Object(item)) && typeof brand === "object" && brand !== null) {
        elements.push(brand);
        continue;
      }
      options.push(selectOption(api, `options[${index}]`, item));
    }
    return { options, elements };
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/browser.ts
  class Browser extends EventEmitter {
    #context;
    constructor(context) {
      super();
      this.#context = context;
      context._browser = this;
      markHandle(this);
    }
    contexts() {
      return [this.#context];
    }
    version() {
      return "";
    }
    isConnected() {
      return true;
    }
    toJSON() {
      return { version: this.version() };
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/encodings.ts
  var ENCODINGS = new Map([
    ["utf8", "utf8"],
    ["utf-8", "utf8"],
    ["hex", "hex"],
    ["base64", "base64"],
    ["base64url", "base64url"],
    ["latin1", "latin1"],
    ["binary", "latin1"],
    ["ascii", "ascii"],
    ["utf16le", "utf16le"],
    ["utf-16le", "utf16le"],
    ["ucs2", "utf16le"],
    ["ucs-2", "utf16le"]
  ]);
  var BASE64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  var BASE64URL = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
  var BASE64_UNITS = Uint16Array.from(BASE64, (char) => char.charCodeAt(0));
  var BASE64URL_UNITS = Uint16Array.from(BASE64URL, (char) => char.charCodeAt(0));
  var SEXTETS = (() => {
    const table = new Int16Array(128).fill(-1);
    for (let index = 0;index < 64; index++) {
      table[BASE64.charCodeAt(index)] = index;
      table[BASE64URL.charCodeAt(index)] = index;
    }
    return table;
  })();
  var CHUNK = 8192;
  var HEX_DIGITS = "0123456789abcdef";
  function encodingNamed(name) {
    return ENCODINGS.get(name.toLowerCase());
  }

  class TextWriter {
    #units = new Uint16Array(CHUNK);
    #parts = [];
    #filled = 0;
    unit(code) {
      this.#units[this.#filled++] = code;
      if (this.#filled === CHUNK)
        this.#flush();
    }
    units(units) {
      this.#flush();
      if (units.length > 0)
        this.#parts.push(fromUnits(units));
    }
    text() {
      this.#flush();
      return this.#parts.join("");
    }
    #flush() {
      if (this.#filled === 0)
        return;
      this.#parts.push(fromUnits(this.#units.subarray(0, this.#filled)));
      this.#filled = 0;
    }
  }
  function fromUnits(units) {
    return String(Reflect.apply(String.fromCharCode, null, units));
  }
  function utf8Length(text) {
    let length = 0;
    for (let index = 0;index < text.length; index++) {
      const code = text.charCodeAt(index);
      if (code < 128)
        length += 1;
      else if (code < 2048)
        length += 2;
      else if (code >= 55296 && code <= 56319 && isLowSurrogate(text, index + 1)) {
        length += 4;
        index++;
      } else
        length += 3;
    }
    return length;
  }
  function isLowSurrogate(text, index) {
    const code = text.charCodeAt(index);
    return code >= 56320 && code <= 57343;
  }
  function encodeUtf8(text) {
    const out = new Uint8Array(utf8Length(text));
    let at = 0;
    for (let index = 0;index < text.length; index++) {
      let point = text.charCodeAt(index);
      if (point >= 55296 && point <= 56319) {
        if (isLowSurrogate(text, index + 1)) {
          point = 65536 + (point - 55296 << 10) + (text.charCodeAt(index + 1) - 56320);
          index++;
        } else
          point = 65533;
      } else if (point >= 56320 && point <= 57343)
        point = 65533;
      if (point < 128)
        out[at++] = point;
      else if (point < 2048) {
        out[at++] = 192 | point >> 6;
        out[at++] = 128 | point & 63;
      } else if (point < 65536) {
        out[at++] = 224 | point >> 12;
        out[at++] = 128 | point >> 6 & 63;
        out[at++] = 128 | point & 63;
      } else {
        out[at++] = 240 | point >> 18;
        out[at++] = 128 | point >> 12 & 63;
        out[at++] = 128 | point >> 6 & 63;
        out[at++] = 128 | point & 63;
      }
    }
    return out;
  }
  function leadOf(byte) {
    if (byte >= 194 && byte <= 223)
      return { needed: 1, point: byte & 31, lower: 128, upper: 191 };
    if (byte >= 224 && byte <= 239)
      return {
        needed: 2,
        point: byte & 15,
        lower: byte === 224 ? 160 : 128,
        upper: byte === 237 ? 159 : 191
      };
    if (byte >= 240 && byte <= 244)
      return {
        needed: 3,
        point: byte & 7,
        lower: byte === 240 ? 144 : 128,
        upper: byte === 244 ? 143 : 191
      };
    return null;
  }
  function sequenceAt(bytes, index) {
    const lead = leadOf(bytes[index] ?? 0);
    if (lead === null)
      return [65533, index + 1];
    let { point, lower, upper } = lead;
    let next = index + 1;
    for (let seen = 0;seen < lead.needed; seen++) {
      const byte = bytes[next];
      if (byte === undefined || byte < lower || byte > upper)
        return [65533, next];
      point = point << 6 | byte & 63;
      lower = 128;
      upper = 191;
      next++;
    }
    return [point, next];
  }
  function decodeUtf8(bytes) {
    const text = new TextWriter;
    let index = 0;
    while (index < bytes.length) {
      const byte = bytes[index] ?? 0;
      if (byte < 128) {
        text.unit(byte);
        index++;
        continue;
      }
      const [point, next] = sequenceAt(bytes, index);
      index = next;
      if (point < 65536)
        text.unit(point);
      else {
        text.unit(55296 + (point - 65536 >> 10));
        text.unit(56320 + (point - 65536 & 1023));
      }
    }
    return text.text();
  }
  function decodeBase64(text) {
    const out = new Uint8Array(Math.floor(text.length * 3 / 4));
    let length = 0;
    let bits = 0;
    let held = 0;
    for (let index = 0;index < text.length; index++) {
      const code = text.charCodeAt(index);
      if (code === 61)
        break;
      const sextet = code < 128 ? SEXTETS[code] ?? -1 : -1;
      if (sextet < 0)
        continue;
      held = (held << 6 | sextet) & 16777215;
      bits += 6;
      if (bits >= 8) {
        bits -= 8;
        out[length++] = held >> bits & 255;
      }
    }
    return out.subarray(0, length);
  }
  function encodeBase64(bytes, alphabet, pad) {
    const text = new TextWriter;
    const block = new Uint16Array(CHUNK);
    let filled = 0;
    let index = 0;
    for (;index + 2 < bytes.length; index += 3) {
      const n = (bytes[index] ?? 0) << 16 | (bytes[index + 1] ?? 0) << 8 | (bytes[index + 2] ?? 0);
      block[filled] = alphabet[n >> 18 & 63] ?? 0;
      block[filled + 1] = alphabet[n >> 12 & 63] ?? 0;
      block[filled + 2] = alphabet[n >> 6 & 63] ?? 0;
      block[filled + 3] = alphabet[n & 63] ?? 0;
      filled += 4;
      if (filled === CHUNK) {
        text.units(block);
        filled = 0;
      }
    }
    text.units(block.subarray(0, filled));
    const left = bytes.length - index;
    if (left > 0) {
      const n = (bytes[index] ?? 0) << 16 | (bytes[index + 1] ?? 0) << 8;
      text.unit(alphabet[n >> 18 & 63] ?? 0);
      text.unit(alphabet[n >> 12 & 63] ?? 0);
      if (left === 2)
        text.unit(alphabet[n >> 6 & 63] ?? 0);
      else if (pad)
        text.unit(61);
      if (pad)
        text.unit(61);
    }
    return text.text();
  }
  function decodeHex(text) {
    const out = new Uint8Array(text.length >> 1);
    let length = 0;
    for (let index = 0;index + 1 < text.length; index += 2) {
      const pair = text.slice(index, index + 2);
      if (!/^[0-9a-fA-F]{2}$/.test(pair))
        break;
      out[length++] = Number.parseInt(pair, 16);
    }
    return out.subarray(0, length);
  }
  function encode(text, encoding) {
    switch (encoding) {
      case "utf8":
        return encodeUtf8(text);
      case "hex":
        return decodeHex(text);
      case "base64":
      case "base64url":
        return decodeBase64(text);
      case "latin1":
      case "ascii": {
        const out = new Uint8Array(text.length);
        for (let index = 0;index < text.length; index++)
          out[index] = text.charCodeAt(index) & 255;
        return out;
      }
      case "utf16le": {
        const out = new Uint8Array(text.length * 2);
        for (let index = 0;index < text.length; index++) {
          const code = text.charCodeAt(index);
          out[index * 2] = code & 255;
          out[index * 2 + 1] = code >> 8;
        }
        return out;
      }
    }
  }
  function decode(bytes, encoding) {
    switch (encoding) {
      case "utf8":
        return decodeUtf8(bytes);
      case "hex": {
        const text = new TextWriter;
        for (const byte of bytes) {
          text.unit(HEX_DIGITS.charCodeAt(byte >> 4));
          text.unit(HEX_DIGITS.charCodeAt(byte & 15));
        }
        return text.text();
      }
      case "base64":
        return encodeBase64(bytes, BASE64_UNITS, true);
      case "base64url":
        return encodeBase64(bytes, BASE64URL_UNITS, false);
      case "latin1":
      case "ascii": {
        const mask = encoding === "ascii" ? 127 : 255;
        const text = new TextWriter;
        for (const byte of bytes)
          text.unit(byte & mask);
        return text.text();
      }
      case "utf16le": {
        const text = new TextWriter;
        for (let index = 0;index + 1 < bytes.length; index += 2)
          text.unit((bytes[index] ?? 0) | (bytes[index + 1] ?? 0) << 8);
        return text.text();
      }
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/node-errors.ts
  function nodeError(Kind, code, message) {
    const error = new Kind(message);
    Reflect.set(error, "code", code);
    return error;
  }
  function received(value) {
    if (value === null)
      return "Received null";
    if (value === undefined)
      return "Received undefined";
    switch (typeof value) {
      case "function":
        return `Received function ${value.name}`;
      case "object": {
        const named = Reflect.get(value, "constructor");
        return typeof named === "function" ? `Received an instance of ${named.name}` : "Received [Object: null prototype] {}";
      }
      case "number":
        return `Received type number (${Object.is(value, -0) ? "-0" : String(value)})`;
      case "bigint":
        return `Received type bigint (${value}n)`;
      case "string": {
        const shown = value.length > 28 ? `${value.slice(0, 25)}...` : value;
        return shown.includes("'") ? `Received type string (${JSON.stringify(shown)})` : `Received type string ('${shown}')`;
      }
      default:
        return `Received type ${typeof value} (${String(value)})`;
    }
  }
  function outOfRange(name, range, value) {
    const shown = Number.isInteger(value) && Math.abs(value) > 2 ** 32 ? withSeparators(String(value)) : Object.is(value, -0) ? "-0" : String(value);
    return nodeError(RangeError, "ERR_OUT_OF_RANGE", `The value of "${name}" is out of range. It must be ${range}. Received ${shown}`);
  }
  function withSeparators(digits) {
    let grouped = "";
    let end = digits.length;
    const start = digits.startsWith("-") ? 1 : 0;
    for (;end >= start + 4; end -= 3)
      grouped = `_${digits.slice(end - 3, end)}${grouped}`;
    return `${digits.slice(0, end)}${grouped}`;
  }
  function invalidValue(value) {
    let shown = inspected(value);
    if (shown.length > 128)
      shown = `${shown.slice(0, 128)}...`;
    return nodeError(TypeError, "ERR_INVALID_ARG_VALUE", `The argument 'value' is invalid. Received ${shown}`);
  }
  var ESCAPES = new Map([
    [8, "\\b"],
    [9, "\\t"],
    [10, "\\n"],
    [12, "\\f"],
    [13, "\\r"],
    [92, "\\\\"]
  ]);
  function inspected(value) {
    if (typeof value !== "string") {
      const kind = Reflect.get(Object(value), "constructor");
      const name = typeof kind === "function" ? kind.name : "Object";
      return name === "Buffer" ? "<Buffer >" : `${name}(0) []`;
    }
    const quote = !value.includes("'") ? "'" : !value.includes('"') ? '"' : !value.includes("`") && !value.includes("${") ? "`" : "'";
    const source = value.slice(0, 129);
    let text = "";
    for (let index = 0;index < source.length; index++) {
      const code = source.charCodeAt(index);
      const pair = code >= 55296 && code <= 56319 && (source.charCodeAt(index + 1) & 64512) === 56320;
      if (pair) {
        text += source.slice(index, index + 2);
        index++;
      } else if (code === 39 && quote === "'")
        text += "\\'";
      else if (ESCAPES.has(code))
        text += ESCAPES.get(code);
      else if (code < 32 || code >= 127 && code < 160)
        text += `\\x${code.toString(16).toUpperCase().padStart(2, "0")}`;
      else if (code >= 55296 && code <= 57343)
        text += `\\u${code.toString(16)}`;
      else
        text += source[index];
    }
    return `${quote}${text}${quote}`;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/buffer.ts
  var MAX_LENGTH = Number.MAX_SAFE_INTEGER;
  function encodingOf(name) {
    const encoding = encodingNamed(String(name));
    if (encoding === undefined)
      throw nodeError(TypeError, "ERR_UNKNOWN_ENCODING", `Unknown encoding: ${String(name)}`);
    return encoding;
  }
  function fillEncoding(name) {
    if (name === undefined || name === null || name === "")
      return "utf8";
    if (typeof name !== "string")
      throw nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `The "encoding" argument must be of type string. ${received(name)}`);
    return encodingOf(name);
  }
  function fillBound(value, name, max) {
    if (typeof value !== "number")
      throw nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `The "${name}" argument must be of type number. ${received(value)}`);
    if (!Number.isInteger(value))
      throw outOfRange(name, "an integer", value);
    if (value < 0 || value > max)
      throw outOfRange(name, `>= 0 && <= ${max}`, value);
    return value;
  }
  function searchStart(length, offset, size, forward) {
    if (offset < 0) {
      if (offset + length >= 0)
        return length + offset;
      return forward || size === 0 ? 0 : -1;
    }
    if (offset + size <= length)
      return offset;
    if (size === 0)
      return length;
    return forward ? -1 : length - 1;
  }
  function search(haystack, length, needle, offset, end, forward, wide) {
    const size = needle.length;
    let start = searchStart(length, offset, size, forward);
    let stop = Math.min(Math.max(end, 0), length);
    if (wide)
      stop -= stop % 2;
    if (size === 0)
      return Math.min(start, stop);
    if (length === 0 || start < 0)
      return -1;
    if (start >= stop) {
      if (forward || stop === 0)
        return -1;
      start = stop - 1;
    }
    if (forward && size + start > stop || size > stop)
      return -1;
    if (wide && (stop < 2 || size < 2))
      return -1;
    const step = wide ? 2 : 1;
    const span = size - size % step;
    const last = Math.floor(stop / step) - span / step;
    const first = Math.floor(start / step);
    const matches = (unit) => {
      for (let index = 0;index < span; index++)
        if (haystack[unit * step + index] !== needle[index])
          return false;
      return true;
    };
    if (forward) {
      for (let unit = first;unit <= last; unit++)
        if (matches(unit))
          return unit * step;
    } else
      for (let unit = Math.min(first, last);unit >= 0; unit--)
        if (matches(unit))
          return unit * step;
    return -1;
  }
  function stringBytes(text, encoding) {
    return typeof encoding === "string" && encoding.length > 0 ? encode(text, encodingOf(encoding)) : encode(text, "utf8");
  }
  function isArrayBuffer(value) {
    return value instanceof ArrayBuffer || typeof SharedArrayBuffer === "function" && value instanceof SharedArrayBuffer;
  }
  var FROM_TYPES = "The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array or an Array-like Object.";

  class Buffer extends Uint8Array {
    constructor(...args) {
      const [value, encoding] = args;
      const form = typeof value === "string" ? [stringBytes(value, encoding)] : args;
      super(...form);
    }
    static from(value, encodingOrOffset, length) {
      if (typeof value === "string")
        return Buffer.#copy(stringBytes(value, encodingOrOffset));
      if (typeof value === "object" && value !== null) {
        if (isArrayBuffer(value))
          return Buffer.#view(value, encodingOrOffset, length);
        const unwrap = Reflect.get(value, "valueOf");
        const primitive = typeof unwrap === "function" ? Reflect.apply(unwrap, value, []) : undefined;
        if (primitive !== null && primitive !== undefined && primitive !== value && (typeof primitive === "string" || typeof primitive === "object"))
          return Buffer.from(primitive, encodingOrOffset, length);
        const count = Reflect.get(value, "length");
        if (count !== undefined || isArrayBuffer(Reflect.get(value, "buffer")))
          return typeof count === "number" ? Buffer.#arrayLike(value, count) : new Buffer(0);
        const data = Reflect.get(value, "data");
        if (Reflect.get(value, "type") === "Buffer" && Array.isArray(data))
          return Buffer.#arrayLike(data, data.length);
        const toPrimitive = Reflect.get(value, Symbol.toPrimitive);
        if (typeof toPrimitive === "function") {
          const text = Reflect.apply(toPrimitive, value, ["string"]);
          if (typeof text === "string")
            return Buffer.#copy(stringBytes(text, encodingOrOffset));
        }
      }
      throw nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `${FROM_TYPES} ${received(value)}`);
    }
    static alloc(size, fill, encoding) {
      if (typeof size !== "number")
        throw nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `The "size" argument must be of type number. ${received(size)}`);
      if (!(size >= 0 && size <= MAX_LENGTH))
        throw outOfRange("size", `>= 0 && <= ${MAX_LENGTH}`, size);
      const buffer = new Buffer(Math.floor(size));
      if (fill === undefined || fill === 0 || !(size > 0))
        return buffer;
      return buffer.fill(fill, 0, buffer.length, encoding);
    }
    static allocUnsafe(size) {
      return Buffer.alloc(size);
    }
    static isBuffer(value) {
      return value instanceof Buffer;
    }
    static isEncoding(encoding) {
      return typeof encoding === "string" && encodingNamed(encoding) !== undefined;
    }
    static byteLength(value, encoding) {
      if (typeof value === "string")
        return stringBytes(value, encoding).length;
      if (ArrayBuffer.isView(value) || isArrayBuffer(value))
        return value.byteLength;
      throw nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `The "string" argument must be of type string or an instance of Buffer or ArrayBuffer. ${received(value)}`);
    }
    static concat(list, totalLength) {
      if (!Array.isArray(list))
        throw nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `The "list" argument must be an instance of Array. ${received(list)}`);
      const parts = list.map((part, index) => {
        if (part instanceof Uint8Array)
          return part;
        throw nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `The "list[${index}]" argument must be an instance of Buffer or Uint8Array. ${received(part)}`);
      });
      const size = totalLength === undefined ? parts.reduce((sum, part) => sum + part.length, 0) : Number(totalLength);
      const out = Buffer.alloc(size);
      let at = 0;
      for (const part of parts) {
        if (at >= out.length)
          break;
        out.set(part.subarray(0, out.length - at), at);
        at += part.length;
      }
      return out;
    }
    toString(encoding, start, end) {
      const length = this.length;
      let from = Number(start ?? 0);
      if (!(from > 0))
        from = 0;
      else if (from >= length)
        return "";
      else
        from = Math.trunc(from);
      let to = end === undefined ? length : Number(end);
      to = to > length ? length : Math.trunc(to) || 0;
      if (to <= from)
        return "";
      const bytes = this.subarray(from, to);
      return encoding === undefined ? decode(bytes, "utf8") : decode(bytes, encodingOf(encoding));
    }
    fill(value, offset, end, encoding) {
      let [from, to, named] = [offset, end, encoding];
      if (typeof value === "string") {
        if (from === undefined || typeof from === "string")
          [from, to, named] = [0, this.length, from];
        else if (typeof to === "string")
          [to, named] = [this.length, to];
      }
      const text = typeof value === "string" ? fillEncoding(named) : undefined;
      let start = 0;
      let stop = this.length;
      if (from !== undefined) {
        start = fillBound(from, "offset", MAX_LENGTH);
        stop = to === undefined ? this.length : fillBound(to, "end", this.length);
        if (start >= stop)
          return this;
      }
      if (text === undefined || value === "") {
        if (ArrayBuffer.isView(value))
          this.#repeat(new Uint8Array(value.buffer, value.byteOffset, value.byteLength), value, start, stop);
        else
          Reflect.apply(Uint8Array.prototype.fill, this, [
            value === "" ? 0 : value,
            start,
            stop
          ]);
        return this;
      }
      this.#repeat(encode(String(value), text), value, start, stop);
      return this;
    }
    #repeat(pattern, value, start, end) {
      if (pattern.length === 0)
        throw invalidValue(value);
      let filled = Math.min(pattern.length, end - start);
      this.set(pattern.subarray(0, filled), start);
      while (start + filled < end) {
        const copied = Math.min(filled, end - start - filled);
        this.copyWithin(start + filled, start, start + copied);
        filled += copied;
      }
    }
    indexOf(value, byteOffset, end, encoding) {
      return this.#search(value, byteOffset, end, encoding, true);
    }
    lastIndexOf(value, byteOffset, end, encoding) {
      return this.#search(value, byteOffset, end, encoding, false);
    }
    includes(value, byteOffset, end, encoding) {
      return this.#search(value, byteOffset, end, encoding, true) !== -1;
    }
    #search(value, byteOffset, end, encoding, forward) {
      let [offset, stop, named] = [byteOffset, end, encoding];
      if (typeof stop === "string")
        [stop, named] = [this.length, stop];
      else if (stop === undefined)
        stop = this.length;
      if (typeof offset === "string")
        [offset, named] = [undefined, offset];
      let from = Math.min(Math.max(Number(offset), -2147483648), 2147483647);
      if (Number.isNaN(from))
        from = forward ? 0 : this.length;
      const until = Math.trunc(Number(stop)) || 0;
      const at = Math.trunc(from);
      if (typeof value === "number") {
        const byte = Uint8Array.of(value >>> 0 & 255);
        return search(this, this.length, byte, at, until, forward, false);
      }
      const known = named === undefined ? "utf8" : encodingNamed(String(named));
      if (typeof value === "string") {
        const text = known ?? encodingOf(named);
        const wide = text === "utf16le";
        const length = wide ? this.length - this.length % 2 : this.length;
        const needle = encode(value, text);
        return search(this, length, needle, at, until, forward, wide);
      }
      if (value instanceof Uint8Array)
        return search(this, this.length, value, at, until, forward, known === "utf16le");
      throw nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `The "value" argument must be one of type number or string or an instance of Buffer or Uint8Array. ${received(value)}`);
    }
    toLocaleString(encoding, start, end) {
      return this.toString(encoding, start, end);
    }
    equals(other) {
      if (!(other instanceof Uint8Array))
        throw nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `The "otherBuffer" argument must be an instance of Buffer or Uint8Array. ${received(other)}`);
      if (other.length !== this.length)
        return false;
      return this.every((byte, index) => byte === other[index]);
    }
    readUInt8(offset = 0) {
      return this.#readUnsigned(offset, 1, "be");
    }
    readUInt16BE(offset = 0) {
      return this.#readUnsigned(offset, 2, "be");
    }
    readUInt16LE(offset = 0) {
      return this.#readUnsigned(offset, 2, "le");
    }
    readUInt32BE(offset = 0) {
      return this.#readUnsigned(offset, 4, "be");
    }
    readUInt32LE(offset = 0) {
      return this.#readUnsigned(offset, 4, "le");
    }
    readInt32BE(offset = 0) {
      return this.readUInt32BE(offset) | 0;
    }
    #readUnsigned(offset, width, order) {
      if (typeof offset !== "number")
        throw nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `The "offset" argument must be of type number. ${received(offset)}`);
      if (Math.floor(offset) !== offset)
        throw outOfRange("offset", "an integer", offset);
      const last = this.length - width;
      if (last < 0)
        throw nodeError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", "Attempt to access memory outside buffer bounds");
      if (offset < 0 || offset > last)
        throw outOfRange("offset", `>= 0 and <= ${last}`, offset);
      let value = 0;
      for (let index = 0;index < width; index++) {
        const at = order === "be" ? offset + index : offset + width - index - 1;
        value = value * 256 + (this[at] ?? 0);
      }
      return value;
    }
    slice(start, end) {
      return this.subarray(start, end);
    }
    subarray(start, end) {
      const view = super.subarray(start, end);
      return new Buffer(view.buffer, view.byteOffset, view.length);
    }
    static #copy(bytes) {
      const buffer = new Buffer(bytes.length);
      buffer.set(bytes);
      return buffer;
    }
    static #view(memory, offset, length) {
      const start = offset === undefined ? 0 : Number(offset) || 0;
      const room = memory.byteLength - start;
      if (room < 0)
        throw Buffer.#outOfBounds("offset");
      let size = room;
      if (length !== undefined) {
        size = Number(length) > 0 ? Number(length) : 0;
        if (size > room)
          throw Buffer.#outOfBounds("length");
      }
      const view = Reflect.construct(Buffer, [memory, start, size]);
      return view;
    }
    static #outOfBounds(name) {
      return nodeError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", `"${name}" is outside of buffer bounds`);
    }
    static #arrayLike(items, count) {
      const size = Math.max(0, Math.trunc(count) || 0);
      const buffer = new Buffer(size);
      for (let index = 0;index < size; index++)
        buffer[index] = Number(Reflect.get(items, index));
      return buffer;
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/call-site.ts
  class CallSite {
    value;
    constructor(value) {
      this.value = value;
    }
    static internal = new CallSite("");
    static capture() {
      const neo = Reflect.get(globalThis, "__neo");
      if (typeof neo !== "object" || neo === null)
        return CallSite.internal;
      const capture = Reflect.get(neo, "callSite");
      if (typeof capture !== "function")
        return CallSite.internal;
      const value = Reflect.apply(capture, neo, []);
      return typeof value === "string" ? new CallSite(value) : CallSite.internal;
    }
  }
  function captureSite() {
    return CallSite.capture();
  }
  var INTERNAL_SITE = CallSite.internal;

  // crates/neo-sdk/neo-playwright-js/src/prelude/generated/action.ts
  var ACTION_OPTION_KEYS = {
    "locator.click": ["button", "clickCount", "delay", "force", "modifiers", "noWaitAfter", "position", "scroll", "steps", "trial"],
    "locator.dblclick": ["button", "delay", "force", "modifiers", "position", "scroll", "steps", "trial"],
    "locator.hover": ["force", "modifiers", "position", "scroll", "trial"],
    "locator.check": ["force", "position", "scroll", "trial"],
    "locator.uncheck": ["force", "position", "scroll", "trial"],
    "locator.dragTo": ["force", "scroll", "sourcePosition", "targetPosition", "steps", "trial"],
    "locator.fill": ["force"],
    "locator.press": ["delay", "noWaitAfter"],
    "locator.pressSequentially": ["delay"]
  };
  var ACTION_SEND = {
    "locator.click": (site, call, input, signal) => invoke("locator.click", site, call, input, signal),
    "locator.dblclick": (site, call, input, signal) => invoke("locator.dblclick", site, call, input, signal),
    "locator.hover": (site, call, input, signal) => invoke("locator.hover", site, call, input, signal),
    "locator.check": (site, call, input, signal) => invoke("locator.check", site, call, input, signal),
    "locator.uncheck": (site, call, input, signal) => invoke("locator.uncheck", site, call, input, signal),
    "locator.dragTo": (site, call, input, signal) => invoke("locator.dragTo", site, call, input, signal),
    "locator.drop": (site, call, input, signal) => invoke("locator.drop", site, call, input, signal),
    "locator.fill": (site, call, input, signal) => invoke("locator.fill", site, call, input, signal),
    "locator.press": (site, call, input, signal) => invoke("locator.press", site, call, input, signal),
    "locator.pressSequentially": (site, call, input, signal) => invoke("locator.pressSequentially", site, call, input, signal),
    "locator.selectOption": (site, call, input, signal) => invoke("locator.selectOption", site, call, input, signal),
    "locator.selectText": (site, call, input, signal) => invoke("locator.selectText", site, call, input, signal),
    "locator.focus": (site, call, input, signal) => invoke("locator.focus", site, call, input, signal),
    "locator.blur": (site, call, input, signal) => invoke("locator.blur", site, call, input, signal),
    "locator.setInputFiles": (site, call, input, signal) => invoke("locator.setInputFiles", site, call, input, signal),
    "locator.dispatchEvent": (site, call, input, signal) => invoke("locator.dispatchEvent", site, call, input, signal),
    "locator.scrollIntoViewIfNeeded": (site, call, input, signal) => invoke("locator.scrollIntoViewIfNeeded", site, call, input, signal)
  };

  // crates/neo-sdk/neo-playwright-js/src/prelude/generated/read.ts
  var READ_OPTION_KEYS = {};
  var READ_SEND = {
    "locator.textContent": (site, call, input, signal) => invoke("locator.textContent", site, call, input, signal),
    "locator.innerText": (site, call, input, signal) => invoke("locator.innerText", site, call, input, signal),
    "locator.innerHTML": (site, call, input, signal) => invoke("locator.innerHTML", site, call, input, signal),
    "locator.getAttribute": (site, call, input, signal) => invoke("locator.getAttribute", site, call, input, signal),
    "locator.inputValue": (site, call, input, signal) => invoke("locator.inputValue", site, call, input, signal),
    "locator.ref": (site, call, input, signal) => invoke("locator.ref", site, call, input, signal),
    "locator.isEnabled": (site, call, input, signal) => invoke("locator.isEnabled", site, call, input, signal),
    "locator.isDisabled": (site, call, input, signal) => invoke("locator.isDisabled", site, call, input, signal),
    "locator.isEditable": (site, call, input, signal) => invoke("locator.isEditable", site, call, input, signal),
    "locator.isChecked": (site, call, input, signal) => invoke("locator.isChecked", site, call, input, signal),
    "locator.isVisible": (site, call, input, signal) => invoke("locator.isVisible", site, call, input, signal),
    "locator.isHidden": (site, call, input, signal) => invoke("locator.isHidden", site, call, input, signal),
    "locator.count": (site, call, input, signal) => invoke("locator.count", site, call, input, signal),
    "locator.allTextContents": (site, call, input, signal) => invoke("locator.allTextContents", site, call, input, signal),
    "locator.allInnerTexts": (site, call, input, signal) => invoke("locator.allInnerTexts", site, call, input, signal),
    "locator.boundingBox": (site, call, input, signal) => invoke("locator.boundingBox", site, call, input, signal),
    "locator.waitFor": (site, call, input, signal) => invoke("locator.waitFor", site, call, input, signal),
    "locator.elementHandle": (site, call, input, signal) => invoke("locator.elementHandle", site, call, input, signal),
    "locator.elementHandles": (site, call, input, signal) => invoke("locator.elementHandles", site, call, input, signal),
    "locator.normalize": (site, call, input, signal) => invoke("locator.normalize", site, call, input, signal)
  };

  // crates/neo-sdk/neo-playwright-js/src/prelude/generated/snapshot.ts
  var SNAPSHOT_OPTION_KEYS = {};
  var SNAPSHOT_SEND = {
    "page.ariaSnapshot": (site, call, input, signal) => invoke("page.ariaSnapshot", site, call, input, signal),
    "locator.ariaSnapshot": (site, call, input, signal) => invoke("locator.ariaSnapshot", site, call, input, signal),
    "page.ariaSnapshotJSON": (site, call, input, signal) => invoke("page.ariaSnapshotJSON", site, call, input, signal),
    "locator.ariaSnapshotJSON": (site, call, input, signal) => invoke("locator.ariaSnapshotJSON", site, call, input, signal),
    "page.snapshotBaseline": (site, call, input, signal) => invoke("page.snapshotBaseline", site, call, input, signal),
    "page.snapshotPending": (site, call, input, signal) => invoke("page.snapshotPending", site, call, input, signal)
  };

  // crates/neo-sdk/neo-playwright-js/src/prelude/generated/expect.ts
  var EXPECT_OPTION_KEYS = {};
  var EXPECT_SEND = {
    "expect.locator": (site, call, input, signal) => invoke("expect.locator", site, call, input, signal),
    "expect.page": (site, call, input, signal) => invoke("expect.page", site, call, input, signal)
  };

  // crates/neo-sdk/neo-playwright-js/src/prelude/generated/input.ts
  var INPUT_OPTION_KEYS = {
    "keyboard.press": ["delay"],
    "keyboard.type": ["delay"],
    "mouse.move": ["steps"],
    "mouse.down": ["button", "clickCount"],
    "mouse.up": ["button", "clickCount"],
    "mouse.click": ["button", "clickCount", "delay"]
  };
  var INPUT_SEND = {
    "keyboard.down": (site, call, input, signal) => invoke("keyboard.down", site, call, input, signal),
    "keyboard.up": (site, call, input, signal) => invoke("keyboard.up", site, call, input, signal),
    "keyboard.press": (site, call, input, signal) => invoke("keyboard.press", site, call, input, signal),
    "keyboard.type": (site, call, input, signal) => invoke("keyboard.type", site, call, input, signal),
    "keyboard.insertText": (site, call, input, signal) => invoke("keyboard.insertText", site, call, input, signal),
    "mouse.move": (site, call, input, signal) => invoke("mouse.move", site, call, input, signal),
    "mouse.down": (site, call, input, signal) => invoke("mouse.down", site, call, input, signal),
    "mouse.up": (site, call, input, signal) => invoke("mouse.up", site, call, input, signal),
    "mouse.click": (site, call, input, signal) => invoke("mouse.click", site, call, input, signal),
    "mouse.wheel": (site, call, input, signal) => invoke("mouse.wheel", site, call, input, signal)
  };

  // crates/neo-sdk/neo-playwright-js/src/prelude/generated/page.ts
  var PAGE_OPTION_KEYS = {
    "page.screenshot": ["type", "quality", "omitBackground", "fullPage", "clip", "animations", "caret", "style", "scale", "maskColor", "mask"],
    "page.pdf": ["scale", "displayHeaderFooter", "headerTemplate", "footerTemplate", "printBackground", "landscape", "pageRanges", "format", "width", "height", "preferCSSPageSize", "margin", "tagged", "outline"],
    "page.consoleMessages": ["filter"],
    "page.pageErrors": ["filter"]
  };
  var PAGE_SEND = {
    "page.goto": (site, call, input, signal) => invoke("page.goto", site, call, input, signal),
    "page.reload": (site, call, input, signal) => invoke("page.reload", site, call, input, signal),
    "page.goBack": (site, call, input, signal) => invoke("page.goBack", site, call, input, signal),
    "page.goForward": (site, call, input, signal) => invoke("page.goForward", site, call, input, signal),
    "page.waitForNavigation": (site, call, input, signal) => invoke("page.waitForNavigation", site, call, input, signal),
    "page.waitForURL": (site, call, input, signal) => invoke("page.waitForURL", site, call, input, signal),
    "page.waitForLoadState": (site, call, input, signal) => invoke("page.waitForLoadState", site, call, input, signal),
    "page.title": (site, call, input, signal) => invoke("page.title", site, call, input, signal),
    "page.content": (site, call, input, signal) => invoke("page.content", site, call, input, signal),
    "page.setContent": (site, call, input, signal) => invoke("page.setContent", site, call, input, signal),
    "page.addScriptTag": (site, call, input, signal) => invoke("page.addScriptTag", site, call, input, signal),
    "page.addStyleTag": (site, call, input, signal) => invoke("page.addStyleTag", site, call, input, signal),
    "page.emulateMedia": (site, call, input, signal) => invoke("page.emulateMedia", site, call, input, signal),
    "page.requestGC": (site, call, input, signal) => invoke("page.requestGC", site, call, input, signal),
    "page.close": (site, call, input, signal) => invoke("page.close", site, call, input, signal),
    "page.runBeforeUnload": (site, call, input, signal) => invoke("page.runBeforeUnload", site, call, input, signal),
    "page.opener": (site, call, input, signal) => invoke("page.opener", site, call, input, signal),
    "page.frames": (site, call, input, signal) => invoke("page.frames", site, call, input, signal),
    "page.evaluate": (site, call, input, signal) => invoke("page.evaluate", site, call, input, signal),
    "worker.evaluate": (site, call, input, signal) => invoke("worker.evaluate", site, call, input, signal),
    "locator.evaluate": (site, call, input, signal) => invoke("locator.evaluate", site, call, input, signal),
    "page.evalOnSelector": (site, call, input, signal) => invoke("page.evalOnSelector", site, call, input, signal),
    "locator.evaluateAll": (site, call, input, signal) => invoke("locator.evaluateAll", site, call, input, signal),
    "page.waitForFunction": (site, call, input, signal) => invoke("page.waitForFunction", site, call, input, signal),
    "locator.waitForFunction": (site, call, input, signal) => invoke("locator.waitForFunction", site, call, input, signal),
    "page.screenshot": (site, call, input, signal) => invoke("page.screenshot", site, call, input, signal),
    "page.saveScreenshot": (site, call, input, signal) => invoke("page.saveScreenshot", site, call, input, signal),
    "page.pdf": (site, call, input, signal) => invoke("page.pdf", site, call, input, signal),
    "page.setViewportSize": (site, call, input, signal) => invoke("page.setViewportSize", site, call, input, signal),
    "page.addInitScript": (site, call, input, signal) => invoke("page.addInitScript", site, call, input, signal),
    "page.exposeBinding": (site, call, input, signal) => invoke("page.exposeBinding", site, call, input, signal),
    "bindingCall.resolve": (site, call, input, signal) => invoke("bindingCall.resolve", site, call, input, signal),
    "webStorage.items": (site, call, input, signal) => invoke("webStorage.items", site, call, input, signal),
    "webStorage.getItem": (site, call, input, signal) => invoke("webStorage.getItem", site, call, input, signal),
    "webStorage.setItem": (site, call, input, signal) => invoke("webStorage.setItem", site, call, input, signal),
    "webStorage.removeItem": (site, call, input, signal) => invoke("webStorage.removeItem", site, call, input, signal),
    "webStorage.clear": (site, call, input, signal) => invoke("webStorage.clear", site, call, input, signal),
    "page.consoleMessages": (site, call, input, signal) => invoke("page.consoleMessages", site, call, input, signal),
    "page.pageErrors": (site, call, input, signal) => invoke("page.pageErrors", site, call, input, signal)
  };

  // crates/neo-sdk/neo-playwright-js/src/prelude/generated/context.ts
  var CONTEXT_OPTION_KEYS = {};
  var CONTEXT_SEND = {
    "context.pages": (site, call, input, signal) => invoke("context.pages", site, call, input, signal),
    "context.newPage": (site, call, input, signal) => invoke("context.newPage", site, call, input, signal),
    "context.addInitScript": (site, call, input, signal) => invoke("context.addInitScript", site, call, input, signal),
    "context.exposeBinding": (site, call, input, signal) => invoke("context.exposeBinding", site, call, input, signal),
    "disposable.dispose": (site, call, input, signal) => invoke("disposable.dispose", site, call, input, signal)
  };

  // crates/neo-sdk/neo-playwright-js/src/prelude/generated/event.ts
  var EVENT_OPTION_KEYS = {};
  var EVENT_SEND = {
    "events.listen": (site, call, input, signal) => invoke("events.listen", site, call, input, signal),
    "events.next": (site, call, input, signal) => invoke("events.next", site, call, input, signal),
    "events.wait": (site, call, input, signal) => invoke("events.wait", site, call, input, signal),
    "events.interceptFileChooser": (site, call, input, signal) => invoke("events.interceptFileChooser", site, call, input, signal),
    "dialog.accept": (site, call, input, signal) => invoke("dialog.accept", site, call, input, signal),
    "dialog.dismiss": (site, call, input, signal) => invoke("dialog.dismiss", site, call, input, signal),
    "download.path": (site, call, input, signal) => invoke("download.path", site, call, input, signal),
    "download.saveAs": (site, call, input, signal) => invoke("download.saveAs", site, call, input, signal)
  };

  // crates/neo-sdk/neo-playwright-js/src/prelude/generated/locator-handler.ts
  var LOCATOR_HANDLER_OPTION_KEYS = {};
  var LOCATOR_HANDLER_SEND = {
    "page.addLocatorHandler": (site, call, input, signal) => invoke("page.addLocatorHandler", site, call, input, signal),
    "page.removeLocatorHandler": (site, call, input, signal) => invoke("page.removeLocatorHandler", site, call, input, signal),
    "page.locatorHandlerTriggered": (site, call, input, signal) => invoke("page.locatorHandlerTriggered", site, call, input, signal),
    "page.resolveLocatorHandler": (site, call, input, signal) => invoke("page.resolveLocatorHandler", site, call, input, signal)
  };

  // crates/neo-sdk/neo-playwright-js/src/prelude/generated/index.ts
  var OPTION_KEYS = {
    ...ACTION_OPTION_KEYS,
    ...READ_OPTION_KEYS,
    ...SNAPSHOT_OPTION_KEYS,
    ...EXPECT_OPTION_KEYS,
    ...INPUT_OPTION_KEYS,
    ...PAGE_OPTION_KEYS,
    ...CONTEXT_OPTION_KEYS,
    ...EVENT_OPTION_KEYS,
    ...LOCATOR_HANDLER_OPTION_KEYS
  };
  var send = {
    ...ACTION_SEND,
    ...READ_SEND,
    ...SNAPSHOT_SEND,
    ...EXPECT_SEND,
    ...INPUT_SEND,
    ...PAGE_SEND,
    ...CONTEXT_SEND,
    ...EVENT_SEND,
    ...LOCATOR_HANDLER_SEND
  };

  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/utilityScriptSerializers.ts
  var kFunctionBindingPrefix = "__pw_fn_";
  var kBindingsControllerProperty = "__playwright__binding__controller__";
  function isRegExp(obj) {
    try {
      return obj instanceof RegExp || Object.prototype.toString.call(obj) === "[object RegExp]";
    } catch (error) {
      return false;
    }
  }
  function isDate(obj) {
    try {
      return obj instanceof Date || Object.prototype.toString.call(obj) === "[object Date]";
    } catch (error) {
      return false;
    }
  }
  function isURL(obj) {
    try {
      return obj instanceof URL || Object.prototype.toString.call(obj) === "[object URL]";
    } catch (error) {
      return false;
    }
  }
  function isError(obj) {
    try {
      return obj instanceof Error || obj && Object.getPrototypeOf(obj)?.name === "Error";
    } catch (error) {
      return false;
    }
  }
  function isTypedArray(obj, constructor) {
    try {
      return obj instanceof constructor || Object.prototype.toString.call(obj) === `[object ${constructor.name}]`;
    } catch (error) {
      return false;
    }
  }
  function isArrayBuffer2(obj) {
    try {
      return obj instanceof ArrayBuffer || Object.prototype.toString.call(obj) === "[object ArrayBuffer]";
    } catch (error) {
      return false;
    }
  }
  function isMap(obj) {
    try {
      return obj instanceof Map || Object.prototype.toString.call(obj) === "[object Map]";
    } catch (error) {
      return false;
    }
  }
  function isSet(obj) {
    try {
      return obj instanceof Set || Object.prototype.toString.call(obj) === "[object Set]";
    } catch (error) {
      return false;
    }
  }
  var typedArrayConstructors = {
    i8: Int8Array,
    ui8: Uint8Array,
    ui8c: Uint8ClampedArray,
    i16: Int16Array,
    ui16: Uint16Array,
    i32: Int32Array,
    ui32: Uint32Array,
    f32: Float32Array,
    f64: Float64Array,
    bi64: BigInt64Array,
    bui64: BigUint64Array
  };
  function typedArrayToBase64(array) {
    if ("toBase64" in array)
      return array.toBase64();
    const binary = Array.from(new Uint8Array(array.buffer, array.byteOffset, array.byteLength)).map((b) => String.fromCharCode(b)).join("");
    return btoa(binary);
  }
  function base64ToTypedArray(base64, TypedArrayConstructor) {
    const binary = atob(base64);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0;i < binary.length; i++)
      bytes[i] = binary.charCodeAt(i);
    return new TypedArrayConstructor(bytes.buffer);
  }
  function parseEvaluationResultValue(value, handles = [], refs = new Map) {
    if (Object.is(value, undefined))
      return;
    if (typeof value === "object" && value) {
      if ("ref" in value)
        return refs.get(value.ref);
      if ("v" in value) {
        if (value.v === "undefined")
          return;
        if (value.v === "null")
          return null;
        if (value.v === "NaN")
          return NaN;
        if (value.v === "Infinity")
          return Infinity;
        if (value.v === "-Infinity")
          return -Infinity;
        if (value.v === "-0")
          return -0;
        return;
      }
      if ("d" in value) {
        return new Date(value.d);
      }
      if ("u" in value)
        return new URL(value.u);
      if ("bi" in value)
        return BigInt(value.bi);
      if ("e" in value) {
        const error = new Error(value.e.m);
        error.name = value.e.n;
        error.stack = value.e.s;
        return error;
      }
      if ("r" in value)
        return new RegExp(value.r.p, value.r.f);
      if ("a" in value) {
        const result = [];
        refs.set(value.id, result);
        for (const a of value.a)
          result.push(parseEvaluationResultValue(a, handles, refs));
        return result;
      }
      if ("o" in value) {
        const result = {};
        refs.set(value.id, result);
        for (const { k, v } of value.o) {
          if (k === "__proto__")
            continue;
          result[k] = parseEvaluationResultValue(v, handles, refs);
        }
        return result;
      }
      if ("m" in value) {
        const result = new Map;
        refs.set(value.id, result);
        for (const { k, v } of value.m)
          result.set(parseEvaluationResultValue(k, handles, refs), parseEvaluationResultValue(v, handles, refs));
        return result;
      }
      if ("s" in value) {
        const result = new Set;
        refs.set(value.id, result);
        for (const item of value.s)
          result.add(parseEvaluationResultValue(item, handles, refs));
        return result;
      }
      if ("h" in value)
        return handles[value.h];
      if ("fn" in value) {
        const name = value.fn;
        return (...args) => globalThis[kBindingsControllerProperty].callBinding(name, ...args);
      }
      if ("ta" in value)
        return base64ToTypedArray(value.ta.b, typedArrayConstructors[value.ta.k]);
      if ("ab" in value)
        return base64ToTypedArray(value.ab.b, Uint8Array).buffer;
    }
    return value;
  }
  function serializeAsCallArgument(value, handleSerializer, options = {}) {
    return serialize(value, handleSerializer, { visited: new Map, lastId: 0, extendedSerialization: options.extendedSerialization });
  }
  function serialize(value, handleSerializer, visitorInfo) {
    if (value && typeof value === "object") {
      if (typeof globalThis.Window === "function" && value instanceof globalThis.Window)
        return "ref: <Window>";
      if (typeof globalThis.Document === "function" && value instanceof globalThis.Document)
        return "ref: <Document>";
      if (typeof globalThis.Node === "function" && value instanceof globalThis.Node)
        return "ref: <Node>";
    }
    return innerSerialize(value, handleSerializer, visitorInfo);
  }
  function innerSerialize(value, handleSerializer, visitorInfo) {
    const result = handleSerializer(value);
    if ("fallThrough" in result)
      value = result.fallThrough;
    else
      return result;
    if (typeof value === "symbol")
      return { v: "undefined" };
    if (Object.is(value, undefined))
      return { v: "undefined" };
    if (Object.is(value, null))
      return { v: "null" };
    if (Object.is(value, NaN))
      return { v: "NaN" };
    if (Object.is(value, Infinity))
      return { v: "Infinity" };
    if (Object.is(value, -Infinity))
      return { v: "-Infinity" };
    if (Object.is(value, -0))
      return { v: "-0" };
    if (typeof value === "boolean")
      return value;
    if (typeof value === "number")
      return value;
    if (typeof value === "string")
      return value;
    if (typeof value === "bigint")
      return { bi: value.toString() };
    if (isError(value)) {
      let stack;
      if (value.stack?.startsWith(value.name + ": " + value.message)) {
        stack = value.stack;
      } else {
        stack = `${value.name}: ${value.message}
${value.stack}`;
      }
      return { e: { n: value.name, m: value.message, s: stack } };
    }
    if (isDate(value))
      return { d: value.toJSON() };
    if (isURL(value))
      return { u: value.toJSON() };
    if (isRegExp(value))
      return { r: { p: value.source, f: value.flags } };
    for (const [k, ctor] of Object.entries(typedArrayConstructors)) {
      if (isTypedArray(value, ctor))
        return { ta: { b: typedArrayToBase64(value), k } };
    }
    if (isArrayBuffer2(value))
      return { ab: { b: typedArrayToBase64(new Uint8Array(value)) } };
    const id = visitorInfo.visited.get(value);
    if (id)
      return { ref: id };
    if (visitorInfo.extendedSerialization) {
      if (isMap(value)) {
        const m = [];
        const id = ++visitorInfo.lastId;
        visitorInfo.visited.set(value, id);
        const iterator = value.entries();
        const next = new Map().entries().next;
        while (true) {
          const entry = next.call(iterator);
          if (entry.done)
            break;
          m.push({ k: serialize(entry.value[0], handleSerializer, visitorInfo), v: serialize(entry.value[1], handleSerializer, visitorInfo) });
        }
        return { m, id };
      }
      if (isSet(value)) {
        const s = [];
        const id = ++visitorInfo.lastId;
        visitorInfo.visited.set(value, id);
        const iterator = value.values();
        const next = new Set().values().next;
        while (true) {
          const entry = next.call(iterator);
          if (entry.done)
            break;
          s.push(serialize(entry.value, handleSerializer, visitorInfo));
        }
        return { s, id };
      }
    }
    if (Array.isArray(value)) {
      const a = [];
      const id = ++visitorInfo.lastId;
      visitorInfo.visited.set(value, id);
      for (let i = 0;i < value.length; ++i)
        a.push(serialize(value[i], handleSerializer, visitorInfo));
      return { a, id };
    }
    if (typeof value === "object") {
      const o = [];
      const id = ++visitorInfo.lastId;
      visitorInfo.visited.set(value, id);
      for (const name of Object.keys(value)) {
        let item;
        try {
          item = value[name];
        } catch (e) {
          continue;
        }
        if (name === "toJSON" && typeof item === "function")
          o.push({ k: name, v: { o: [], id: 0 } });
        else
          o.push({ k: name, v: serialize(item, handleSerializer, visitorInfo) });
      }
      let jsonWrapper;
      try {
        if (o.length === 0 && value.toJSON && typeof value.toJSON === "function")
          jsonWrapper = { value: value.toJSON() };
      } catch (e) {}
      if (jsonWrapper)
        return innerSerialize(jsonWrapper.value, handleSerializer, visitorInfo);
      return { o, id };
    }
    if (typeof value === "function" && value.name.startsWith(kFunctionBindingPrefix))
      return { fn: value.name };
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/vendored-globals.ts
  var Buffer2 = {
    from: (buffer, byteOffset, length) => new Uint8Array(buffer, byteOffset, length)
  };

  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/protocol/src/serializers.ts
  function parseSerializedValue(value, handles) {
    return innerParseSerializedValue(value, handles, new Map, []);
  }
  function innerParseSerializedValue(value, handles, refs, accessChain) {
    if (value.ref !== undefined)
      return refs.get(value.ref);
    if (value.n !== undefined)
      return value.n;
    if (value.s !== undefined)
      return value.s;
    if (value.b !== undefined)
      return value.b;
    if (value.v !== undefined) {
      if (value.v === "undefined")
        return;
      if (value.v === "null")
        return null;
      if (value.v === "NaN")
        return NaN;
      if (value.v === "Infinity")
        return Infinity;
      if (value.v === "-Infinity")
        return -Infinity;
      if (value.v === "-0")
        return -0;
    }
    if (value.d !== undefined)
      return new Date(value.d);
    if (value.u !== undefined)
      return new URL(value.u);
    if (value.bi !== undefined)
      return BigInt(value.bi);
    if (value.e !== undefined) {
      const error = new Error(value.e.m);
      error.name = value.e.n;
      error.stack = value.e.s;
      return error;
    }
    if (value.r !== undefined)
      return new RegExp(value.r.p, value.r.f);
    if (value.ta !== undefined) {
      const ctor = typedArrayKindToConstructor[value.ta.k];
      return new ctor(value.ta.b.buffer, value.ta.b.byteOffset, value.ta.b.length / ctor.BYTES_PER_ELEMENT);
    }
    if (value.a !== undefined) {
      const result = [];
      refs.set(value.id, result);
      for (let i = 0;i < value.a.length; i++)
        result.push(innerParseSerializedValue(value.a[i], handles, refs, [...accessChain, i]));
      return result;
    }
    if (value.o !== undefined) {
      const result = {};
      refs.set(value.id, result);
      for (const { k, v } of value.o)
        result[k] = innerParseSerializedValue(v, handles, refs, [...accessChain, k]);
      return result;
    }
    if (value.h !== undefined) {
      if (handles === undefined)
        throw new Error("Unexpected handle");
      return handles[value.h];
    }
    if (value.fn !== undefined) {
      const dummy = () => {};
      Object.defineProperty(dummy, "name", { value: value.fn });
      return dummy;
    }
    throw new Error(`Attempting to deserialize unexpected value${accessChainToDisplayString(accessChain)}: ${value}`);
  }
  function serializeValue(value, handleSerializer) {
    return innerSerializeValue(value, handleSerializer, { lastId: 0, visited: new Map }, []);
  }
  function innerSerializeValue(value, handleSerializer, visitorInfo, accessChain) {
    const handle = handleSerializer(value);
    if ("fallThrough" in handle)
      value = handle.fallThrough;
    else
      return handle;
    if (typeof value === "symbol")
      return { v: "undefined" };
    if (Object.is(value, undefined))
      return { v: "undefined" };
    if (Object.is(value, null))
      return { v: "null" };
    if (Object.is(value, NaN))
      return { v: "NaN" };
    if (Object.is(value, Infinity))
      return { v: "Infinity" };
    if (Object.is(value, -Infinity))
      return { v: "-Infinity" };
    if (Object.is(value, -0))
      return { v: "-0" };
    if (typeof value === "boolean")
      return { b: value };
    if (typeof value === "number")
      return { n: value };
    if (typeof value === "string")
      return { s: value };
    if (typeof value === "bigint")
      return { bi: value.toString() };
    if (isError2(value))
      return { e: { n: value.name, m: value.message, s: value.stack || "" } };
    if (isDate2(value))
      return { d: value.toJSON() };
    if (isURL2(value))
      return { u: value.toJSON() };
    if (isRegExp2(value))
      return { r: { p: value.source, f: value.flags } };
    const typedArrayKind = constructorToTypedArrayKind.get(value.constructor);
    if (typedArrayKind)
      return { ta: { b: Buffer2.from(value.buffer, value.byteOffset, value.byteLength), k: typedArrayKind } };
    const id = visitorInfo.visited.get(value);
    if (id)
      return { ref: id };
    if (Array.isArray(value)) {
      const a = [];
      const id = ++visitorInfo.lastId;
      visitorInfo.visited.set(value, id);
      for (let i = 0;i < value.length; ++i)
        a.push(innerSerializeValue(value[i], handleSerializer, visitorInfo, [...accessChain, i]));
      return { a, id };
    }
    if (typeof value === "object") {
      const o = [];
      const id = ++visitorInfo.lastId;
      visitorInfo.visited.set(value, id);
      for (const name of Object.keys(value))
        o.push({ k: name, v: innerSerializeValue(value[name], handleSerializer, visitorInfo, [...accessChain, name]) });
      return { o, id };
    }
    throw new Error(`Attempting to serialize unexpected value${accessChainToDisplayString(accessChain)}: ${value}`);
  }
  function accessChainToDisplayString(accessChain) {
    const chainString = accessChain.map((accessor, i) => {
      if (typeof accessor === "string")
        return i ? `.${accessor}` : accessor;
      return `[${accessor}]`;
    }).join("");
    return chainString.length > 0 ? ` at position "${chainString}"` : "";
  }
  function isRegExp2(obj) {
    return obj instanceof RegExp || Object.prototype.toString.call(obj) === "[object RegExp]";
  }
  function isDate2(obj) {
    return obj instanceof Date || Object.prototype.toString.call(obj) === "[object Date]";
  }
  function isURL2(obj) {
    return obj instanceof URL || Object.prototype.toString.call(obj) === "[object URL]";
  }
  function isError2(obj) {
    const proto = obj ? Object.getPrototypeOf(obj) : null;
    return obj instanceof Error || proto?.name === "Error" || proto && isError2(proto);
  }
  var typedArrayKindToConstructor = {
    i8: Int8Array,
    ui8: Uint8Array,
    ui8c: Uint8ClampedArray,
    i16: Int16Array,
    ui16: Uint16Array,
    i32: Int32Array,
    ui32: Uint32Array,
    f32: Float32Array,
    f64: Float64Array,
    bi64: BigInt64Array,
    bui64: BigUint64Array
  };
  var constructorToTypedArrayKind = new Map(Object.entries(typedArrayKindToConstructor).map(([k, v]) => [v, k]));

  // crates/neo-sdk/neo-playwright/third_party/mime/types/other.ts
  var types = {
    "application/prs.cww": ["cww"],
    "application/prs.xsf+xml": ["xsf"],
    "application/vnd.1000minds.decision-model+xml": ["1km"],
    "application/vnd.3gpp.pic-bw-large": ["plb"],
    "application/vnd.3gpp.pic-bw-small": ["psb"],
    "application/vnd.3gpp.pic-bw-var": ["pvb"],
    "application/vnd.3gpp2.tcap": ["tcap"],
    "application/vnd.3m.post-it-notes": ["pwn"],
    "application/vnd.accpac.simply.aso": ["aso"],
    "application/vnd.accpac.simply.imp": ["imp"],
    "application/vnd.acucobol": ["acu"],
    "application/vnd.acucorp": ["atc", "acutc"],
    "application/vnd.adobe.air-application-installer-package+zip": ["air"],
    "application/vnd.adobe.formscentral.fcdt": ["fcdt"],
    "application/vnd.adobe.fxp": ["fxp", "fxpl"],
    "application/vnd.adobe.xdp+xml": ["xdp"],
    "application/vnd.adobe.xfdf": ["*xfdf"],
    "application/vnd.age": ["age"],
    "application/vnd.ahead.space": ["ahead"],
    "application/vnd.airzip.filesecure.azf": ["azf"],
    "application/vnd.airzip.filesecure.azs": ["azs"],
    "application/vnd.amazon.ebook": ["azw"],
    "application/vnd.americandynamics.acc": ["acc"],
    "application/vnd.amiga.ami": ["ami"],
    "application/vnd.android.package-archive": ["apk"],
    "application/vnd.anser-web-certificate-issue-initiation": ["cii"],
    "application/vnd.anser-web-funds-transfer-initiation": ["fti"],
    "application/vnd.antix.game-component": ["atx"],
    "application/vnd.apple.installer+xml": ["mpkg"],
    "application/vnd.apple.keynote": ["key"],
    "application/vnd.apple.mpegurl": ["m3u8"],
    "application/vnd.apple.numbers": ["numbers"],
    "application/vnd.apple.pages": ["pages"],
    "application/vnd.apple.pkpass": ["pkpass"],
    "application/vnd.aristanetworks.swi": ["swi"],
    "application/vnd.astraea-software.iota": ["iota"],
    "application/vnd.audiograph": ["aep"],
    "application/vnd.autodesk.fbx": ["fbx"],
    "application/vnd.balsamiq.bmml+xml": ["bmml"],
    "application/vnd.blueice.multipass": ["mpm"],
    "application/vnd.bmi": ["bmi"],
    "application/vnd.businessobjects": ["rep"],
    "application/vnd.chemdraw+xml": ["cdxml"],
    "application/vnd.chipnuts.karaoke-mmd": ["mmd"],
    "application/vnd.cinderella": ["cdy"],
    "application/vnd.citationstyles.style+xml": ["csl"],
    "application/vnd.claymore": ["cla"],
    "application/vnd.cloanto.rp9": ["rp9"],
    "application/vnd.clonk.c4group": ["c4g", "c4d", "c4f", "c4p", "c4u"],
    "application/vnd.cluetrust.cartomobile-config": ["c11amc"],
    "application/vnd.cluetrust.cartomobile-config-pkg": ["c11amz"],
    "application/vnd.commonspace": ["csp"],
    "application/vnd.contact.cmsg": ["cdbcmsg"],
    "application/vnd.cosmocaller": ["cmc"],
    "application/vnd.crick.clicker": ["clkx"],
    "application/vnd.crick.clicker.keyboard": ["clkk"],
    "application/vnd.crick.clicker.palette": ["clkp"],
    "application/vnd.crick.clicker.template": ["clkt"],
    "application/vnd.crick.clicker.wordbank": ["clkw"],
    "application/vnd.criticaltools.wbs+xml": ["wbs"],
    "application/vnd.ctc-posml": ["pml"],
    "application/vnd.cups-ppd": ["ppd"],
    "application/vnd.curl.car": ["car"],
    "application/vnd.curl.pcurl": ["pcurl"],
    "application/vnd.dart": ["dart"],
    "application/vnd.data-vision.rdz": ["rdz"],
    "application/vnd.dbf": ["dbf"],
    "application/vnd.dcmp+xml": ["dcmp"],
    "application/vnd.dece.data": ["uvf", "uvvf", "uvd", "uvvd"],
    "application/vnd.dece.ttml+xml": ["uvt", "uvvt"],
    "application/vnd.dece.unspecified": ["uvx", "uvvx"],
    "application/vnd.dece.zip": ["uvz", "uvvz"],
    "application/vnd.denovo.fcselayout-link": ["fe_launch"],
    "application/vnd.dna": ["dna"],
    "application/vnd.dolby.mlp": ["mlp"],
    "application/vnd.dpgraph": ["dpg"],
    "application/vnd.dreamfactory": ["dfac"],
    "application/vnd.ds-keypoint": ["kpxx"],
    "application/vnd.dvb.ait": ["ait"],
    "application/vnd.dvb.service": ["svc"],
    "application/vnd.dynageo": ["geo"],
    "application/vnd.ecowin.chart": ["mag"],
    "application/vnd.enliven": ["nml"],
    "application/vnd.epson.esf": ["esf"],
    "application/vnd.epson.msf": ["msf"],
    "application/vnd.epson.quickanime": ["qam"],
    "application/vnd.epson.salt": ["slt"],
    "application/vnd.epson.ssf": ["ssf"],
    "application/vnd.eszigno3+xml": ["es3", "et3"],
    "application/vnd.ezpix-album": ["ez2"],
    "application/vnd.ezpix-package": ["ez3"],
    "application/vnd.fdf": ["*fdf"],
    "application/vnd.fdsn.mseed": ["mseed"],
    "application/vnd.fdsn.seed": ["seed", "dataless"],
    "application/vnd.flographit": ["gph"],
    "application/vnd.fluxtime.clip": ["ftc"],
    "application/vnd.framemaker": ["fm", "frame", "maker", "book"],
    "application/vnd.frogans.fnc": ["fnc"],
    "application/vnd.frogans.ltf": ["ltf"],
    "application/vnd.fsc.weblaunch": ["fsc"],
    "application/vnd.fujitsu.oasys": ["oas"],
    "application/vnd.fujitsu.oasys2": ["oa2"],
    "application/vnd.fujitsu.oasys3": ["oa3"],
    "application/vnd.fujitsu.oasysgp": ["fg5"],
    "application/vnd.fujitsu.oasysprs": ["bh2"],
    "application/vnd.fujixerox.ddd": ["ddd"],
    "application/vnd.fujixerox.docuworks": ["xdw"],
    "application/vnd.fujixerox.docuworks.binder": ["xbd"],
    "application/vnd.fuzzysheet": ["fzs"],
    "application/vnd.genomatix.tuxedo": ["txd"],
    "application/vnd.geogebra.file": ["ggb"],
    "application/vnd.geogebra.slides": ["ggs"],
    "application/vnd.geogebra.tool": ["ggt"],
    "application/vnd.geometry-explorer": ["gex", "gre"],
    "application/vnd.geonext": ["gxt"],
    "application/vnd.geoplan": ["g2w"],
    "application/vnd.geospace": ["g3w"],
    "application/vnd.gmx": ["gmx"],
    "application/vnd.google-apps.document": ["gdoc"],
    "application/vnd.google-apps.drawing": ["gdraw"],
    "application/vnd.google-apps.form": ["gform"],
    "application/vnd.google-apps.jam": ["gjam"],
    "application/vnd.google-apps.map": ["gmap"],
    "application/vnd.google-apps.presentation": ["gslides"],
    "application/vnd.google-apps.script": ["gscript"],
    "application/vnd.google-apps.site": ["gsite"],
    "application/vnd.google-apps.spreadsheet": ["gsheet"],
    "application/vnd.google-earth.kml+xml": ["kml"],
    "application/vnd.google-earth.kmz": ["kmz"],
    "application/vnd.gov.sk.xmldatacontainer+xml": ["xdcf"],
    "application/vnd.grafeq": ["gqf", "gqs"],
    "application/vnd.groove-account": ["gac"],
    "application/vnd.groove-help": ["ghf"],
    "application/vnd.groove-identity-message": ["gim"],
    "application/vnd.groove-injector": ["grv"],
    "application/vnd.groove-tool-message": ["gtm"],
    "application/vnd.groove-tool-template": ["tpl"],
    "application/vnd.groove-vcard": ["vcg"],
    "application/vnd.hal+xml": ["hal"],
    "application/vnd.handheld-entertainment+xml": ["zmm"],
    "application/vnd.hbci": ["hbci"],
    "application/vnd.hhe.lesson-player": ["les"],
    "application/vnd.hp-hpgl": ["hpgl"],
    "application/vnd.hp-hpid": ["hpid"],
    "application/vnd.hp-hps": ["hps"],
    "application/vnd.hp-jlyt": ["jlt"],
    "application/vnd.hp-pcl": ["pcl"],
    "application/vnd.hp-pclxl": ["pclxl"],
    "application/vnd.hydrostatix.sof-data": ["sfd-hdstx"],
    "application/vnd.ibm.minipay": ["mpy"],
    "application/vnd.ibm.modcap": ["afp", "listafp", "list3820"],
    "application/vnd.ibm.rights-management": ["irm"],
    "application/vnd.ibm.secure-container": ["sc"],
    "application/vnd.iccprofile": ["icc", "icm"],
    "application/vnd.igloader": ["igl"],
    "application/vnd.immervision-ivp": ["ivp"],
    "application/vnd.immervision-ivu": ["ivu"],
    "application/vnd.insors.igm": ["igm"],
    "application/vnd.intercon.formnet": ["xpw", "xpx"],
    "application/vnd.intergeo": ["i2g"],
    "application/vnd.intu.qbo": ["qbo"],
    "application/vnd.intu.qfx": ["qfx"],
    "application/vnd.ipunplugged.rcprofile": ["rcprofile"],
    "application/vnd.irepository.package+xml": ["irp"],
    "application/vnd.is-xpr": ["xpr"],
    "application/vnd.isac.fcs": ["fcs"],
    "application/vnd.jam": ["jam"],
    "application/vnd.jcp.javame.midlet-rms": ["rms"],
    "application/vnd.jisp": ["jisp"],
    "application/vnd.joost.joda-archive": ["joda"],
    "application/vnd.kahootz": ["ktz", "ktr"],
    "application/vnd.kde.karbon": ["karbon"],
    "application/vnd.kde.kchart": ["chrt"],
    "application/vnd.kde.kformula": ["kfo"],
    "application/vnd.kde.kivio": ["flw"],
    "application/vnd.kde.kontour": ["kon"],
    "application/vnd.kde.kpresenter": ["kpr", "kpt"],
    "application/vnd.kde.kspread": ["ksp"],
    "application/vnd.kde.kword": ["kwd", "kwt"],
    "application/vnd.kenameaapp": ["htke"],
    "application/vnd.kidspiration": ["kia"],
    "application/vnd.kinar": ["kne", "knp"],
    "application/vnd.koan": ["skp", "skd", "skt", "skm"],
    "application/vnd.kodak-descriptor": ["sse"],
    "application/vnd.las.las+xml": ["lasxml"],
    "application/vnd.llamagraphics.life-balance.desktop": ["lbd"],
    "application/vnd.llamagraphics.life-balance.exchange+xml": ["lbe"],
    "application/vnd.lotus-1-2-3": ["123"],
    "application/vnd.lotus-approach": ["apr"],
    "application/vnd.lotus-freelance": ["pre"],
    "application/vnd.lotus-notes": ["nsf"],
    "application/vnd.lotus-organizer": ["org"],
    "application/vnd.lotus-screencam": ["scm"],
    "application/vnd.lotus-wordpro": ["lwp"],
    "application/vnd.macports.portpkg": ["portpkg"],
    "application/vnd.mapbox-vector-tile": ["mvt"],
    "application/vnd.mcd": ["mcd"],
    "application/vnd.medcalcdata": ["mc1"],
    "application/vnd.mediastation.cdkey": ["cdkey"],
    "application/vnd.mfer": ["mwf"],
    "application/vnd.mfmp": ["mfm"],
    "application/vnd.micrografx.flo": ["flo"],
    "application/vnd.micrografx.igx": ["igx"],
    "application/vnd.mif": ["mif"],
    "application/vnd.mobius.daf": ["daf"],
    "application/vnd.mobius.dis": ["dis"],
    "application/vnd.mobius.mbk": ["mbk"],
    "application/vnd.mobius.mqy": ["mqy"],
    "application/vnd.mobius.msl": ["msl"],
    "application/vnd.mobius.plc": ["plc"],
    "application/vnd.mobius.txf": ["txf"],
    "application/vnd.mophun.application": ["mpn"],
    "application/vnd.mophun.certificate": ["mpc"],
    "application/vnd.mozilla.xul+xml": ["xul"],
    "application/vnd.ms-artgalry": ["cil"],
    "application/vnd.ms-cab-compressed": ["cab"],
    "application/vnd.ms-excel": ["xls", "xlm", "xla", "xlc", "xlt", "xlw"],
    "application/vnd.ms-excel.addin.macroenabled.12": ["xlam"],
    "application/vnd.ms-excel.sheet.binary.macroenabled.12": ["xlsb"],
    "application/vnd.ms-excel.sheet.macroenabled.12": ["xlsm"],
    "application/vnd.ms-excel.template.macroenabled.12": ["xltm"],
    "application/vnd.ms-fontobject": ["eot"],
    "application/vnd.ms-htmlhelp": ["chm"],
    "application/vnd.ms-ims": ["ims"],
    "application/vnd.ms-lrm": ["lrm"],
    "application/vnd.ms-officetheme": ["thmx"],
    "application/vnd.ms-outlook": ["msg"],
    "application/vnd.ms-pki.seccat": ["cat"],
    "application/vnd.ms-pki.stl": ["*stl"],
    "application/vnd.ms-powerpoint": ["ppt", "pps", "pot"],
    "application/vnd.ms-powerpoint.addin.macroenabled.12": ["ppam"],
    "application/vnd.ms-powerpoint.presentation.macroenabled.12": ["pptm"],
    "application/vnd.ms-powerpoint.slide.macroenabled.12": ["sldm"],
    "application/vnd.ms-powerpoint.slideshow.macroenabled.12": ["ppsm"],
    "application/vnd.ms-powerpoint.template.macroenabled.12": ["potm"],
    "application/vnd.ms-project": ["*mpp", "mpt"],
    "application/vnd.ms-visio.viewer": ["vdx"],
    "application/vnd.ms-word.document.macroenabled.12": ["docm"],
    "application/vnd.ms-word.template.macroenabled.12": ["dotm"],
    "application/vnd.ms-works": ["wps", "wks", "wcm", "wdb"],
    "application/vnd.ms-wpl": ["wpl"],
    "application/vnd.ms-xpsdocument": ["xps"],
    "application/vnd.mseq": ["mseq"],
    "application/vnd.musician": ["mus"],
    "application/vnd.muvee.style": ["msty"],
    "application/vnd.mynfc": ["taglet"],
    "application/vnd.nato.bindingdataobject+xml": ["bdo"],
    "application/vnd.neurolanguage.nlu": ["nlu"],
    "application/vnd.nitf": ["ntf", "nitf"],
    "application/vnd.noblenet-directory": ["nnd"],
    "application/vnd.noblenet-sealer": ["nns"],
    "application/vnd.noblenet-web": ["nnw"],
    "application/vnd.nokia.n-gage.ac+xml": ["*ac"],
    "application/vnd.nokia.n-gage.data": ["ngdat"],
    "application/vnd.nokia.n-gage.symbian.install": ["n-gage"],
    "application/vnd.nokia.radio-preset": ["rpst"],
    "application/vnd.nokia.radio-presets": ["rpss"],
    "application/vnd.novadigm.edm": ["edm"],
    "application/vnd.novadigm.edx": ["edx"],
    "application/vnd.novadigm.ext": ["ext"],
    "application/vnd.oasis.opendocument.chart": ["odc"],
    "application/vnd.oasis.opendocument.chart-template": ["otc"],
    "application/vnd.oasis.opendocument.database": ["odb"],
    "application/vnd.oasis.opendocument.formula": ["odf"],
    "application/vnd.oasis.opendocument.formula-template": ["odft"],
    "application/vnd.oasis.opendocument.graphics": ["odg"],
    "application/vnd.oasis.opendocument.graphics-template": ["otg"],
    "application/vnd.oasis.opendocument.image": ["odi"],
    "application/vnd.oasis.opendocument.image-template": ["oti"],
    "application/vnd.oasis.opendocument.presentation": ["odp"],
    "application/vnd.oasis.opendocument.presentation-template": ["otp"],
    "application/vnd.oasis.opendocument.spreadsheet": ["ods"],
    "application/vnd.oasis.opendocument.spreadsheet-template": ["ots"],
    "application/vnd.oasis.opendocument.text": ["odt"],
    "application/vnd.oasis.opendocument.text-master": ["odm"],
    "application/vnd.oasis.opendocument.text-template": ["ott"],
    "application/vnd.oasis.opendocument.text-web": ["oth"],
    "application/vnd.olpc-sugar": ["xo"],
    "application/vnd.oma.dd2+xml": ["dd2"],
    "application/vnd.openblox.game+xml": ["obgx"],
    "application/vnd.openofficeorg.extension": ["oxt"],
    "application/vnd.openstreetmap.data+xml": ["osm"],
    "application/vnd.openxmlformats-officedocument.presentationml.presentation": [
      "pptx"
    ],
    "application/vnd.openxmlformats-officedocument.presentationml.slide": [
      "sldx"
    ],
    "application/vnd.openxmlformats-officedocument.presentationml.slideshow": [
      "ppsx"
    ],
    "application/vnd.openxmlformats-officedocument.presentationml.template": [
      "potx"
    ],
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet": ["xlsx"],
    "application/vnd.openxmlformats-officedocument.spreadsheetml.template": [
      "xltx"
    ],
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document": [
      "docx"
    ],
    "application/vnd.openxmlformats-officedocument.wordprocessingml.template": [
      "dotx"
    ],
    "application/vnd.osgeo.mapguide.package": ["mgp"],
    "application/vnd.osgi.dp": ["dp"],
    "application/vnd.osgi.subsystem": ["esa"],
    "application/vnd.palm": ["pdb", "pqa", "oprc"],
    "application/vnd.pawaafile": ["paw"],
    "application/vnd.pg.format": ["str"],
    "application/vnd.pg.osasli": ["ei6"],
    "application/vnd.picsel": ["efif"],
    "application/vnd.pmi.widget": ["wg"],
    "application/vnd.pocketlearn": ["plf"],
    "application/vnd.powerbuilder6": ["pbd"],
    "application/vnd.previewsystems.box": ["box"],
    "application/vnd.procrate.brushset": ["brushset"],
    "application/vnd.procreate.brush": ["brush"],
    "application/vnd.procreate.dream": ["drm"],
    "application/vnd.proteus.magazine": ["mgz"],
    "application/vnd.publishare-delta-tree": ["qps"],
    "application/vnd.pvi.ptid1": ["ptid"],
    "application/vnd.pwg-xhtml-print+xml": ["xhtm"],
    "application/vnd.quark.quarkxpress": [
      "qxd",
      "qxt",
      "qwd",
      "qwt",
      "qxl",
      "qxb"
    ],
    "application/vnd.rar": ["rar"],
    "application/vnd.realvnc.bed": ["bed"],
    "application/vnd.recordare.musicxml": ["mxl"],
    "application/vnd.recordare.musicxml+xml": ["musicxml"],
    "application/vnd.rig.cryptonote": ["cryptonote"],
    "application/vnd.rim.cod": ["cod"],
    "application/vnd.rn-realmedia": ["rm"],
    "application/vnd.rn-realmedia-vbr": ["rmvb"],
    "application/vnd.route66.link66+xml": ["link66"],
    "application/vnd.sailingtracker.track": ["st"],
    "application/vnd.seemail": ["see"],
    "application/vnd.sema": ["sema"],
    "application/vnd.semd": ["semd"],
    "application/vnd.semf": ["semf"],
    "application/vnd.shana.informed.formdata": ["ifm"],
    "application/vnd.shana.informed.formtemplate": ["itp"],
    "application/vnd.shana.informed.interchange": ["iif"],
    "application/vnd.shana.informed.package": ["ipk"],
    "application/vnd.simtech-mindmapper": ["twd", "twds"],
    "application/vnd.smaf": ["mmf"],
    "application/vnd.smart.teacher": ["teacher"],
    "application/vnd.software602.filler.form+xml": ["fo"],
    "application/vnd.solent.sdkm+xml": ["sdkm", "sdkd"],
    "application/vnd.spotfire.dxp": ["dxp"],
    "application/vnd.spotfire.sfs": ["sfs"],
    "application/vnd.stardivision.calc": ["sdc"],
    "application/vnd.stardivision.draw": ["sda"],
    "application/vnd.stardivision.impress": ["sdd"],
    "application/vnd.stardivision.math": ["smf"],
    "application/vnd.stardivision.writer": ["sdw", "vor"],
    "application/vnd.stardivision.writer-global": ["sgl"],
    "application/vnd.stepmania.package": ["smzip"],
    "application/vnd.stepmania.stepchart": ["sm"],
    "application/vnd.sun.wadl+xml": ["wadl"],
    "application/vnd.sun.xml.calc": ["sxc"],
    "application/vnd.sun.xml.calc.template": ["stc"],
    "application/vnd.sun.xml.draw": ["sxd"],
    "application/vnd.sun.xml.draw.template": ["std"],
    "application/vnd.sun.xml.impress": ["sxi"],
    "application/vnd.sun.xml.impress.template": ["sti"],
    "application/vnd.sun.xml.math": ["sxm"],
    "application/vnd.sun.xml.writer": ["sxw"],
    "application/vnd.sun.xml.writer.global": ["sxg"],
    "application/vnd.sun.xml.writer.template": ["stw"],
    "application/vnd.sus-calendar": ["sus", "susp"],
    "application/vnd.svd": ["svd"],
    "application/vnd.symbian.install": ["sis", "sisx"],
    "application/vnd.syncml+xml": ["xsm"],
    "application/vnd.syncml.dm+wbxml": ["bdm"],
    "application/vnd.syncml.dm+xml": ["xdm"],
    "application/vnd.syncml.dmddf+xml": ["ddf"],
    "application/vnd.tao.intent-module-archive": ["tao"],
    "application/vnd.tcpdump.pcap": ["pcap", "cap", "dmp"],
    "application/vnd.tmobile-livetv": ["tmo"],
    "application/vnd.trid.tpt": ["tpt"],
    "application/vnd.triscape.mxs": ["mxs"],
    "application/vnd.trueapp": ["tra"],
    "application/vnd.ufdl": ["ufd", "ufdl"],
    "application/vnd.uiq.theme": ["utz"],
    "application/vnd.umajin": ["umj"],
    "application/vnd.unity": ["unityweb"],
    "application/vnd.uoml+xml": ["uoml", "uo"],
    "application/vnd.vcx": ["vcx"],
    "application/vnd.visio": ["vsd", "vst", "vss", "vsw", "vsdx", "vtx"],
    "application/vnd.visionary": ["vis"],
    "application/vnd.vsf": ["vsf"],
    "application/vnd.wap.wbxml": ["wbxml"],
    "application/vnd.wap.wmlc": ["wmlc"],
    "application/vnd.wap.wmlscriptc": ["wmlsc"],
    "application/vnd.webturbo": ["wtb"],
    "application/vnd.wolfram.player": ["nbp"],
    "application/vnd.wordperfect": ["wpd"],
    "application/vnd.wqd": ["wqd"],
    "application/vnd.wt.stf": ["stf"],
    "application/vnd.xara": ["xar"],
    "application/vnd.xfdl": ["xfdl"],
    "application/vnd.yamaha.hv-dic": ["hvd"],
    "application/vnd.yamaha.hv-script": ["hvs"],
    "application/vnd.yamaha.hv-voice": ["hvp"],
    "application/vnd.yamaha.openscoreformat": ["osf"],
    "application/vnd.yamaha.openscoreformat.osfpvg+xml": ["osfpvg"],
    "application/vnd.yamaha.smaf-audio": ["saf"],
    "application/vnd.yamaha.smaf-phrase": ["spf"],
    "application/vnd.yellowriver-custom-menu": ["cmp"],
    "application/vnd.zul": ["zir", "zirz"],
    "application/vnd.zzazz.deck+xml": ["zaz"],
    "application/x-7z-compressed": ["7z"],
    "application/x-abiword": ["abw"],
    "application/x-ace-compressed": ["ace"],
    "application/x-apple-diskimage": ["*dmg"],
    "application/x-arj": ["arj"],
    "application/x-authorware-bin": ["aab", "x32", "u32", "vox"],
    "application/x-authorware-map": ["aam"],
    "application/x-authorware-seg": ["aas"],
    "application/x-bcpio": ["bcpio"],
    "application/x-bdoc": ["*bdoc"],
    "application/x-bittorrent": ["torrent"],
    "application/x-blender": ["blend"],
    "application/x-blorb": ["blb", "blorb"],
    "application/x-bzip": ["bz"],
    "application/x-bzip2": ["bz2", "boz"],
    "application/x-cbr": ["cbr", "cba", "cbt", "cbz", "cb7"],
    "application/x-cdlink": ["vcd"],
    "application/x-cfs-compressed": ["cfs"],
    "application/x-chat": ["chat"],
    "application/x-chess-pgn": ["pgn"],
    "application/x-chrome-extension": ["crx"],
    "application/x-cocoa": ["cco"],
    "application/x-compressed": ["*rar"],
    "application/x-conference": ["nsc"],
    "application/x-cpio": ["cpio"],
    "application/x-csh": ["csh"],
    "application/x-debian-package": ["*deb", "udeb"],
    "application/x-dgc-compressed": ["dgc"],
    "application/x-director": [
      "dir",
      "dcr",
      "dxr",
      "cst",
      "cct",
      "cxt",
      "w3d",
      "fgd",
      "swa"
    ],
    "application/x-doom": ["wad"],
    "application/x-dtbncx+xml": ["ncx"],
    "application/x-dtbook+xml": ["dtb"],
    "application/x-dtbresource+xml": ["res"],
    "application/x-dvi": ["dvi"],
    "application/x-envoy": ["evy"],
    "application/x-eva": ["eva"],
    "application/x-font-bdf": ["bdf"],
    "application/x-font-ghostscript": ["gsf"],
    "application/x-font-linux-psf": ["psf"],
    "application/x-font-pcf": ["pcf"],
    "application/x-font-snf": ["snf"],
    "application/x-font-type1": ["pfa", "pfb", "pfm", "afm"],
    "application/x-freearc": ["arc"],
    "application/x-futuresplash": ["spl"],
    "application/x-gca-compressed": ["gca"],
    "application/x-glulx": ["ulx"],
    "application/x-gnumeric": ["gnumeric"],
    "application/x-gramps-xml": ["gramps"],
    "application/x-gtar": ["gtar"],
    "application/x-hdf": ["hdf"],
    "application/x-httpd-php": ["php"],
    "application/x-install-instructions": ["install"],
    "application/x-ipynb+json": ["ipynb"],
    "application/x-iso9660-image": ["*iso"],
    "application/x-iwork-keynote-sffkey": ["*key"],
    "application/x-iwork-numbers-sffnumbers": ["*numbers"],
    "application/x-iwork-pages-sffpages": ["*pages"],
    "application/x-java-archive-diff": ["jardiff"],
    "application/x-java-jnlp-file": ["jnlp"],
    "application/x-keepass2": ["kdbx"],
    "application/x-latex": ["latex"],
    "application/x-lua-bytecode": ["luac"],
    "application/x-lzh-compressed": ["lzh", "lha"],
    "application/x-makeself": ["run"],
    "application/x-mie": ["mie"],
    "application/x-mobipocket-ebook": ["*prc", "mobi"],
    "application/x-ms-application": ["application"],
    "application/x-ms-shortcut": ["lnk"],
    "application/x-ms-wmd": ["wmd"],
    "application/x-ms-wmz": ["wmz"],
    "application/x-ms-xbap": ["xbap"],
    "application/x-msaccess": ["mdb"],
    "application/x-msbinder": ["obd"],
    "application/x-mscardfile": ["crd"],
    "application/x-msclip": ["clp"],
    "application/x-msdos-program": ["*exe"],
    "application/x-msdownload": ["*exe", "*dll", "com", "bat", "*msi"],
    "application/x-msmediaview": ["mvb", "m13", "m14"],
    "application/x-msmetafile": ["*wmf", "*wmz", "*emf", "emz"],
    "application/x-msmoney": ["mny"],
    "application/x-mspublisher": ["pub"],
    "application/x-msschedule": ["scd"],
    "application/x-msterminal": ["trm"],
    "application/x-mswrite": ["wri"],
    "application/x-netcdf": ["nc", "cdf"],
    "application/x-ns-proxy-autoconfig": ["pac"],
    "application/x-nzb": ["nzb"],
    "application/x-perl": ["pl", "pm"],
    "application/x-pilot": ["*prc", "*pdb"],
    "application/x-pkcs12": ["p12", "pfx"],
    "application/x-pkcs7-certificates": ["p7b", "spc"],
    "application/x-pkcs7-certreqresp": ["p7r"],
    "application/x-rar-compressed": ["*rar"],
    "application/x-redhat-package-manager": ["rpm"],
    "application/x-research-info-systems": ["ris"],
    "application/x-sea": ["sea"],
    "application/x-sh": ["sh"],
    "application/x-shar": ["shar"],
    "application/x-shockwave-flash": ["swf"],
    "application/x-silverlight-app": ["xap"],
    "application/x-sql": ["*sql"],
    "application/x-stuffit": ["sit"],
    "application/x-stuffitx": ["sitx"],
    "application/x-subrip": ["srt"],
    "application/x-sv4cpio": ["sv4cpio"],
    "application/x-sv4crc": ["sv4crc"],
    "application/x-t3vm-image": ["t3"],
    "application/x-tads": ["gam"],
    "application/x-tar": ["tar"],
    "application/x-tcl": ["tcl", "tk"],
    "application/x-tex": ["tex"],
    "application/x-tex-tfm": ["tfm"],
    "application/x-texinfo": ["texinfo", "texi"],
    "application/x-tgif": ["*obj"],
    "application/x-ustar": ["ustar"],
    "application/x-virtualbox-hdd": ["hdd"],
    "application/x-virtualbox-ova": ["ova"],
    "application/x-virtualbox-ovf": ["ovf"],
    "application/x-virtualbox-vbox": ["vbox"],
    "application/x-virtualbox-vbox-extpack": ["vbox-extpack"],
    "application/x-virtualbox-vdi": ["vdi"],
    "application/x-virtualbox-vhd": ["vhd"],
    "application/x-virtualbox-vmdk": ["vmdk"],
    "application/x-wais-source": ["src"],
    "application/x-web-app-manifest+json": ["webapp"],
    "application/x-x509-ca-cert": ["der", "crt", "pem"],
    "application/x-xfig": ["fig"],
    "application/x-xliff+xml": ["*xlf"],
    "application/x-xpinstall": ["xpi"],
    "application/x-xz": ["xz"],
    "application/x-zip-compressed": ["*zip"],
    "application/x-zmachine": ["z1", "z2", "z3", "z4", "z5", "z6", "z7", "z8"],
    "audio/vnd.dece.audio": ["uva", "uvva"],
    "audio/vnd.digital-winds": ["eol"],
    "audio/vnd.dra": ["dra"],
    "audio/vnd.dts": ["dts"],
    "audio/vnd.dts.hd": ["dtshd"],
    "audio/vnd.lucent.voice": ["lvp"],
    "audio/vnd.ms-playready.media.pya": ["pya"],
    "audio/vnd.nuera.ecelp4800": ["ecelp4800"],
    "audio/vnd.nuera.ecelp7470": ["ecelp7470"],
    "audio/vnd.nuera.ecelp9600": ["ecelp9600"],
    "audio/vnd.rip": ["rip"],
    "audio/x-aac": ["*aac"],
    "audio/x-aiff": ["aif", "aiff", "aifc"],
    "audio/x-caf": ["caf"],
    "audio/x-flac": ["flac"],
    "audio/x-m4a": ["*m4a"],
    "audio/x-matroska": ["mka"],
    "audio/x-mpegurl": ["m3u"],
    "audio/x-ms-wax": ["wax"],
    "audio/x-ms-wma": ["wma"],
    "audio/x-pn-realaudio": ["ram", "ra"],
    "audio/x-pn-realaudio-plugin": ["rmp"],
    "audio/x-realaudio": ["*ra"],
    "audio/x-wav": ["*wav"],
    "chemical/x-cdx": ["cdx"],
    "chemical/x-cif": ["cif"],
    "chemical/x-cmdf": ["cmdf"],
    "chemical/x-cml": ["cml"],
    "chemical/x-csml": ["csml"],
    "chemical/x-xyz": ["xyz"],
    "image/prs.btif": ["btif", "btf"],
    "image/prs.pti": ["pti"],
    "image/vnd.adobe.photoshop": ["psd"],
    "image/vnd.airzip.accelerator.azv": ["azv"],
    "image/vnd.blockfact.facti": ["facti"],
    "image/vnd.dece.graphic": ["uvi", "uvvi", "uvg", "uvvg"],
    "image/vnd.djvu": ["djvu", "djv"],
    "image/vnd.dvb.subtitle": ["*sub"],
    "image/vnd.dwg": ["dwg"],
    "image/vnd.dxf": ["dxf"],
    "image/vnd.fastbidsheet": ["fbs"],
    "image/vnd.fpx": ["fpx"],
    "image/vnd.fst": ["fst"],
    "image/vnd.fujixerox.edmics-mmr": ["mmr"],
    "image/vnd.fujixerox.edmics-rlc": ["rlc"],
    "image/vnd.microsoft.icon": ["ico"],
    "image/vnd.ms-dds": ["dds"],
    "image/vnd.ms-modi": ["mdi"],
    "image/vnd.ms-photo": ["wdp"],
    "image/vnd.net-fpx": ["npx"],
    "image/vnd.pco.b16": ["b16"],
    "image/vnd.tencent.tap": ["tap"],
    "image/vnd.valve.source.texture": ["vtf"],
    "image/vnd.wap.wbmp": ["wbmp"],
    "image/vnd.xiff": ["xif"],
    "image/vnd.zbrush.pcx": ["pcx"],
    "image/x-3ds": ["3ds"],
    "image/x-adobe-dng": ["dng"],
    "image/x-cmu-raster": ["ras"],
    "image/x-cmx": ["cmx"],
    "image/x-freehand": ["fh", "fhc", "fh4", "fh5", "fh7"],
    "image/x-icon": ["*ico"],
    "image/x-jng": ["jng"],
    "image/x-mrsid-image": ["sid"],
    "image/x-ms-bmp": ["*bmp"],
    "image/x-pcx": ["*pcx"],
    "image/x-pict": ["pic", "pct"],
    "image/x-portable-anymap": ["pnm"],
    "image/x-portable-bitmap": ["pbm"],
    "image/x-portable-graymap": ["pgm"],
    "image/x-portable-pixmap": ["ppm"],
    "image/x-rgb": ["rgb"],
    "image/x-tga": ["tga"],
    "image/x-xbitmap": ["xbm"],
    "image/x-xpixmap": ["xpm"],
    "image/x-xwindowdump": ["xwd"],
    "message/vnd.wfa.wsc": ["wsc"],
    "model/vnd.bary": ["bary"],
    "model/vnd.cld": ["cld"],
    "model/vnd.collada+xml": ["dae"],
    "model/vnd.dwf": ["dwf"],
    "model/vnd.gdl": ["gdl"],
    "model/vnd.gtw": ["gtw"],
    "model/vnd.mts": ["*mts"],
    "model/vnd.opengex": ["ogex"],
    "model/vnd.parasolid.transmit.binary": ["x_b"],
    "model/vnd.parasolid.transmit.text": ["x_t"],
    "model/vnd.pytha.pyox": ["pyo", "pyox"],
    "model/vnd.sap.vds": ["vds"],
    "model/vnd.usda": ["usda"],
    "model/vnd.usdz+zip": ["usdz"],
    "model/vnd.valve.source.compiled-map": ["bsp"],
    "model/vnd.vtu": ["vtu"],
    "text/prs.lines.tag": ["dsc"],
    "text/vnd.curl": ["curl"],
    "text/vnd.curl.dcurl": ["dcurl"],
    "text/vnd.curl.mcurl": ["mcurl"],
    "text/vnd.curl.scurl": ["scurl"],
    "text/vnd.dvb.subtitle": ["sub"],
    "text/vnd.familysearch.gedcom": ["ged"],
    "text/vnd.fly": ["fly"],
    "text/vnd.fmi.flexstor": ["flx"],
    "text/vnd.graphviz": ["gv"],
    "text/vnd.in3d.3dml": ["3dml"],
    "text/vnd.in3d.spot": ["spot"],
    "text/vnd.sun.j2me.app-descriptor": ["jad"],
    "text/vnd.wap.wml": ["wml"],
    "text/vnd.wap.wmlscript": ["wmls"],
    "text/x-asm": ["s", "asm"],
    "text/x-c": ["c", "cc", "cxx", "cpp", "h", "hh", "dic"],
    "text/x-component": ["htc"],
    "text/x-fortran": ["f", "for", "f77", "f90"],
    "text/x-handlebars-template": ["hbs"],
    "text/x-java-source": ["java"],
    "text/x-lua": ["lua"],
    "text/x-markdown": ["mkd"],
    "text/x-nfo": ["nfo"],
    "text/x-opml": ["opml"],
    "text/x-org": ["*org"],
    "text/x-pascal": ["p", "pas"],
    "text/x-processing": ["pde"],
    "text/x-sass": ["sass"],
    "text/x-scss": ["scss"],
    "text/x-setext": ["etx"],
    "text/x-sfv": ["sfv"],
    "text/x-suse-ymp": ["ymp"],
    "text/x-uuencode": ["uu"],
    "text/x-vcalendar": ["vcs"],
    "text/x-vcard": ["vcf"],
    "video/vnd.dece.hd": ["uvh", "uvvh"],
    "video/vnd.dece.mobile": ["uvm", "uvvm"],
    "video/vnd.dece.pd": ["uvp", "uvvp"],
    "video/vnd.dece.sd": ["uvs", "uvvs"],
    "video/vnd.dece.video": ["uvv", "uvvv"],
    "video/vnd.dvb.file": ["dvb"],
    "video/vnd.fvt": ["fvt"],
    "video/vnd.mpegurl": ["mxu", "m4u"],
    "video/vnd.ms-playready.media.pyv": ["pyv"],
    "video/vnd.uvvu.mp4": ["uvu", "uvvu"],
    "video/vnd.vivo": ["viv"],
    "video/x-f4v": ["f4v"],
    "video/x-fli": ["fli"],
    "video/x-flv": ["flv"],
    "video/x-m4v": ["m4v"],
    "video/x-matroska": ["mkv", "mk3d", "mks"],
    "video/x-mng": ["mng"],
    "video/x-ms-asf": ["asf", "asx"],
    "video/x-ms-vob": ["vob"],
    "video/x-ms-wm": ["wm"],
    "video/x-ms-wmv": ["wmv"],
    "video/x-ms-wmx": ["wmx"],
    "video/x-ms-wvx": ["wvx"],
    "video/x-msvideo": ["avi"],
    "video/x-sgi-movie": ["movie"],
    "video/x-smv": ["smv"],
    "x-conference/x-cooltalk": ["ice"]
  };
  Object.freeze(types);
  var other_default = types;

  // crates/neo-sdk/neo-playwright/third_party/mime/types/standard.ts
  var types2 = {
    "application/andrew-inset": ["ez"],
    "application/appinstaller": ["appinstaller"],
    "application/applixware": ["aw"],
    "application/appx": ["appx"],
    "application/appxbundle": ["appxbundle"],
    "application/atom+xml": ["atom"],
    "application/atomcat+xml": ["atomcat"],
    "application/atomdeleted+xml": ["atomdeleted"],
    "application/atomsvc+xml": ["atomsvc"],
    "application/atsc-dwd+xml": ["dwd"],
    "application/atsc-held+xml": ["held"],
    "application/atsc-rsat+xml": ["rsat"],
    "application/automationml-aml+xml": ["aml"],
    "application/automationml-amlx+zip": ["amlx"],
    "application/bdoc": ["bdoc"],
    "application/calendar+xml": ["xcs"],
    "application/ccxml+xml": ["ccxml"],
    "application/cdfx+xml": ["cdfx"],
    "application/cdmi-capability": ["cdmia"],
    "application/cdmi-container": ["cdmic"],
    "application/cdmi-domain": ["cdmid"],
    "application/cdmi-object": ["cdmio"],
    "application/cdmi-queue": ["cdmiq"],
    "application/cpl+xml": ["cpl"],
    "application/cu-seeme": ["cu"],
    "application/cwl": ["cwl"],
    "application/dash+xml": ["mpd"],
    "application/dash-patch+xml": ["mpp"],
    "application/davmount+xml": ["davmount"],
    "application/dicom": ["dcm"],
    "application/docbook+xml": ["dbk"],
    "application/dssc+der": ["dssc"],
    "application/dssc+xml": ["xdssc"],
    "application/ecmascript": ["ecma"],
    "application/emma+xml": ["emma"],
    "application/emotionml+xml": ["emotionml"],
    "application/epub+zip": ["epub"],
    "application/exi": ["exi"],
    "application/express": ["exp"],
    "application/fdf": ["fdf"],
    "application/fdt+xml": ["fdt"],
    "application/font-tdpfr": ["pfr"],
    "application/geo+json": ["geojson"],
    "application/gml+xml": ["gml"],
    "application/gpx+xml": ["gpx"],
    "application/gxf": ["gxf"],
    "application/gzip": ["gz"],
    "application/hjson": ["hjson"],
    "application/hyperstudio": ["stk"],
    "application/inkml+xml": ["ink", "inkml"],
    "application/ipfix": ["ipfix"],
    "application/its+xml": ["its"],
    "application/java-archive": ["jar", "war", "ear"],
    "application/java-serialized-object": ["ser"],
    "application/java-vm": ["class"],
    "application/javascript": ["*js"],
    "application/json": ["json", "map"],
    "application/json5": ["json5"],
    "application/jsonml+json": ["jsonml"],
    "application/ld+json": ["jsonld"],
    "application/lgr+xml": ["lgr"],
    "application/lost+xml": ["lostxml"],
    "application/mac-binhex40": ["hqx"],
    "application/mac-compactpro": ["cpt"],
    "application/mads+xml": ["mads"],
    "application/manifest+json": ["webmanifest"],
    "application/marc": ["mrc"],
    "application/marcxml+xml": ["mrcx"],
    "application/mathematica": ["ma", "nb", "mb"],
    "application/mathml+xml": ["mathml"],
    "application/mbox": ["mbox"],
    "application/media-policy-dataset+xml": ["mpf"],
    "application/mediaservercontrol+xml": ["mscml"],
    "application/metalink+xml": ["metalink"],
    "application/metalink4+xml": ["meta4"],
    "application/mets+xml": ["mets"],
    "application/mmt-aei+xml": ["maei"],
    "application/mmt-usd+xml": ["musd"],
    "application/mods+xml": ["mods"],
    "application/mp21": ["m21", "mp21"],
    "application/mp4": ["*mp4", "*mpg4", "mp4s", "m4p"],
    "application/msix": ["msix"],
    "application/msixbundle": ["msixbundle"],
    "application/msword": ["doc", "dot"],
    "application/mxf": ["mxf"],
    "application/n-quads": ["nq"],
    "application/n-triples": ["nt"],
    "application/node": ["cjs"],
    "application/octet-stream": [
      "bin",
      "dms",
      "lrf",
      "mar",
      "so",
      "dist",
      "distz",
      "pkg",
      "bpk",
      "dump",
      "elc",
      "deploy",
      "exe",
      "dll",
      "deb",
      "dmg",
      "iso",
      "img",
      "msi",
      "msp",
      "msm",
      "buffer"
    ],
    "application/oda": ["oda"],
    "application/oebps-package+xml": ["opf"],
    "application/ogg": ["ogx"],
    "application/omdoc+xml": ["omdoc"],
    "application/onenote": [
      "onetoc",
      "onetoc2",
      "onetmp",
      "onepkg",
      "one",
      "onea"
    ],
    "application/oxps": ["oxps"],
    "application/p2p-overlay+xml": ["relo"],
    "application/patch-ops-error+xml": ["xer"],
    "application/pdf": ["pdf"],
    "application/pgp-encrypted": ["pgp"],
    "application/pgp-keys": ["asc"],
    "application/pgp-signature": ["sig", "*asc"],
    "application/pics-rules": ["prf"],
    "application/pkcs10": ["p10"],
    "application/pkcs7-mime": ["p7m", "p7c"],
    "application/pkcs7-signature": ["p7s"],
    "application/pkcs8": ["p8"],
    "application/pkix-attr-cert": ["ac"],
    "application/pkix-cert": ["cer"],
    "application/pkix-crl": ["crl"],
    "application/pkix-pkipath": ["pkipath"],
    "application/pkixcmp": ["pki"],
    "application/pls+xml": ["pls"],
    "application/postscript": ["ai", "eps", "ps"],
    "application/provenance+xml": ["provx"],
    "application/pskc+xml": ["pskcxml"],
    "application/raml+yaml": ["raml"],
    "application/rdf+xml": ["rdf", "owl"],
    "application/reginfo+xml": ["rif"],
    "application/relax-ng-compact-syntax": ["rnc"],
    "application/resource-lists+xml": ["rl"],
    "application/resource-lists-diff+xml": ["rld"],
    "application/rls-services+xml": ["rs"],
    "application/route-apd+xml": ["rapd"],
    "application/route-s-tsid+xml": ["sls"],
    "application/route-usd+xml": ["rusd"],
    "application/rpki-ghostbusters": ["gbr"],
    "application/rpki-manifest": ["mft"],
    "application/rpki-roa": ["roa"],
    "application/rsd+xml": ["rsd"],
    "application/rss+xml": ["rss"],
    "application/rtf": ["rtf"],
    "application/sbml+xml": ["sbml"],
    "application/scvp-cv-request": ["scq"],
    "application/scvp-cv-response": ["scs"],
    "application/scvp-vp-request": ["spq"],
    "application/scvp-vp-response": ["spp"],
    "application/sdp": ["sdp"],
    "application/senml+xml": ["senmlx"],
    "application/sensml+xml": ["sensmlx"],
    "application/set-payment-initiation": ["setpay"],
    "application/set-registration-initiation": ["setreg"],
    "application/shf+xml": ["shf"],
    "application/sieve": ["siv", "sieve"],
    "application/smil+xml": ["smi", "smil"],
    "application/sparql-query": ["rq"],
    "application/sparql-results+xml": ["srx"],
    "application/sql": ["sql"],
    "application/srgs": ["gram"],
    "application/srgs+xml": ["grxml"],
    "application/sru+xml": ["sru"],
    "application/ssdl+xml": ["ssdl"],
    "application/ssml+xml": ["ssml"],
    "application/swid+xml": ["swidtag"],
    "application/tei+xml": ["tei", "teicorpus"],
    "application/thraud+xml": ["tfi"],
    "application/timestamped-data": ["tsd"],
    "application/toml": ["toml"],
    "application/trig": ["trig"],
    "application/ttml+xml": ["ttml"],
    "application/ubjson": ["ubj"],
    "application/urc-ressheet+xml": ["rsheet"],
    "application/urc-targetdesc+xml": ["td"],
    "application/voicexml+xml": ["vxml"],
    "application/wasm": ["wasm"],
    "application/watcherinfo+xml": ["wif"],
    "application/widget": ["wgt"],
    "application/winhlp": ["hlp"],
    "application/wsdl+xml": ["wsdl"],
    "application/wspolicy+xml": ["wspolicy"],
    "application/xaml+xml": ["xaml"],
    "application/xcap-att+xml": ["xav"],
    "application/xcap-caps+xml": ["xca"],
    "application/xcap-diff+xml": ["xdf"],
    "application/xcap-el+xml": ["xel"],
    "application/xcap-ns+xml": ["xns"],
    "application/xenc+xml": ["xenc"],
    "application/xfdf": ["xfdf"],
    "application/xhtml+xml": ["xhtml", "xht"],
    "application/xliff+xml": ["xlf"],
    "application/xml": ["xml", "xsl", "xsd", "rng"],
    "application/xml-dtd": ["dtd"],
    "application/xop+xml": ["xop"],
    "application/xproc+xml": ["xpl"],
    "application/xslt+xml": ["*xsl", "xslt"],
    "application/xspf+xml": ["xspf"],
    "application/xv+xml": ["mxml", "xhvml", "xvml", "xvm"],
    "application/yang": ["yang"],
    "application/yin+xml": ["yin"],
    "application/zip": ["zip"],
    "application/zip+dotlottie": ["lottie"],
    "audio/3gpp": ["*3gpp"],
    "audio/aac": ["adts", "aac"],
    "audio/adpcm": ["adp"],
    "audio/amr": ["amr"],
    "audio/basic": ["au", "snd"],
    "audio/midi": ["mid", "midi", "kar", "rmi"],
    "audio/mobile-xmf": ["mxmf"],
    "audio/mp3": ["*mp3"],
    "audio/mp4": ["m4a", "mp4a", "m4b"],
    "audio/mpeg": ["mpga", "mp2", "mp2a", "mp3", "m2a", "m3a"],
    "audio/ogg": ["oga", "ogg", "spx", "opus"],
    "audio/s3m": ["s3m"],
    "audio/silk": ["sil"],
    "audio/wav": ["wav"],
    "audio/wave": ["*wav"],
    "audio/webm": ["weba"],
    "audio/xm": ["xm"],
    "font/collection": ["ttc"],
    "font/otf": ["otf"],
    "font/ttf": ["ttf"],
    "font/woff": ["woff"],
    "font/woff2": ["woff2"],
    "image/aces": ["exr"],
    "image/apng": ["apng"],
    "image/avci": ["avci"],
    "image/avcs": ["avcs"],
    "image/avif": ["avif"],
    "image/bmp": ["bmp", "dib"],
    "image/cgm": ["cgm"],
    "image/dicom-rle": ["drle"],
    "image/dpx": ["dpx"],
    "image/emf": ["emf"],
    "image/fits": ["fits"],
    "image/g3fax": ["g3"],
    "image/gif": ["gif"],
    "image/heic": ["heic"],
    "image/heic-sequence": ["heics"],
    "image/heif": ["heif"],
    "image/heif-sequence": ["heifs"],
    "image/hej2k": ["hej2"],
    "image/ief": ["ief"],
    "image/jaii": ["jaii"],
    "image/jais": ["jais"],
    "image/jls": ["jls"],
    "image/jp2": ["jp2", "jpg2"],
    "image/jpeg": ["jpg", "jpeg", "jpe"],
    "image/jph": ["jph"],
    "image/jphc": ["jhc"],
    "image/jpm": ["jpm", "jpgm"],
    "image/jpx": ["jpx", "jpf"],
    "image/jxl": ["jxl"],
    "image/jxr": ["jxr"],
    "image/jxra": ["jxra"],
    "image/jxrs": ["jxrs"],
    "image/jxs": ["jxs"],
    "image/jxsc": ["jxsc"],
    "image/jxsi": ["jxsi"],
    "image/jxss": ["jxss"],
    "image/ktx": ["ktx"],
    "image/ktx2": ["ktx2"],
    "image/pjpeg": ["jfif"],
    "image/png": ["png"],
    "image/sgi": ["sgi"],
    "image/svg+xml": ["svg", "svgz"],
    "image/t38": ["t38"],
    "image/tiff": ["tif", "tiff"],
    "image/tiff-fx": ["tfx"],
    "image/webp": ["webp"],
    "image/wmf": ["wmf"],
    "message/disposition-notification": ["disposition-notification"],
    "message/global": ["u8msg"],
    "message/global-delivery-status": ["u8dsn"],
    "message/global-disposition-notification": ["u8mdn"],
    "message/global-headers": ["u8hdr"],
    "message/rfc822": ["eml", "mime", "mht", "mhtml"],
    "model/3mf": ["3mf"],
    "model/gltf+json": ["gltf"],
    "model/gltf-binary": ["glb"],
    "model/iges": ["igs", "iges"],
    "model/jt": ["jt"],
    "model/mesh": ["msh", "mesh", "silo"],
    "model/mtl": ["mtl"],
    "model/obj": ["obj"],
    "model/prc": ["prc"],
    "model/step": ["step", "stp", "stpnc", "p21", "210"],
    "model/step+xml": ["stpx"],
    "model/step+zip": ["stpz"],
    "model/step-xml+zip": ["stpxz"],
    "model/stl": ["stl"],
    "model/u3d": ["u3d"],
    "model/vrml": ["wrl", "vrml"],
    "model/x3d+binary": ["*x3db", "x3dbz"],
    "model/x3d+fastinfoset": ["x3db"],
    "model/x3d+vrml": ["*x3dv", "x3dvz"],
    "model/x3d+xml": ["x3d", "x3dz"],
    "model/x3d-vrml": ["x3dv"],
    "text/cache-manifest": ["appcache", "manifest"],
    "text/calendar": ["ics", "ifb"],
    "text/coffeescript": ["coffee", "litcoffee"],
    "text/css": ["css"],
    "text/csv": ["csv"],
    "text/html": ["html", "htm", "shtml"],
    "text/jade": ["jade"],
    "text/javascript": ["js", "mjs"],
    "text/jsx": ["jsx"],
    "text/less": ["less"],
    "text/markdown": ["md", "markdown"],
    "text/mathml": ["mml"],
    "text/mdx": ["mdx"],
    "text/n3": ["n3"],
    "text/plain": ["txt", "text", "conf", "def", "list", "log", "in", "ini"],
    "text/richtext": ["rtx"],
    "text/rtf": ["*rtf"],
    "text/sgml": ["sgml", "sgm"],
    "text/shex": ["shex"],
    "text/slim": ["slim", "slm"],
    "text/spdx": ["spdx"],
    "text/stylus": ["stylus", "styl"],
    "text/tab-separated-values": ["tsv"],
    "text/troff": ["t", "tr", "roff", "man", "me", "ms"],
    "text/turtle": ["ttl"],
    "text/uri-list": ["uri", "uris", "urls"],
    "text/vcard": ["vcard"],
    "text/vtt": ["vtt"],
    "text/wgsl": ["wgsl"],
    "text/xml": ["*xml"],
    "text/yaml": ["yaml", "yml"],
    "video/3gpp": ["3gp", "3gpp"],
    "video/3gpp2": ["3g2"],
    "video/h261": ["h261"],
    "video/h263": ["h263"],
    "video/h264": ["h264"],
    "video/iso.segment": ["m4s"],
    "video/jpeg": ["jpgv"],
    "video/jpm": ["*jpm", "*jpgm"],
    "video/mj2": ["mj2", "mjp2"],
    "video/mp2t": ["ts", "m2t", "m2ts", "mts"],
    "video/mp4": ["mp4", "mp4v", "mpg4"],
    "video/mpeg": ["mpeg", "mpg", "mpe", "m1v", "m2v"],
    "video/ogg": ["ogv"],
    "video/quicktime": ["qt", "mov"],
    "video/webm": ["webm"]
  };
  Object.freeze(types2);
  var standard_default = types2;

  // crates/neo-sdk/neo-playwright/third_party/mime/src/Mime.ts
  class Mime {
    #extensionToType = new Map;
    #typeToExtension = new Map;
    #typeToExtensions = new Map;
    constructor(...args) {
      for (const arg of args) {
        this.define(arg);
      }
    }
    define(typeMap, force = false) {
      for (let [type, extensions] of Object.entries(typeMap)) {
        type = type.toLowerCase();
        extensions = extensions.map((ext) => ext.toLowerCase());
        if (!this.#typeToExtensions.has(type)) {
          this.#typeToExtensions.set(type, new Set);
        }
        const allExtensions = this.#typeToExtensions.get(type);
        let first = true;
        for (let extension of extensions) {
          const starred = extension.startsWith("*");
          extension = starred ? extension.slice(1) : extension;
          allExtensions?.add(extension);
          if (first) {
            this.#typeToExtension.set(type, extension);
          }
          first = false;
          if (starred)
            continue;
          const currentType = this.#extensionToType.get(extension);
          if (currentType && currentType != type && !force) {
            throw new Error(`"${type} -> ${extension}" conflicts with "${currentType} -> ${extension}". Pass \`force=true\` to override this definition.`);
          }
          this.#extensionToType.set(extension, type);
        }
      }
      return this;
    }
    getType(path) {
      if (typeof path !== "string")
        return null;
      const last = path.replace(/^.*[/\\]/s, "").toLowerCase();
      const ext = last.replace(/^.*\./s, "").toLowerCase();
      const hasPath = last.length < path.length;
      const hasDot = ext.length < last.length - 1;
      if (!hasDot && hasPath)
        return null;
      return this.#extensionToType.get(ext) ?? null;
    }
    getExtension(type) {
      if (typeof type !== "string")
        return null;
      type = type?.split?.(";")[0];
      return (type && this.#typeToExtension.get(type.trim().toLowerCase())) ?? null;
    }
    getAllExtensions(type) {
      if (typeof type !== "string")
        return null;
      return this.#typeToExtensions.get(type.toLowerCase()) ?? null;
    }
    _freeze() {
      this.define = () => {
        throw new Error("define() not allowed for built-in Mime objects. See https://github.com/broofa/mime/blob/main/README.md#custom-mime-instances");
      };
      Object.freeze(this);
      for (const extensions of this.#typeToExtensions.values()) {
        Object.freeze(extensions);
      }
      return this;
    }
    _getTestState() {
      return {
        types: this.#extensionToType,
        extensions: this.#typeToExtension
      };
    }
  }

  // crates/neo-sdk/neo-playwright/third_party/mime/src/index.ts
  var src_default = new Mime(standard_default, other_default)._freeze();

  // crates/neo-sdk/neo-playwright-js/src/prelude/files.ts
  var UPLOAD_LIMIT = 50 * 1024 * 1024;
  var NEO_UPLOAD_LIMIT = 10 * 1024 * 1024;
  function inputFiles(api, files) {
    const items = Array.isArray(files) ? files.slice() : [files];
    if (items.some((item) => typeof item === "string")) {
      const paths = items.filter((item) => typeof item === "string");
      if (paths.length !== items.length)
        throw unprefixedClientError(api, "File paths cannot be mixed with buffers");
      return { paths };
    }
    const total = payloadBytes(api, items);
    if (total >= UPLOAD_LIMIT)
      throw unprefixedClientError(api, "Cannot set buffer larger than 50Mb, please write it to a file and pass its path instead.");
    const checked = items.map((item, index) => checkedPayload(api, item, index));
    if (total >= NEO_UPLOAD_LIMIT)
      throw unprefixedClientError(api, "Cannot set buffer larger than 10Mb in Neo, please write it to a file and pass its path instead.");
    return {
      payloads: checked.map(({ name, mimeType, buffer }) => ({
        name,
        mimeType: mimeType || src_default.getType(name) || "application/octet-stream",
        buffer: String(Reflect.apply(Reflect.get(buffer, "toString"), buffer, ["base64"]))
      }))
    };
  }
  function dropFiles(api, files) {
    const input = inputFiles(api, files);
    if ("payloads" in input)
      return input;
    return {
      paths: input.paths.map((path) => ({
        path,
        mimeType: src_default.getType(path) || "application/octet-stream"
      }))
    };
  }
  function payloadBytes(api, items) {
    let total = 0;
    for (const item of items) {
      if (item === null || item === undefined)
        throw unprefixedClientError(api, `Cannot read properties of ${item} (reading 'buffer')`, "TypeError");
      const buffer = Reflect.get(Object(item), "buffer");
      if (!buffer)
        continue;
      const length = Reflect.get(Object(buffer), "byteLength");
      total += length;
    }
    return total;
  }
  function checkedPayload(api, item, index) {
    const at = `payloads[${index}]`;
    if (item === null)
      throw clientError(api, `${at}: expected object, got null`);
    if (typeof item !== "object")
      throw clientError(api, `${at}: expected object, got ${typeof item}`);
    const name = validString(api, `${at}.name`, Reflect.get(item, "name"));
    const rawType = Reflect.get(item, "mimeType");
    const mimeType = rawType === undefined ? undefined : validString(api, `${at}.mimeType`, rawType);
    const buffer = Reflect.get(item, "buffer");
    if (!(buffer instanceof Buffer) && !(buffer instanceof Object))
      throw clientError(api, `${at}.buffer: expected Buffer, got ${typeof buffer}`);
    return mimeType === undefined ? { name, buffer } : { name, mimeType, buffer };
  }
  function validString(api, path, value) {
    if (value instanceof String)
      return value.valueOf();
    if (typeof value === "string")
      return value;
    throw clientError(api, `${path}: expected string, got ${typeof value}`);
  }
  var CLIENT_MESSAGES = [
    /^Multiple directories are not supported$/,
    /^Dropping a directory is not supported/,
    /^File paths must be all files or a single directory$/,
    /^(?:E[A-Z0-9]+|UNKNOWN): [^,\n]+, stat '/
  ];
  var NUL_PATH = /^The argument 'path' must be a string, Uint8Array, or URL without null bytes\. Received /;
  async function withClientErrors(api, call) {
    try {
      return await call();
    } catch (error) {
      if (!(error instanceof Error) || !error.message.startsWith(`${api}: `))
        throw error;
      const bare = error.message.slice(api.length + 2);
      if (NUL_PATH.test(bare)) {
        error.message = bare;
        error.name = "TypeError";
      } else if (CLIENT_MESSAGES.some((message) => message.test(bare)))
        error.message = bare;
      throw error;
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/event-deadline.ts
  class EventDeadline {
    api;
    event;
    timeout;
    endsAt;
    constructor(api, event, since, timeout) {
      this.api = api;
      this.event = event;
      this.timeout = timeout;
      this.endsAt = timeout === 0 ? null : since + timeout;
    }
    left() {
      const left = this.remaining();
      if (left === null)
        throw this.expired();
      return left;
    }
    remaining() {
      if (this.endsAt === null)
        return 0;
      const left = this.endsAt - Date.now();
      return left > 0 ? left : null;
    }
    named(error) {
      if (!(error instanceof Error) || Reflect.get(error, "code") !== "wait_timeout")
        return error;
      const [, ...log] = error.message.split(`
`);
      error.message = [`${this.api}: ${this.message()}`, ...log].join(`
`);
      return error;
    }
    race(verdict) {
      const endsAt = this.endsAt;
      if (endsAt === null || !isThenable(verdict))
        return Promise.resolve(verdict);
      let cancel = () => {};
      const expired = new Promise((_, reject) => {
        cancel = startTimer(Math.max(0, endsAt - Date.now()), () => reject(this.expired()));
      });
      return Promise.race([verdict, expired]).finally(cancel);
    }
    async within(work) {
      const endsAt = this.endsAt;
      if (endsAt === null)
        return { value: await work };
      let cancel = () => {};
      const passed = new Promise((resolve) => {
        cancel = startTimer(Math.max(0, endsAt - Date.now()), () => resolve(null));
      });
      const done = work.then((value) => ({ value }));
      return await Promise.race([done, passed]).finally(cancel);
    }
    expired() {
      return waitTimeoutError(this.api, this.message());
    }
    message() {
      return this.event === null ? `Timeout ${this.timeout}ms exceeded.` : `Timeout ${this.timeout}ms exceeded while waiting for event "${this.event}"`;
    }
  }
  function isThenable(value) {
    return (typeof value === "object" || typeof value === "function") && value !== null && typeof Reflect.get(value, "then") === "function";
  }

  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/stringUtils.ts
  function escapeWithQuotes(text, char = "'") {
    const stringified = JSON.stringify(text);
    const escapedText = stringified.substring(1, stringified.length - 1).replace(/\\"/g, '"');
    if (char === "'")
      return char + escapedText.replace(/[']/g, "\\'") + char;
    if (char === '"')
      return char + escapedText.replace(/["]/g, "\\\"") + char;
    if (char === "`")
      return char + escapedText.replace(/[`]/g, "\\`") + char;
    throw new Error("Invalid escape char");
  }
  function toTitleCase(name) {
    return name.charAt(0).toUpperCase() + name.substring(1);
  }
  function toSnakeCase(name) {
    return name.replace(/([a-z0-9])([A-Z])/g, "$1_$2").replace(/([A-Z])([A-Z][a-z])/g, "$1_$2").toLowerCase();
  }
  function normalizeEscapedRegexQuotes(source) {
    return source.replace(/(^|[^\\])(\\\\)*\\(['"`])/g, "$1$2$3");
  }
  function escapeRegexForSelector(re) {
    if (re.unicode || re.unicodeSets)
      return String(re);
    return String(re).replace(/(^|[^\\])(\\\\)*(["'`])/g, "$1$2\\$3").replace(/>>/g, "\\>\\>");
  }
  function escapeForTextSelector(text, exact) {
    if (typeof text !== "string")
      return escapeRegexForSelector(text);
    return `${JSON.stringify(text)}${exact ? "s" : "i"}`;
  }
  function escapeForAttributeSelector(value, exact) {
    if (typeof value !== "string")
      return escapeRegexForSelector(value);
    return `"${value.replace(/\\/g, "\\\\").replace(/["]/g, "\\\"")}"${exact ? "s" : "i"}`;
  }
  function escapeRegExp(s) {
    return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  }
  function longestCommonSubstring(s1, s2) {
    const n = s1.length;
    const m = s2.length;
    let maxLen = 0;
    let endingIndex = 0;
    const dp = Array(n + 1).fill(null).map(() => Array(m + 1).fill(0));
    for (let i = 1;i <= n; i++) {
      for (let j = 1;j <= m; j++) {
        if (s1[i - 1] === s2[j - 1]) {
          dp[i][j] = dp[i - 1][j - 1] + 1;
          if (dp[i][j] > maxLen) {
            maxLen = dp[i][j];
            endingIndex = i;
          }
        }
      }
    }
    return s1.slice(endingIndex - maxLen, endingIndex);
  }
  var ansiRegex = new RegExp("([\\u001B\\u009B][[\\]()#?]*(?:(?:(?:[a-zA-Z\\d]*(?:;[-a-zA-Z\\d\\/#&.:=?%@~_]*)*)?\\u0007)|(?:(?:\\d{0,4}(?:;\\d{0,4})*)?[\\dA-PR-TZcf-ntqry=><~])))", "g");

  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/yaml.ts
  function yamlEscapeKeyIfNeeded(str) {
    if (!yamlStringNeedsQuotes(str))
      return str;
    return `'` + str.replace(/'/g, `''`) + `'`;
  }
  function yamlEscapeValueIfNeeded(str) {
    if (!yamlStringNeedsQuotes(str))
      return str;
    return '"' + str.replace(/[\\"\x00-\x1f\x7f-\x9f]/g, (c) => {
      switch (c) {
        case "\\":
          return "\\\\";
        case '"':
          return "\\\"";
        case "\b":
          return "\\b";
        case "\f":
          return "\\f";
        case `
`:
          return "\\n";
        case "\r":
          return "\\r";
        case "\t":
          return "\\t";
        default:
          const code = c.charCodeAt(0);
          return "\\x" + code.toString(16).padStart(2, "0");
      }
    }) + '"';
  }
  function yamlStringNeedsQuotes(str) {
    if (str.length === 0)
      return true;
    if (/^\s|\s$/.test(str))
      return true;
    if (/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/.test(str))
      return true;
    if (/^-/.test(str))
      return true;
    if (/[\n:](\s|$)/.test(str))
      return true;
    if (/\s#/.test(str))
      return true;
    if (/[\n\r]/.test(str))
      return true;
    if (/^[&*\],?!>|@"'#%]/.test(str))
      return true;
    if (/[{}`]/.test(str))
      return true;
    if (/^\[/.test(str))
      return true;
    if (!isNaN(Number(str)) || ["y", "n", "yes", "no", "true", "false", "on", "off", "null"].includes(str.toLowerCase()))
      return true;
    return false;
  }

  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/ariaSnapshotRenderer.ts
  function renderAriaSnapshotAsYaml(snapshot, options = {}) {
    const lines = [];
    const includeText = options.convertStringsToRegex ? textContributesInfo : () => true;
    const renderString = options.convertStringsToRegex ? convertToBestGuessRegex : (str) => str;
    const visitText = (text, depth) => {
      const escaped = yamlEscapeValueIfNeeded(renderString(text));
      if (escaped)
        lines.push(indent(depth) + "- text: " + escaped);
    };
    const createKey = (node) => {
      let key = node.role;
      if (node.name && node.name.length <= 900) {
        const name = renderString(node.name);
        if (name) {
          const isRegex = options.convertStringsToRegex && name !== node.name;
          key += " " + (isRegex ? name : JSON.stringify(name));
        }
      }
      if (node.checked === "mixed")
        key += ` [checked=mixed]`;
      if (node.checked === true)
        key += ` [checked]`;
      if (node.disabled)
        key += ` [disabled]`;
      if (node.expanded)
        key += ` [expanded]`;
      if (node.active)
        key += ` [active]`;
      if (node.invalid === "grammar" || node.invalid === "spelling")
        key += ` [invalid=${node.invalid}]`;
      if (node.invalid === true)
        key += ` [invalid]`;
      if (node.level)
        key += ` [level=${node.level}]`;
      if (node.pressed === "mixed")
        key += ` [pressed=mixed]`;
      if (node.pressed === true)
        key += ` [pressed]`;
      if (node.selected === true)
        key += ` [selected]`;
      if (node.ariaHidden)
        key += ` [aria-hidden]`;
      if (node.ref) {
        key += ` [ref=${node.ref}]`;
        if (node.cursor === "pointer")
          key += " [cursor=pointer]";
      }
      if (node.box)
        key += ` [box=${node.box.x},${node.box.y},${node.box.width},${node.box.height}]`;
      return key;
    };
    const visit = (node, depth) => {
      if (node.role === "text") {
        visitText(node.text || "", depth);
        return;
      }
      options.lineToNode?.set(lines.length, node);
      const escapedKey = indent(depth) + "- " + yamlEscapeKeyIfNeeded(createKey(node));
      const props = [];
      if (node.url !== undefined)
        props.push(["url", node.url]);
      if (node.placeholder !== undefined)
        props.push(["placeholder", node.placeholder]);
      if (node.text === undefined && !props.length && !node.children?.length) {
        lines.push(escapedKey);
      } else if (node.text !== undefined && !props.length) {
        if (includeText(node, node.text))
          lines.push(escapedKey + ": " + yamlEscapeValueIfNeeded(renderString(node.text)));
        else
          lines.push(escapedKey);
      } else {
        lines.push(escapedKey + ":");
        for (const [name, value] of props)
          lines.push(indent(depth + 1) + "- /" + name + ": " + yamlEscapeValueIfNeeded(value));
        if (node.text !== undefined) {
          visitText(includeText(node, node.text) ? node.text : "", depth + 1);
        } else {
          for (const child of node.children || []) {
            if (typeof child === "string")
              visitText(includeText(node, child) ? child : "", depth + 1);
            else
              visit(child, depth + 1);
          }
        }
      }
    };
    for (const node of snapshot)
      visit(node, 0);
    return lines.join(`
`);
  }
  function indent(depth) {
    return "  ".repeat(depth);
  }
  function convertToBestGuessRegex(text) {
    const dynamicContent = [
      { regex: /\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b/, replacement: "[0-9a-fA-F-]+" },
      { regex: /\b[\d,.]+[bkmBKM]+\b/, replacement: "[\\d,.]+[bkmBKM]+" },
      { regex: /\b\d+[hmsp]+\b/, replacement: "\\d+[hmsp]+" },
      { regex: /\b[\d,.]+[hmsp]+\b/, replacement: "[\\d,.]+[hmsp]+" },
      { regex: /\b\d+,\d+\b/, replacement: "\\d+,\\d+" },
      { regex: /\b\d+\.\d{2,}\b/, replacement: "\\d+\\.\\d+" },
      { regex: /\b\d{2,}\.\d+\b/, replacement: "\\d+\\.\\d+" },
      { regex: /\b\d{2,}\b/, replacement: "\\d+" }
    ];
    let pattern = "";
    let lastIndex = 0;
    const combinedRegex = new RegExp(dynamicContent.map((r) => "(" + r.regex.source + ")").join("|"), "g");
    text.replace(combinedRegex, (match, ...args) => {
      const offset = args[args.length - 2];
      const groups = args.slice(0, -2);
      pattern += escapeRegExp(text.slice(lastIndex, offset));
      for (let i = 0;i < groups.length; i++) {
        if (groups[i]) {
          const { replacement } = dynamicContent[i];
          pattern += replacement;
          break;
        }
      }
      lastIndex = offset + match.length;
      return match;
    });
    if (!pattern)
      return text;
    pattern += escapeRegExp(text.slice(lastIndex));
    return String(new RegExp(pattern));
  }
  function textContributesInfo(node, text) {
    if (!text.length)
      return false;
    if (!node.name)
      return true;
    const substr = text.length <= 200 && node.name.length <= 200 ? longestCommonSubstring(text, node.name) : "";
    let filtered = text;
    while (substr && filtered.includes(substr))
      filtered = filtered.replace(substr, "");
    return filtered.trim().length / text.length > 0.1;
  }
  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/cssTokenizer.ts
  var between = function(num, first, last) {
    return num >= first && num <= last;
  };
  function digit(code) {
    return between(code, 48, 57);
  }
  function hexdigit(code) {
    return digit(code) || between(code, 65, 70) || between(code, 97, 102);
  }
  function uppercaseletter(code) {
    return between(code, 65, 90);
  }
  function lowercaseletter(code) {
    return between(code, 97, 122);
  }
  function letter(code) {
    return uppercaseletter(code) || lowercaseletter(code);
  }
  function nonascii(code) {
    return code >= 128;
  }
  function namestartchar(code) {
    return letter(code) || nonascii(code) || code === 95;
  }
  function namechar(code) {
    return namestartchar(code) || digit(code) || code === 45;
  }
  function nonprintable(code) {
    return between(code, 0, 8) || code === 11 || between(code, 14, 31) || code === 127;
  }
  function newline(code) {
    return code === 10;
  }
  function whitespace(code) {
    return newline(code) || code === 9 || code === 32;
  }
  var maximumallowedcodepoint = 1114111;

  class InvalidCharacterError extends Error {
    constructor(message) {
      super(message);
      this.name = "InvalidCharacterError";
    }
  }
  function preprocess(str) {
    const codepoints = [];
    for (let i = 0;i < str.length; i++) {
      let code = str.charCodeAt(i);
      if (code === 13 && str.charCodeAt(i + 1) === 10) {
        code = 10;
        i++;
      }
      if (code === 13 || code === 12)
        code = 10;
      if (code === 0)
        code = 65533;
      if (between(code, 55296, 56319) && between(str.charCodeAt(i + 1), 56320, 57343)) {
        const lead = code - 55296;
        const trail = str.charCodeAt(i + 1) - 56320;
        code = Math.pow(2, 16) + lead * Math.pow(2, 10) + trail;
        i++;
      }
      codepoints.push(code);
    }
    return codepoints;
  }
  function stringFromCode(code) {
    if (code <= 65535)
      return String.fromCharCode(code);
    code -= Math.pow(2, 16);
    const lead = Math.floor(code / Math.pow(2, 10)) + 55296;
    const trail = code % Math.pow(2, 10) + 56320;
    return String.fromCharCode(lead) + String.fromCharCode(trail);
  }
  function tokenize(str1) {
    const str = preprocess(str1);
    let i = -1;
    const tokens = [];
    let code;
    let line = 0;
    let column = 0;
    let lastLineLength = 0;
    const incrLineno = function() {
      line += 1;
      lastLineLength = column;
      column = 0;
    };
    const locStart = { line, column };
    const codepoint = function(i) {
      if (i >= str.length)
        return -1;
      return str[i];
    };
    const next = function(num) {
      if (num === undefined)
        num = 1;
      if (num > 3)
        throw "Spec Error: no more than three codepoints of lookahead.";
      return codepoint(i + num);
    };
    const consume = function(num) {
      if (num === undefined)
        num = 1;
      i += num;
      code = codepoint(i);
      if (newline(code))
        incrLineno();
      else
        column += num;
      return true;
    };
    const reconsume = function() {
      i -= 1;
      if (newline(code)) {
        line -= 1;
        column = lastLineLength;
      } else {
        column -= 1;
      }
      locStart.line = line;
      locStart.column = column;
      return true;
    };
    const eof = function(codepoint) {
      if (codepoint === undefined)
        codepoint = code;
      return codepoint === -1;
    };
    const donothing = function() {};
    const parseerror = function() {};
    const consumeAToken = function() {
      consumeComments();
      consume();
      if (whitespace(code)) {
        while (whitespace(next()))
          consume();
        return new WhitespaceToken;
      } else if (code === 34) {
        return consumeAStringToken();
      } else if (code === 35) {
        if (namechar(next()) || areAValidEscape(next(1), next(2))) {
          const token = new HashToken("");
          if (wouldStartAnIdentifier(next(1), next(2), next(3)))
            token.type = "id";
          token.value = consumeAName();
          return token;
        } else {
          return new DelimToken(code);
        }
      } else if (code === 36) {
        if (next() === 61) {
          consume();
          return new SuffixMatchToken;
        } else {
          return new DelimToken(code);
        }
      } else if (code === 39) {
        return consumeAStringToken();
      } else if (code === 40) {
        return new OpenParenToken;
      } else if (code === 41) {
        return new CloseParenToken;
      } else if (code === 42) {
        if (next() === 61) {
          consume();
          return new SubstringMatchToken;
        } else {
          return new DelimToken(code);
        }
      } else if (code === 43) {
        if (startsWithANumber()) {
          reconsume();
          return consumeANumericToken();
        } else {
          return new DelimToken(code);
        }
      } else if (code === 44) {
        return new CommaToken;
      } else if (code === 45) {
        if (startsWithANumber()) {
          reconsume();
          return consumeANumericToken();
        } else if (next(1) === 45 && next(2) === 62) {
          consume(2);
          return new CDCToken;
        } else if (startsWithAnIdentifier()) {
          reconsume();
          return consumeAnIdentlikeToken();
        } else {
          return new DelimToken(code);
        }
      } else if (code === 46) {
        if (startsWithANumber()) {
          reconsume();
          return consumeANumericToken();
        } else {
          return new DelimToken(code);
        }
      } else if (code === 58) {
        return new ColonToken;
      } else if (code === 59) {
        return new SemicolonToken;
      } else if (code === 60) {
        if (next(1) === 33 && next(2) === 45 && next(3) === 45) {
          consume(3);
          return new CDOToken;
        } else {
          return new DelimToken(code);
        }
      } else if (code === 64) {
        if (wouldStartAnIdentifier(next(1), next(2), next(3)))
          return new AtKeywordToken(consumeAName());
        else
          return new DelimToken(code);
      } else if (code === 91) {
        return new OpenSquareToken;
      } else if (code === 92) {
        if (startsWithAValidEscape()) {
          reconsume();
          return consumeAnIdentlikeToken();
        } else {
          parseerror();
          return new DelimToken(code);
        }
      } else if (code === 93) {
        return new CloseSquareToken;
      } else if (code === 94) {
        if (next() === 61) {
          consume();
          return new PrefixMatchToken;
        } else {
          return new DelimToken(code);
        }
      } else if (code === 123) {
        return new OpenCurlyToken;
      } else if (code === 124) {
        if (next() === 61) {
          consume();
          return new DashMatchToken;
        } else if (next() === 124) {
          consume();
          return new ColumnToken;
        } else {
          return new DelimToken(code);
        }
      } else if (code === 125) {
        return new CloseCurlyToken;
      } else if (code === 126) {
        if (next() === 61) {
          consume();
          return new IncludeMatchToken;
        } else {
          return new DelimToken(code);
        }
      } else if (digit(code)) {
        reconsume();
        return consumeANumericToken();
      } else if (namestartchar(code)) {
        reconsume();
        return consumeAnIdentlikeToken();
      } else if (eof()) {
        return new EOFToken;
      } else {
        return new DelimToken(code);
      }
    };
    const consumeComments = function() {
      while (next(1) === 47 && next(2) === 42) {
        consume(2);
        while (true) {
          consume();
          if (code === 42 && next() === 47) {
            consume();
            break;
          } else if (eof()) {
            parseerror();
            return;
          }
        }
      }
    };
    const consumeANumericToken = function() {
      const num = consumeANumber();
      if (wouldStartAnIdentifier(next(1), next(2), next(3))) {
        const token = new DimensionToken;
        token.value = num.value;
        token.repr = num.repr;
        token.type = num.type;
        token.unit = consumeAName();
        return token;
      } else if (next() === 37) {
        consume();
        const token = new PercentageToken;
        token.value = num.value;
        token.repr = num.repr;
        return token;
      } else {
        const token = new NumberToken;
        token.value = num.value;
        token.repr = num.repr;
        token.type = num.type;
        return token;
      }
    };
    const consumeAnIdentlikeToken = function() {
      const str = consumeAName();
      if (str.toLowerCase() === "url" && next() === 40) {
        consume();
        while (whitespace(next(1)) && whitespace(next(2)))
          consume();
        if (next() === 34 || next() === 39)
          return new FunctionToken(str);
        else if (whitespace(next()) && (next(2) === 34 || next(2) === 39))
          return new FunctionToken(str);
        else
          return consumeAURLToken();
      } else if (next() === 40) {
        consume();
        return new FunctionToken(str);
      } else {
        return new IdentToken(str);
      }
    };
    const consumeAStringToken = function(endingCodePoint) {
      if (endingCodePoint === undefined)
        endingCodePoint = code;
      let string = "";
      while (consume()) {
        if (code === endingCodePoint || eof()) {
          return new StringToken(string);
        } else if (newline(code)) {
          parseerror();
          reconsume();
          return new BadStringToken;
        } else if (code === 92) {
          if (eof(next()))
            donothing();
          else if (newline(next()))
            consume();
          else
            string += stringFromCode(consumeEscape());
        } else {
          string += stringFromCode(code);
        }
      }
      throw new Error("Internal error");
    };
    const consumeAURLToken = function() {
      const token = new URLToken("");
      while (whitespace(next()))
        consume();
      if (eof(next()))
        return token;
      while (consume()) {
        if (code === 41 || eof()) {
          return token;
        } else if (whitespace(code)) {
          while (whitespace(next()))
            consume();
          if (next() === 41 || eof(next())) {
            consume();
            return token;
          } else {
            consumeTheRemnantsOfABadURL();
            return new BadURLToken;
          }
        } else if (code === 34 || code === 39 || code === 40 || nonprintable(code)) {
          parseerror();
          consumeTheRemnantsOfABadURL();
          return new BadURLToken;
        } else if (code === 92) {
          if (startsWithAValidEscape()) {
            token.value += stringFromCode(consumeEscape());
          } else {
            parseerror();
            consumeTheRemnantsOfABadURL();
            return new BadURLToken;
          }
        } else {
          token.value += stringFromCode(code);
        }
      }
      throw new Error("Internal error");
    };
    const consumeEscape = function() {
      consume();
      if (hexdigit(code)) {
        const digits = [code];
        for (let total = 0;total < 5; total++) {
          if (hexdigit(next())) {
            consume();
            digits.push(code);
          } else {
            break;
          }
        }
        if (whitespace(next()))
          consume();
        let value = parseInt(digits.map(function(x) {
          return String.fromCharCode(x);
        }).join(""), 16);
        if (value > maximumallowedcodepoint)
          value = 65533;
        return value;
      } else if (eof()) {
        return 65533;
      } else {
        return code;
      }
    };
    const areAValidEscape = function(c1, c2) {
      if (c1 !== 92)
        return false;
      if (newline(c2))
        return false;
      return true;
    };
    const startsWithAValidEscape = function() {
      return areAValidEscape(code, next());
    };
    const wouldStartAnIdentifier = function(c1, c2, c3) {
      if (c1 === 45)
        return namestartchar(c2) || c2 === 45 || areAValidEscape(c2, c3);
      else if (namestartchar(c1))
        return true;
      else if (c1 === 92)
        return areAValidEscape(c1, c2);
      else
        return false;
    };
    const startsWithAnIdentifier = function() {
      return wouldStartAnIdentifier(code, next(1), next(2));
    };
    const wouldStartANumber = function(c1, c2, c3) {
      if (c1 === 43 || c1 === 45) {
        if (digit(c2))
          return true;
        if (c2 === 46 && digit(c3))
          return true;
        return false;
      } else if (c1 === 46) {
        if (digit(c2))
          return true;
        return false;
      } else if (digit(c1)) {
        return true;
      } else {
        return false;
      }
    };
    const startsWithANumber = function() {
      return wouldStartANumber(code, next(1), next(2));
    };
    const consumeAName = function() {
      let result = "";
      while (consume()) {
        if (namechar(code)) {
          result += stringFromCode(code);
        } else if (startsWithAValidEscape()) {
          result += stringFromCode(consumeEscape());
        } else {
          reconsume();
          return result;
        }
      }
      throw new Error("Internal parse error");
    };
    const consumeANumber = function() {
      let repr = "";
      let type = "integer";
      if (next() === 43 || next() === 45) {
        consume();
        repr += stringFromCode(code);
      }
      while (digit(next())) {
        consume();
        repr += stringFromCode(code);
      }
      if (next(1) === 46 && digit(next(2))) {
        consume();
        repr += stringFromCode(code);
        consume();
        repr += stringFromCode(code);
        type = "number";
        while (digit(next())) {
          consume();
          repr += stringFromCode(code);
        }
      }
      const c1 = next(1);
      const c2 = next(2);
      const c3 = next(3);
      if ((c1 === 69 || c1 === 101) && digit(c2)) {
        consume();
        repr += stringFromCode(code);
        consume();
        repr += stringFromCode(code);
        type = "number";
        while (digit(next())) {
          consume();
          repr += stringFromCode(code);
        }
      } else if ((c1 === 69 || c1 === 101) && (c2 === 43 || c2 === 45) && digit(c3)) {
        consume();
        repr += stringFromCode(code);
        consume();
        repr += stringFromCode(code);
        consume();
        repr += stringFromCode(code);
        type = "number";
        while (digit(next())) {
          consume();
          repr += stringFromCode(code);
        }
      }
      const value = convertAStringToANumber(repr);
      return { type, value, repr };
    };
    const convertAStringToANumber = function(string) {
      return +string;
    };
    const consumeTheRemnantsOfABadURL = function() {
      while (consume()) {
        if (code === 41 || eof()) {
          return;
        } else if (startsWithAValidEscape()) {
          consumeEscape();
          donothing();
        } else {
          donothing();
        }
      }
    };
    let iterationCount = 0;
    while (!eof(next())) {
      tokens.push(consumeAToken());
      iterationCount++;
      if (iterationCount > str.length * 2)
        throw new Error("I'm infinite-looping!");
    }
    return tokens;
  }

  class CSSParserToken {
    tokenType = "";
    value;
    toJSON() {
      return { token: this.tokenType };
    }
    toString() {
      return this.tokenType;
    }
    toSource() {
      return "" + this;
    }
  }

  class BadStringToken extends CSSParserToken {
    tokenType = "BADSTRING";
  }

  class BadURLToken extends CSSParserToken {
    tokenType = "BADURL";
  }

  class WhitespaceToken extends CSSParserToken {
    tokenType = "WHITESPACE";
    toString() {
      return "WS";
    }
    toSource() {
      return " ";
    }
  }

  class CDOToken extends CSSParserToken {
    tokenType = "CDO";
    toSource() {
      return "<!--";
    }
  }

  class CDCToken extends CSSParserToken {
    tokenType = "CDC";
    toSource() {
      return "-->";
    }
  }

  class ColonToken extends CSSParserToken {
    tokenType = ":";
  }

  class SemicolonToken extends CSSParserToken {
    tokenType = ";";
  }

  class CommaToken extends CSSParserToken {
    tokenType = ",";
  }

  class GroupingToken extends CSSParserToken {
    value = "";
    mirror = "";
  }

  class OpenCurlyToken extends GroupingToken {
    tokenType = "{";
    constructor() {
      super();
      this.value = "{";
      this.mirror = "}";
    }
  }

  class CloseCurlyToken extends GroupingToken {
    tokenType = "}";
    constructor() {
      super();
      this.value = "}";
      this.mirror = "{";
    }
  }

  class OpenSquareToken extends GroupingToken {
    tokenType = "[";
    constructor() {
      super();
      this.value = "[";
      this.mirror = "]";
    }
  }

  class CloseSquareToken extends GroupingToken {
    tokenType = "]";
    constructor() {
      super();
      this.value = "]";
      this.mirror = "[";
    }
  }

  class OpenParenToken extends GroupingToken {
    tokenType = "(";
    constructor() {
      super();
      this.value = "(";
      this.mirror = ")";
    }
  }

  class CloseParenToken extends GroupingToken {
    tokenType = ")";
    constructor() {
      super();
      this.value = ")";
      this.mirror = "(";
    }
  }

  class IncludeMatchToken extends CSSParserToken {
    tokenType = "~=";
  }

  class DashMatchToken extends CSSParserToken {
    tokenType = "|=";
  }

  class PrefixMatchToken extends CSSParserToken {
    tokenType = "^=";
  }

  class SuffixMatchToken extends CSSParserToken {
    tokenType = "$=";
  }

  class SubstringMatchToken extends CSSParserToken {
    tokenType = "*=";
  }

  class ColumnToken extends CSSParserToken {
    tokenType = "||";
  }

  class EOFToken extends CSSParserToken {
    tokenType = "EOF";
    toSource() {
      return "";
    }
  }

  class DelimToken extends CSSParserToken {
    tokenType = "DELIM";
    value = "";
    constructor(code) {
      super();
      this.value = stringFromCode(code);
    }
    toString() {
      return "DELIM(" + this.value + ")";
    }
    toJSON() {
      const json = this.constructor.prototype.constructor.prototype.toJSON.call(this);
      json.value = this.value;
      return json;
    }
    toSource() {
      if (this.value === "\\")
        return "\\\n";
      else
        return this.value;
    }
  }

  class StringValuedToken extends CSSParserToken {
    value = "";
    ASCIIMatch(str) {
      return this.value.toLowerCase() === str.toLowerCase();
    }
    toJSON() {
      const json = this.constructor.prototype.constructor.prototype.toJSON.call(this);
      json.value = this.value;
      return json;
    }
  }

  class IdentToken extends StringValuedToken {
    constructor(val) {
      super();
      this.value = val;
    }
    tokenType = "IDENT";
    toString() {
      return "IDENT(" + this.value + ")";
    }
    toSource() {
      return escapeIdent(this.value);
    }
  }

  class FunctionToken extends StringValuedToken {
    tokenType = "FUNCTION";
    mirror;
    constructor(val) {
      super();
      this.value = val;
      this.mirror = ")";
    }
    toString() {
      return "FUNCTION(" + this.value + ")";
    }
    toSource() {
      return escapeIdent(this.value) + "(";
    }
  }

  class AtKeywordToken extends StringValuedToken {
    tokenType = "AT-KEYWORD";
    constructor(val) {
      super();
      this.value = val;
    }
    toString() {
      return "AT(" + this.value + ")";
    }
    toSource() {
      return "@" + escapeIdent(this.value);
    }
  }

  class HashToken extends StringValuedToken {
    tokenType = "HASH";
    type;
    constructor(val) {
      super();
      this.value = val;
      this.type = "unrestricted";
    }
    toString() {
      return "HASH(" + this.value + ")";
    }
    toJSON() {
      const json = this.constructor.prototype.constructor.prototype.toJSON.call(this);
      json.value = this.value;
      json.type = this.type;
      return json;
    }
    toSource() {
      if (this.type === "id")
        return "#" + escapeIdent(this.value);
      else
        return "#" + escapeHash(this.value);
    }
  }

  class StringToken extends StringValuedToken {
    tokenType = "STRING";
    constructor(val) {
      super();
      this.value = val;
    }
    toString() {
      return '"' + escapeString(this.value) + '"';
    }
  }

  class URLToken extends StringValuedToken {
    tokenType = "URL";
    constructor(val) {
      super();
      this.value = val;
    }
    toString() {
      return "URL(" + this.value + ")";
    }
    toSource() {
      return 'url("' + escapeString(this.value) + '")';
    }
  }

  class NumberToken extends CSSParserToken {
    tokenType = "NUMBER";
    type;
    repr;
    constructor() {
      super();
      this.type = "integer";
      this.repr = "";
    }
    toString() {
      if (this.type === "integer")
        return "INT(" + this.value + ")";
      return "NUMBER(" + this.value + ")";
    }
    toJSON() {
      const json = super.toJSON();
      json.value = this.value;
      json.type = this.type;
      json.repr = this.repr;
      return json;
    }
    toSource() {
      return this.repr;
    }
  }

  class PercentageToken extends CSSParserToken {
    tokenType = "PERCENTAGE";
    repr;
    constructor() {
      super();
      this.repr = "";
    }
    toString() {
      return "PERCENTAGE(" + this.value + ")";
    }
    toJSON() {
      const json = this.constructor.prototype.constructor.prototype.toJSON.call(this);
      json.value = this.value;
      json.repr = this.repr;
      return json;
    }
    toSource() {
      return this.repr + "%";
    }
  }

  class DimensionToken extends CSSParserToken {
    tokenType = "DIMENSION";
    type;
    repr;
    unit;
    constructor() {
      super();
      this.type = "integer";
      this.repr = "";
      this.unit = "";
    }
    toString() {
      return "DIM(" + this.value + "," + this.unit + ")";
    }
    toJSON() {
      const json = this.constructor.prototype.constructor.prototype.toJSON.call(this);
      json.value = this.value;
      json.type = this.type;
      json.repr = this.repr;
      json.unit = this.unit;
      return json;
    }
    toSource() {
      const source = this.repr;
      let unit = escapeIdent(this.unit);
      if (unit[0].toLowerCase() === "e" && (unit[1] === "-" || between(unit.charCodeAt(1), 48, 57))) {
        unit = "\\65 " + unit.slice(1, unit.length);
      }
      return source + unit;
    }
  }
  function escapeIdent(string) {
    string = "" + string;
    let result = "";
    const firstcode = string.charCodeAt(0);
    for (let i = 0;i < string.length; i++) {
      const code = string.charCodeAt(i);
      if (code === 0)
        throw new InvalidCharacterError("Invalid character: the input contains U+0000.");
      if (between(code, 1, 31) || code === 127 || i === 0 && between(code, 48, 57) || i === 1 && between(code, 48, 57) && firstcode === 45)
        result += "\\" + code.toString(16) + " ";
      else if (code >= 128 || code === 45 || code === 95 || between(code, 48, 57) || between(code, 65, 90) || between(code, 97, 122))
        result += string[i];
      else
        result += "\\" + string[i];
    }
    return result;
  }
  function escapeHash(string) {
    string = "" + string;
    let result = "";
    for (let i = 0;i < string.length; i++) {
      const code = string.charCodeAt(i);
      if (code === 0)
        throw new InvalidCharacterError("Invalid character: the input contains U+0000.");
      if (code >= 128 || code === 45 || code === 95 || between(code, 48, 57) || between(code, 65, 90) || between(code, 97, 122))
        result += string[i];
      else
        result += "\\" + code.toString(16) + " ";
    }
    return result;
  }
  function escapeString(string) {
    string = "" + string;
    let result = "";
    for (let i = 0;i < string.length; i++) {
      const code = string.charCodeAt(i);
      if (code === 0)
        throw new InvalidCharacterError("Invalid character: the input contains U+0000.");
      if (between(code, 1, 31) || code === 127)
        result += "\\" + code.toString(16) + " ";
      else if (code === 34 || code === 92)
        result += "\\" + string[i];
      else
        result += string[i];
    }
    return result;
  }

  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/cssParser.ts
  class InvalidSelectorError extends Error {
  }
  function parseCSS(selector, customNames) {
    let tokens;
    try {
      tokens = tokenize(selector);
      if (!(tokens[tokens.length - 1] instanceof EOFToken))
        tokens.push(new EOFToken);
    } catch (e) {
      const newMessage = e.message + ` while parsing css selector "${selector}". Did you mean to CSS.escape it?`;
      const index = (e.stack || "").indexOf(e.message);
      if (index !== -1)
        e.stack = e.stack.substring(0, index) + newMessage + e.stack.substring(index + e.message.length);
      e.message = newMessage;
      throw e;
    }
    const unsupportedToken = tokens.find((token) => {
      return token instanceof AtKeywordToken || token instanceof BadStringToken || token instanceof BadURLToken || token instanceof ColumnToken || token instanceof CDOToken || token instanceof CDCToken || token instanceof SemicolonToken || token instanceof OpenCurlyToken || token instanceof CloseCurlyToken || token instanceof URLToken || token instanceof PercentageToken;
    });
    if (unsupportedToken)
      throw new InvalidSelectorError(`Unsupported token "${unsupportedToken.toSource()}" while parsing css selector "${selector}". Did you mean to CSS.escape it?`);
    let pos = 0;
    const names = new Set;
    function unexpected() {
      return new InvalidSelectorError(`Unexpected token "${tokens[pos].toSource()}" while parsing css selector "${selector}". Did you mean to CSS.escape it?`);
    }
    function skipWhitespace() {
      while (tokens[pos] instanceof WhitespaceToken)
        pos++;
    }
    function isIdent(p = pos) {
      return tokens[p] instanceof IdentToken;
    }
    function isString(p = pos) {
      return tokens[p] instanceof StringToken;
    }
    function isNumber(p = pos) {
      return tokens[p] instanceof NumberToken;
    }
    function isComma(p = pos) {
      return tokens[p] instanceof CommaToken;
    }
    function isOpenParen(p = pos) {
      return tokens[p] instanceof OpenParenToken;
    }
    function isCloseParen(p = pos) {
      return tokens[p] instanceof CloseParenToken;
    }
    function isFunction(p = pos) {
      return tokens[p] instanceof FunctionToken;
    }
    function isStar(p = pos) {
      return tokens[p] instanceof DelimToken && tokens[p].value === "*";
    }
    function isEOF(p = pos) {
      return tokens[p] instanceof EOFToken;
    }
    function isClauseCombinator(p = pos) {
      return tokens[p] instanceof DelimToken && [">", "+", "~"].includes(tokens[p].value);
    }
    function isSelectorClauseEnd(p = pos) {
      return isComma(p) || isCloseParen(p) || isEOF(p) || isClauseCombinator(p) || tokens[p] instanceof WhitespaceToken;
    }
    function consumeFunctionArguments() {
      const result = [consumeArgument()];
      while (true) {
        skipWhitespace();
        if (!isComma())
          break;
        pos++;
        result.push(consumeArgument());
      }
      return result;
    }
    function consumeArgument() {
      skipWhitespace();
      if (isNumber())
        return tokens[pos++].value;
      if (isString())
        return tokens[pos++].value;
      return consumeComplexSelector();
    }
    function consumeComplexSelector() {
      const result = { simples: [] };
      skipWhitespace();
      if (isClauseCombinator()) {
        result.simples.push({ selector: { functions: [{ name: "scope", args: [] }] }, combinator: "" });
      } else {
        result.simples.push({ selector: consumeSimpleSelector(), combinator: "" });
      }
      while (true) {
        skipWhitespace();
        if (isClauseCombinator()) {
          result.simples[result.simples.length - 1].combinator = tokens[pos++].value;
          skipWhitespace();
        } else if (isSelectorClauseEnd()) {
          break;
        }
        result.simples.push({ combinator: "", selector: consumeSimpleSelector() });
      }
      return result;
    }
    function consumeSimpleSelector() {
      let rawCSSString = "";
      const functions = [];
      while (!isSelectorClauseEnd()) {
        if (isIdent() || isStar()) {
          rawCSSString += tokens[pos++].toSource();
        } else if (tokens[pos] instanceof HashToken) {
          rawCSSString += tokens[pos++].toSource();
        } else if (tokens[pos] instanceof DelimToken && tokens[pos].value === ".") {
          pos++;
          if (isIdent())
            rawCSSString += "." + tokens[pos++].toSource();
          else
            throw unexpected();
        } else if (tokens[pos] instanceof ColonToken) {
          pos++;
          if (isIdent()) {
            if (!customNames.has(tokens[pos].value.toLowerCase())) {
              rawCSSString += ":" + tokens[pos++].toSource();
            } else {
              const name = tokens[pos++].value.toLowerCase();
              functions.push({ name, args: [] });
              names.add(name);
            }
          } else if (isFunction()) {
            const name = tokens[pos++].value.toLowerCase();
            if (!customNames.has(name)) {
              rawCSSString += `:${name}(${consumeBuiltinFunctionArguments()})`;
            } else {
              functions.push({ name, args: consumeFunctionArguments() });
              names.add(name);
            }
            skipWhitespace();
            if (!isCloseParen())
              throw unexpected();
            pos++;
          } else {
            throw unexpected();
          }
        } else if (tokens[pos] instanceof OpenSquareToken) {
          rawCSSString += "[";
          pos++;
          while (!(tokens[pos] instanceof CloseSquareToken) && !isEOF())
            rawCSSString += tokens[pos++].toSource();
          if (!(tokens[pos] instanceof CloseSquareToken))
            throw unexpected();
          rawCSSString += "]";
          pos++;
        } else {
          throw unexpected();
        }
      }
      if (!rawCSSString && !functions.length)
        throw unexpected();
      return { css: rawCSSString || undefined, functions };
    }
    function consumeBuiltinFunctionArguments() {
      let s = "";
      let balance = 1;
      while (!isEOF()) {
        if (isOpenParen() || isFunction())
          balance++;
        if (isCloseParen())
          balance--;
        if (!balance)
          break;
        s += tokens[pos++].toSource();
      }
      return s;
    }
    const result = consumeFunctionArguments();
    if (!isEOF())
      throw unexpected();
    if (result.some((arg) => typeof arg !== "object" || !("simples" in arg)))
      throw new InvalidSelectorError(`Error while parsing css selector "${selector}". Did you mean to CSS.escape it?`);
    return { selector: result, names: Array.from(names) };
  }

  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/selectorParser.ts
  var kNestedSelectorNames = new Set(["internal:has", "internal:has-not", "internal:and", "internal:or", "internal:chain", "left-of", "right-of", "above", "below", "near"]);
  var kNestedSelectorNamesWithDistance = new Set(["left-of", "right-of", "above", "below", "near"]);
  var customCSSNames = new Set(["not", "is", "where", "has", "scope", "light", "visible", "text", "text-matches", "text-is", "has-text", "above", "below", "right-of", "left-of", "near", "nth-match"]);
  function parseSelector(selector) {
    const parsedStrings = parseSelectorString(selector);
    const parts = [];
    for (const part of parsedStrings.parts) {
      if (part.name === "css" || part.name === "css:light") {
        if (part.name === "css:light")
          part.body = ":light(" + part.body + ")";
        const parsedCSS = parseCSS(part.body, customCSSNames);
        parts.push({
          name: "css",
          body: parsedCSS.selector,
          source: part.body
        });
        continue;
      }
      if (kNestedSelectorNames.has(part.name)) {
        let innerSelector;
        let distance;
        try {
          const unescaped = JSON.parse("[" + part.body + "]");
          if (!Array.isArray(unescaped) || unescaped.length < 1 || unescaped.length > 2 || typeof unescaped[0] !== "string")
            throw new InvalidSelectorError(`Malformed selector: ${part.name}=` + part.body);
          innerSelector = unescaped[0];
          if (unescaped.length === 2) {
            if (typeof unescaped[1] !== "number" || !kNestedSelectorNamesWithDistance.has(part.name))
              throw new InvalidSelectorError(`Malformed selector: ${part.name}=` + part.body);
            distance = unescaped[1];
          }
        } catch (e) {
          throw new InvalidSelectorError(`Malformed selector: ${part.name}=` + part.body);
        }
        const nested = { name: part.name, source: part.body, body: { parsed: parseSelector(innerSelector), distance } };
        const lastFrame = [...nested.body.parsed.parts].reverse().find((part) => part.name === "internal:control" && part.body === "enter-frame");
        const lastFrameIndex = lastFrame ? nested.body.parsed.parts.indexOf(lastFrame) : -1;
        const outerParts = parts[0]?.name === "internal:control" && parts[0].body === "any-frame" ? parts.slice(1) : parts;
        if (lastFrameIndex !== -1 && selectorPartsEqual(nested.body.parsed.parts.slice(0, lastFrameIndex + 1), outerParts.slice(0, lastFrameIndex + 1))) {
          nested.body.parsed.parts.splice(0, lastFrameIndex + 1);
          if (nested.body.parsed.capture !== undefined) {
            if (nested.body.parsed.capture <= lastFrameIndex)
              throw new InvalidSelectorError(`Can not capture the selector before diving into the frame. Only use * after the last frame has been selected`);
            nested.body.parsed.capture -= lastFrameIndex + 1;
          }
        }
        parts.push(nested);
        continue;
      }
      parts.push({ ...part, source: part.body });
    }
    if (kNestedSelectorNames.has(parts[0].name))
      throw new InvalidSelectorError(`"${parts[0].name}" selector cannot be first`);
    return {
      capture: parsedStrings.capture,
      parts
    };
  }
  var kAnyFrameSelector = "internal:control=any-frame";
  function splitSelectorByFrame(selectorText) {
    const selector = parseSelector(selectorText);
    const chunks = [];
    let chunk = {
      parts: []
    };
    let anyFrame = false;
    let chunkStartIndex = 0;
    for (let i = 0;i < selector.parts.length; ++i) {
      const part = selector.parts[i];
      if (part.name === "internal:control" && part.body === "any-frame") {
        if (i !== 0)
          throw new InvalidSelectorError(`"${part.body}" is only allowed as the first selector token, while parsing selector ${selectorText}`);
        anyFrame = true;
        chunkStartIndex = i + 1;
        continue;
      }
      if (part.name === "internal:control" && part.body === "enter-frame") {
        const lastPart = chunk.parts[chunk.parts.length - 1];
        if (!lastPart || lastPart.name === "internal:control" && lastPart.body === "enter-frame")
          throw new InvalidSelectorError("Selector cannot start with entering frame, select the iframe first");
        chunks.push(chunk);
        chunk = { parts: [] };
        chunkStartIndex = i + 1;
        continue;
      }
      if (selector.capture === i)
        chunk.capture = i - chunkStartIndex;
      chunk.parts.push(part);
    }
    if (!chunk.parts.length) {
      if (anyFrame && !chunks.length)
        throw new InvalidSelectorError(`Selector cannot be empty after frameLocator(), while parsing selector ${selectorText}`);
      throw new InvalidSelectorError(`Selector cannot end with entering frame, while parsing selector ${selectorText}`);
    }
    const lastPart = chunk.parts[chunk.parts.length - 1];
    if (lastPart.name === "internal:control" && lastPart.body === "enter-frame")
      throw new InvalidSelectorError(`Selector cannot end with entering frame, while parsing selector ${selectorText}`);
    chunks.push(chunk);
    if (typeof selector.capture === "number" && typeof chunks[chunks.length - 1].capture !== "number")
      throw new InvalidSelectorError(`Can not capture the selector before diving into the frame. Only use * after the last frame has been selected`);
    return { anyFrame, chunks };
  }
  function selectorPartsEqual(list1, list2) {
    return stringifySelector({ parts: list1 }) === stringifySelector({ parts: list2 });
  }
  function stringifySelector(selector, forceEngineName) {
    if (typeof selector === "string")
      return selector;
    return selector.parts.map((p, i) => {
      let includeEngine = true;
      if (!forceEngineName && i !== selector.capture) {
        if (p.name === "css")
          includeEngine = false;
        else if (p.name === "xpath" && (p.source.startsWith("//") || p.source.startsWith("..")))
          includeEngine = false;
      }
      const prefix = includeEngine ? p.name + "=" : "";
      return `${i === selector.capture ? "*" : ""}${prefix}${p.source}`;
    }).join(" >> ");
  }
  function parseSelectorString(selector) {
    let index = 0;
    let quote;
    let start = 0;
    const result = { parts: [] };
    const append = () => {
      const part = selector.substring(start, index).trim();
      const eqIndex = part.indexOf("=");
      let name;
      let body;
      if (eqIndex !== -1 && part.substring(0, eqIndex).trim().match(/^[a-zA-Z_0-9-+:*]+$/)) {
        name = part.substring(0, eqIndex).trim();
        body = part.substring(eqIndex + 1);
      } else if (part.length > 1 && part[0] === '"' && part[part.length - 1] === '"') {
        name = "text";
        body = part;
      } else if (part.length > 1 && part[0] === "'" && part[part.length - 1] === "'") {
        name = "text";
        body = part;
      } else if (/^\(*\/\//.test(part) || part.startsWith("..")) {
        name = "xpath";
        body = part;
      } else {
        name = "css";
        body = part;
      }
      let capture = false;
      if (name[0] === "*") {
        capture = true;
        name = name.substring(1);
      }
      result.parts.push({ name, body });
      if (capture) {
        if (result.capture !== undefined)
          throw new InvalidSelectorError(`Only one of the selectors can capture using * modifier`);
        result.capture = result.parts.length - 1;
      }
    };
    if (!selector.includes(">>")) {
      index = selector.length;
      append();
      return result;
    }
    const shouldIgnoreTextSelectorQuote = () => {
      const prefix = selector.substring(start, index);
      const match = prefix.match(/^\s*text\s*=(.*)$/);
      return !!match && !!match[1];
    };
    while (index < selector.length) {
      const c = selector[index];
      if (c === "\\" && index + 1 < selector.length) {
        index += 2;
      } else if (c === quote) {
        quote = undefined;
        index++;
      } else if (!quote && (c === '"' || c === "'" || c === "`") && !shouldIgnoreTextSelectorQuote()) {
        quote = c;
        index++;
      } else if (!quote && c === ">" && selector[index + 1] === ">") {
        append();
        index += 2;
        start = index;
      } else {
        index++;
      }
    }
    append();
    return result;
  }
  function parseAttributeSelector(selector, allowUnquotedStrings) {
    let wp = 0;
    let EOL = selector.length === 0;
    const next = () => selector[wp] || "";
    const eat1 = () => {
      const result = next();
      ++wp;
      EOL = wp >= selector.length;
      return result;
    };
    const syntaxError = (stage) => {
      if (EOL)
        throw new InvalidSelectorError(`Unexpected end of selector while parsing selector \`${selector}\``);
      throw new InvalidSelectorError(`Error while parsing selector \`${selector}\` - unexpected symbol "${next()}" at position ${wp}` + (stage ? " during " + stage : ""));
    };
    function skipSpaces() {
      while (!EOL && /\s/.test(next()))
        eat1();
    }
    function isCSSNameChar(char) {
      return char >= "" || char >= "0" && char <= "9" || char >= "A" && char <= "Z" || char >= "a" && char <= "z" || char >= "0" && char <= "9" || char === "_" || char === "-";
    }
    function readIdentifier() {
      let result = "";
      skipSpaces();
      while (!EOL && isCSSNameChar(next()))
        result += eat1();
      return result;
    }
    function readQuotedString(quote) {
      let result = eat1();
      if (result !== quote)
        syntaxError("parsing quoted string");
      while (!EOL && next() !== quote) {
        if (next() === "\\")
          eat1();
        result += eat1();
      }
      if (next() !== quote)
        syntaxError("parsing quoted string");
      result += eat1();
      return result;
    }
    function readRegularExpression() {
      if (eat1() !== "/")
        syntaxError("parsing regular expression");
      let source = "";
      let inClass = false;
      while (!EOL) {
        if (next() === "\\") {
          source += eat1();
          if (EOL)
            syntaxError("parsing regular expression");
        } else if (inClass && next() === "]") {
          inClass = false;
        } else if (!inClass && next() === "[") {
          inClass = true;
        } else if (!inClass && next() === "/") {
          break;
        }
        source += eat1();
      }
      if (eat1() !== "/")
        syntaxError("parsing regular expression");
      let flags = "";
      while (!EOL && next().match(/[dgimsuvy]/))
        flags += eat1();
      try {
        return new RegExp(source, flags);
      } catch (e) {
        throw new InvalidSelectorError(`Error while parsing selector \`${selector}\`: ${e.message}`);
      }
    }
    function readAttributeToken() {
      let token = "";
      skipSpaces();
      if (next() === `'` || next() === `"`)
        token = readQuotedString(next()).slice(1, -1);
      else
        token = readIdentifier();
      if (!token)
        syntaxError("parsing property path");
      return token;
    }
    function readOperator() {
      skipSpaces();
      let op = "";
      if (!EOL)
        op += eat1();
      if (!EOL && op !== "=")
        op += eat1();
      if (!["=", "*=", "^=", "$=", "|=", "~="].includes(op))
        syntaxError("parsing operator");
      return op;
    }
    function readAttribute() {
      eat1();
      const jsonPath = [];
      jsonPath.push(readAttributeToken());
      skipSpaces();
      while (next() === ".") {
        eat1();
        jsonPath.push(readAttributeToken());
        skipSpaces();
      }
      if (next() === "]") {
        eat1();
        return { name: jsonPath.join("."), jsonPath, op: "<truthy>", value: null, caseSensitive: false };
      }
      const operator = readOperator();
      let value = undefined;
      let caseSensitive = true;
      skipSpaces();
      if (next() === "/") {
        if (operator !== "=")
          throw new InvalidSelectorError(`Error while parsing selector \`${selector}\` - cannot use ${operator} in attribute with regular expression`);
        value = readRegularExpression();
      } else if (next() === `'` || next() === `"`) {
        value = readQuotedString(next()).slice(1, -1);
        skipSpaces();
        if (next() === "i" || next() === "I") {
          caseSensitive = false;
          eat1();
        } else if (next() === "s" || next() === "S") {
          caseSensitive = true;
          eat1();
        }
      } else {
        value = "";
        while (!EOL && (isCSSNameChar(next()) || next() === "+" || next() === "."))
          value += eat1();
        if (value === "true") {
          value = true;
        } else if (value === "false") {
          value = false;
        } else {
          if (!allowUnquotedStrings) {
            value = +value;
            if (Number.isNaN(value))
              syntaxError("parsing attribute value");
          }
        }
      }
      skipSpaces();
      if (next() !== "]")
        syntaxError("parsing attribute value");
      eat1();
      if (operator !== "=" && typeof value !== "string")
        throw new InvalidSelectorError(`Error while parsing selector \`${selector}\` - cannot use ${operator} in attribute with non-string matching value - ${value}`);
      return { name: jsonPath.join("."), jsonPath, op: operator, value, caseSensitive };
    }
    const result = {
      name: "",
      attributes: []
    };
    result.name = readIdentifier();
    skipSpaces();
    while (next() === "[") {
      result.attributes.push(readAttribute());
      skipSpaces();
    }
    if (!EOL)
      syntaxError(undefined);
    if (!result.name && !result.attributes.length)
      throw new InvalidSelectorError(`Error while parsing selector \`${selector}\` - selector cannot be empty`);
    return result;
  }

  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/locatorGenerators.ts
  function asLocatorDescription(lang, selector) {
    try {
      const parsed = parseSelector(selector);
      const customDescription = parseCustomDescription(parsed);
      if (customDescription)
        return customDescription;
      return innerAsLocators(new generators[lang], parsed, false, 1)[0];
    } catch (e) {
      return selector;
    }
  }
  function locatorCustomDescription(selector) {
    try {
      const parsed = parseSelector(selector);
      return parseCustomDescription(parsed);
    } catch (e) {
      return;
    }
  }
  function parseCustomDescription(parsed) {
    const lastPart = parsed.parts[parsed.parts.length - 1];
    if (lastPart?.name === "internal:describe") {
      const description = JSON.parse(lastPart.body);
      if (typeof description === "string")
        return description;
    }
    return;
  }
  function asLocator(lang, selector, isFrameLocator = false) {
    return asLocators(lang, selector, isFrameLocator, 1)[0];
  }
  function asLocators(lang, selector, isFrameLocator = false, maxOutputSize = 20, preferredQuote) {
    try {
      return innerAsLocators(new generators[lang](preferredQuote), parseSelector(selector), isFrameLocator, maxOutputSize);
    } catch (e) {
      return [selector];
    }
  }
  function innerAsLocators(factory, parsed, isFrameLocator = false, maxOutputSize = 20) {
    const parts = [...parsed.parts];
    const tokens = [];
    let nextBase = isFrameLocator ? "frame-locator" : "page";
    for (let index = 0;index < parts.length; index++) {
      const part = parts[index];
      const base = nextBase;
      nextBase = "locator";
      if (part.name === "internal:describe")
        continue;
      if (part.name === "nth") {
        if (part.body === "0")
          tokens.push([factory.generateLocator(base, "first", ""), factory.generateLocator(base, "nth", "0")]);
        else if (part.body === "-1")
          tokens.push([factory.generateLocator(base, "last", ""), factory.generateLocator(base, "nth", "-1")]);
        else
          tokens.push([factory.generateLocator(base, "nth", part.body)]);
        continue;
      }
      if (part.name === "visible") {
        const tokenList = [];
        if (part.body === "true")
          tokenList.push(factory.generateLocator(base, "visible", ""));
        tokenList.push(factory.generateLocator(base, "filter-visible", part.body), factory.generateLocator(base, "default", `visible=${part.body}`));
        tokens.push(tokenList);
        continue;
      }
      if (part.name === "internal:text") {
        const { exact, text } = detectExact(part.body);
        tokens.push([factory.generateLocator(base, "text", text, { exact })]);
        continue;
      }
      if (part.name === "internal:has-text") {
        const { exact, text } = detectExact(part.body);
        if (!exact) {
          tokens.push([factory.generateLocator(base, "has-text", text, { exact })]);
          continue;
        }
      }
      if (part.name === "internal:has-not-text") {
        const { exact, text } = detectExact(part.body);
        if (!exact) {
          tokens.push([factory.generateLocator(base, "has-not-text", text, { exact })]);
          continue;
        }
      }
      if (part.name === "internal:has") {
        const inners = innerAsLocators(factory, part.body.parsed, false, maxOutputSize);
        tokens.push(inners.map((inner) => factory.generateLocator(base, "has", inner)));
        continue;
      }
      if (part.name === "internal:has-not") {
        const inners = innerAsLocators(factory, part.body.parsed, false, maxOutputSize);
        tokens.push(inners.map((inner) => factory.generateLocator(base, "hasNot", inner)));
        continue;
      }
      if (part.name === "internal:and") {
        const inners = innerAsLocators(factory, part.body.parsed, false, maxOutputSize);
        tokens.push(inners.map((inner) => factory.generateLocator(base, "and", inner)));
        continue;
      }
      if (part.name === "internal:or") {
        const inners = innerAsLocators(factory, part.body.parsed, false, maxOutputSize);
        tokens.push(inners.map((inner) => factory.generateLocator(base, "or", inner)));
        continue;
      }
      if (part.name === "internal:chain") {
        const inners = innerAsLocators(factory, part.body.parsed, false, maxOutputSize);
        tokens.push(inners.map((inner) => factory.generateLocator(base, "chain", inner)));
        continue;
      }
      if (part.name === "internal:label") {
        const { exact, text } = detectExact(part.body);
        tokens.push([factory.generateLocator(base, "label", text, { exact })]);
        continue;
      }
      if (part.name === "internal:role") {
        const attrSelector = parseAttributeSelector(part.body, true);
        const options = { attrs: [] };
        for (const attr of attrSelector.attributes) {
          if (attr.name === "name" || attr.name === "description") {
            if (typeof attr.value === "string") {
              if (options.exact !== undefined && options.exact !== attr.caseSensitive)
                throw new Error(`Conflicting exactness in internal:role selector: ${stringifySelector({ parts: [part] })}`);
              options.exact = attr.caseSensitive;
            }
            options[attr.name] = attr.value;
          } else {
            if (attr.name === "level" && typeof attr.value === "string")
              attr.value = +attr.value;
            options.attrs.push({ name: attr.name === "include-hidden" ? "includeHidden" : attr.name, value: attr.value });
          }
        }
        tokens.push([factory.generateLocator(base, "role", attrSelector.name, options)]);
        continue;
      }
      if (part.name === "internal:testid") {
        const attrSelector = parseAttributeSelector(part.body, true);
        const { value } = attrSelector.attributes[0];
        tokens.push([factory.generateLocator(base, "test-id", value)]);
        continue;
      }
      if (part.name === "internal:attr") {
        const attrSelector = parseAttributeSelector(part.body, true);
        const { name, value, caseSensitive } = attrSelector.attributes[0];
        const text = value;
        const exact = !!caseSensitive;
        if (name === "placeholder") {
          tokens.push([factory.generateLocator(base, "placeholder", text, { exact })]);
          continue;
        }
        if (name === "alt") {
          tokens.push([factory.generateLocator(base, "alt", text, { exact })]);
          continue;
        }
        if (name === "title") {
          tokens.push([factory.generateLocator(base, "title", text, { exact })]);
          continue;
        }
      }
      if (part.name === "internal:control" && part.body === "any-frame") {
        tokens.push([factory.generateLocator(base, "any-frame", "")]);
        nextBase = "frame-locator";
        continue;
      }
      if (part.name === "internal:control" && part.body === "enter-frame") {
        const lastTokens = tokens[tokens.length - 1];
        const lastPart = parts[index - 1];
        const transformed = lastTokens.map((token) => factory.chainLocators([token, factory.generateLocator(base, "frame", "")]));
        if (["xpath", "css"].includes(lastPart.name)) {
          transformed.push(factory.generateLocator(base, "frame-locator", stringifySelector({ parts: [lastPart] })), factory.generateLocator(base, "frame-locator", stringifySelector({ parts: [lastPart] }, true)));
        }
        lastTokens.splice(0, lastTokens.length, ...transformed);
        nextBase = "frame-locator";
        continue;
      }
      const nextPart = parts[index + 1];
      const selectorPart = stringifySelector({ parts: [part] });
      const locatorPart = factory.generateLocator(base, "default", selectorPart);
      if (nextPart && ["internal:has-text", "internal:has-not-text"].includes(nextPart.name)) {
        const { exact, text } = detectExact(nextPart.body);
        if (!exact) {
          const nextLocatorPart = factory.generateLocator("locator", nextPart.name === "internal:has-text" ? "has-text" : "has-not-text", text, { exact });
          const options = {};
          if (nextPart.name === "internal:has-text")
            options.hasText = text;
          else
            options.hasNotText = text;
          const combinedPart = factory.generateLocator(base, "default", selectorPart, options);
          tokens.push([factory.chainLocators([locatorPart, nextLocatorPart]), combinedPart]);
          index++;
          continue;
        }
      }
      let locatorPartWithEngine;
      if (["xpath", "css"].includes(part.name)) {
        const selectorPart = stringifySelector({ parts: [part] }, true);
        locatorPartWithEngine = factory.generateLocator(base, "default", selectorPart);
      }
      tokens.push([locatorPart, locatorPartWithEngine].filter(Boolean));
    }
    return combineTokens(factory, tokens, maxOutputSize);
  }
  function combineTokens(factory, tokens, maxOutputSize) {
    const currentTokens = tokens.map(() => "");
    const result = [];
    const visit = (index) => {
      if (index === tokens.length) {
        result.push(factory.chainLocators(currentTokens));
        return result.length < maxOutputSize;
      }
      for (const taken of tokens[index]) {
        currentTokens[index] = taken;
        if (!visit(index + 1))
          return false;
      }
      return true;
    };
    visit(0);
    return result;
  }
  function detectExact(text) {
    let exact = false;
    const match = text.match(/^\/(.*)\/([dgimsuvy]*)$/);
    if (match)
      return { text: new RegExp(match[1], match[2]) };
    if (text.endsWith('"')) {
      text = JSON.parse(text);
      exact = true;
    } else if (text.endsWith('"s')) {
      text = JSON.parse(text.substring(0, text.length - 1));
      exact = true;
    } else if (text.endsWith('"i')) {
      text = JSON.parse(text.substring(0, text.length - 1));
      exact = false;
    }
    return { exact, text };
  }

  class JavaScriptLocatorFactory {
    preferredQuote;
    constructor(preferredQuote) {
      this.preferredQuote = preferredQuote;
    }
    generateLocator(base, kind, body, options = {}) {
      switch (kind) {
        case "default":
          if (options.hasText !== undefined)
            return `locator(${this.quote(body)}, { hasText: ${this.toHasText(options.hasText)} })`;
          if (options.hasNotText !== undefined)
            return `locator(${this.quote(body)}, { hasNotText: ${this.toHasText(options.hasNotText)} })`;
          return `locator(${this.quote(body)})`;
        case "frame-locator":
          return `frameLocator(${this.quote(body)})`;
        case "frame":
          return `contentFrame()`;
        case "any-frame":
          return `frameLocator()`;
        case "nth":
          return `nth(${body})`;
        case "first":
          return `first()`;
        case "last":
          return `last()`;
        case "visible":
          return `visible()`;
        case "filter-visible":
          return `filter({ visible: ${body === "true" ? "true" : "false"} })`;
        case "role":
          const attrs = [];
          if (isRegExp3(options.name))
            attrs.push(`name: ${this.regexToSourceString(options.name)}`);
          else if (typeof options.name === "string")
            attrs.push(`name: ${this.quote(options.name)}`);
          if (isRegExp3(options.description))
            attrs.push(`description: ${this.regexToSourceString(options.description)}`);
          else if (typeof options.description === "string")
            attrs.push(`description: ${this.quote(options.description)}`);
          if (options.exact && (typeof options.name === "string" || typeof options.description === "string"))
            attrs.push(`exact: true`);
          for (const { name, value } of options.attrs)
            attrs.push(`${name}: ${typeof value === "string" ? this.quote(value) : value}`);
          const attrString = attrs.length ? `, { ${attrs.join(", ")} }` : "";
          return `getByRole(${this.quote(body)}${attrString})`;
        case "has-text":
          return `filter({ hasText: ${this.toHasText(body)} })`;
        case "has-not-text":
          return `filter({ hasNotText: ${this.toHasText(body)} })`;
        case "has":
          return `filter({ has: ${body} })`;
        case "hasNot":
          return `filter({ hasNot: ${body} })`;
        case "and":
          return `and(${body})`;
        case "or":
          return `or(${body})`;
        case "chain":
          return `locator(${body})`;
        case "test-id":
          return `getByTestId(${this.toTestIdValue(body)})`;
        case "text":
          return this.toCallWithExact("getByText", body, !!options.exact);
        case "alt":
          return this.toCallWithExact("getByAltText", body, !!options.exact);
        case "placeholder":
          return this.toCallWithExact("getByPlaceholder", body, !!options.exact);
        case "label":
          return this.toCallWithExact("getByLabel", body, !!options.exact);
        case "title":
          return this.toCallWithExact("getByTitle", body, !!options.exact);
        default:
          throw new Error("Unknown selector kind " + kind);
      }
    }
    chainLocators(locators) {
      return locators.join(".");
    }
    regexToSourceString(re) {
      return normalizeEscapedRegexQuotes(String(re));
    }
    toCallWithExact(method, body, exact) {
      if (isRegExp3(body))
        return `${method}(${this.regexToSourceString(body)})`;
      return exact ? `${method}(${this.quote(body)}, { exact: true })` : `${method}(${this.quote(body)})`;
    }
    toHasText(body) {
      if (isRegExp3(body))
        return this.regexToSourceString(body);
      return this.quote(body);
    }
    toTestIdValue(value) {
      if (isRegExp3(value))
        return this.regexToSourceString(value);
      return this.quote(value);
    }
    quote(text) {
      return escapeWithQuotes(text, this.preferredQuote ?? "'");
    }
  }

  class PythonLocatorFactory {
    generateLocator(base, kind, body, options = {}) {
      switch (kind) {
        case "default":
          if (options.hasText !== undefined)
            return `locator(${this.quote(body)}, has_text=${this.toHasText(options.hasText)})`;
          if (options.hasNotText !== undefined)
            return `locator(${this.quote(body)}, has_not_text=${this.toHasText(options.hasNotText)})`;
          return `locator(${this.quote(body)})`;
        case "frame-locator":
          return `frame_locator(${this.quote(body)})`;
        case "frame":
          return `content_frame`;
        case "any-frame":
          return `frame_locator()`;
        case "nth":
          return `nth(${body})`;
        case "first":
          return `first`;
        case "last":
          return `last`;
        case "visible":
          return `visible`;
        case "filter-visible":
          return `filter(visible=${body === "true" ? "True" : "False"})`;
        case "role":
          const attrs = [];
          if (isRegExp3(options.name))
            attrs.push(`name=${this.regexToString(options.name)}`);
          else if (typeof options.name === "string")
            attrs.push(`name=${this.quote(options.name)}`);
          if (isRegExp3(options.description))
            attrs.push(`description=${this.regexToString(options.description)}`);
          else if (typeof options.description === "string")
            attrs.push(`description=${this.quote(options.description)}`);
          if (options.exact && (typeof options.name === "string" || typeof options.description === "string"))
            attrs.push(`exact=True`);
          for (const { name, value } of options.attrs) {
            let valueString = typeof value === "string" ? this.quote(value) : value;
            if (typeof value === "boolean")
              valueString = value ? "True" : "False";
            attrs.push(`${toSnakeCase(name)}=${valueString}`);
          }
          const attrString = attrs.length ? `, ${attrs.join(", ")}` : "";
          return `get_by_role(${this.quote(body)}${attrString})`;
        case "has-text":
          return `filter(has_text=${this.toHasText(body)})`;
        case "has-not-text":
          return `filter(has_not_text=${this.toHasText(body)})`;
        case "has":
          return `filter(has=${body})`;
        case "hasNot":
          return `filter(has_not=${body})`;
        case "and":
          return `and_(${body})`;
        case "or":
          return `or_(${body})`;
        case "chain":
          return `locator(${body})`;
        case "test-id":
          return `get_by_test_id(${this.toTestIdValue(body)})`;
        case "text":
          return this.toCallWithExact("get_by_text", body, !!options.exact);
        case "alt":
          return this.toCallWithExact("get_by_alt_text", body, !!options.exact);
        case "placeholder":
          return this.toCallWithExact("get_by_placeholder", body, !!options.exact);
        case "label":
          return this.toCallWithExact("get_by_label", body, !!options.exact);
        case "title":
          return this.toCallWithExact("get_by_title", body, !!options.exact);
        default:
          throw new Error("Unknown selector kind " + kind);
      }
    }
    chainLocators(locators) {
      return locators.join(".");
    }
    regexToString(body) {
      const suffix = regexFlagsSuffix(body, "re", regexFlagNames.python);
      return `re.compile(r"${normalizeEscapedRegexQuotes(body.source).replace(/\\\//, "/").replace(/"/g, "\\\"")}"${suffix})`;
    }
    toCallWithExact(method, body, exact) {
      if (isRegExp3(body))
        return `${method}(${this.regexToString(body)})`;
      if (exact)
        return `${method}(${this.quote(body)}, exact=True)`;
      return `${method}(${this.quote(body)})`;
    }
    toHasText(body) {
      if (isRegExp3(body))
        return this.regexToString(body);
      return `${this.quote(body)}`;
    }
    toTestIdValue(value) {
      if (isRegExp3(value))
        return this.regexToString(value);
      return this.quote(value);
    }
    quote(text) {
      return escapeWithQuotes(text, '"');
    }
  }

  class JavaLocatorFactory {
    generateLocator(base, kind, body, options = {}) {
      let clazz;
      switch (base) {
        case "page":
          clazz = "Page";
          break;
        case "frame-locator":
          clazz = "FrameLocator";
          break;
        case "locator":
          clazz = "Locator";
          break;
      }
      switch (kind) {
        case "default":
          if (options.hasText !== undefined)
            return `locator(${this.quote(body)}, new ${clazz}.LocatorOptions().setHasText(${this.toHasText(options.hasText)}))`;
          if (options.hasNotText !== undefined)
            return `locator(${this.quote(body)}, new ${clazz}.LocatorOptions().setHasNotText(${this.toHasText(options.hasNotText)}))`;
          return `locator(${this.quote(body)})`;
        case "frame-locator":
          return `frameLocator(${this.quote(body)})`;
        case "frame":
          return `contentFrame()`;
        case "any-frame":
          return `frameLocator()`;
        case "nth":
          return `nth(${body})`;
        case "first":
          return `first()`;
        case "last":
          return `last()`;
        case "visible":
          return `visible()`;
        case "filter-visible":
          return `filter(new ${clazz}.FilterOptions().setVisible(${body === "true" ? "true" : "false"}))`;
        case "role":
          const attrs = [];
          if (isRegExp3(options.name))
            attrs.push(`.setName(${this.regexToString(options.name)})`);
          else if (typeof options.name === "string")
            attrs.push(`.setName(${this.quote(options.name)})`);
          if (isRegExp3(options.description))
            attrs.push(`.setDescription(${this.regexToString(options.description)})`);
          else if (typeof options.description === "string")
            attrs.push(`.setDescription(${this.quote(options.description)})`);
          if (options.exact && (typeof options.name === "string" || typeof options.description === "string"))
            attrs.push(`.setExact(true)`);
          for (const { name, value } of options.attrs)
            attrs.push(`.set${toTitleCase(name)}(${typeof value === "string" ? this.quote(value) : value})`);
          const attrString = attrs.length ? `, new ${clazz}.GetByRoleOptions()${attrs.join("")}` : "";
          return `getByRole(AriaRole.${toSnakeCase(body).toUpperCase()}${attrString})`;
        case "has-text":
          return `filter(new ${clazz}.FilterOptions().setHasText(${this.toHasText(body)}))`;
        case "has-not-text":
          return `filter(new ${clazz}.FilterOptions().setHasNotText(${this.toHasText(body)}))`;
        case "has":
          return `filter(new ${clazz}.FilterOptions().setHas(${body}))`;
        case "hasNot":
          return `filter(new ${clazz}.FilterOptions().setHasNot(${body}))`;
        case "and":
          return `and(${body})`;
        case "or":
          return `or(${body})`;
        case "chain":
          return `locator(${body})`;
        case "test-id":
          return `getByTestId(${this.toTestIdValue(body)})`;
        case "text":
          return this.toCallWithExact(clazz, "getByText", body, !!options.exact);
        case "alt":
          return this.toCallWithExact(clazz, "getByAltText", body, !!options.exact);
        case "placeholder":
          return this.toCallWithExact(clazz, "getByPlaceholder", body, !!options.exact);
        case "label":
          return this.toCallWithExact(clazz, "getByLabel", body, !!options.exact);
        case "title":
          return this.toCallWithExact(clazz, "getByTitle", body, !!options.exact);
        default:
          throw new Error("Unknown selector kind " + kind);
      }
    }
    chainLocators(locators) {
      return locators.join(".");
    }
    regexToString(body) {
      const suffix = regexFlagsSuffix(body, "Pattern", regexFlagNames.java);
      return `Pattern.compile(${this.quote(normalizeEscapedRegexQuotes(body.source))}${suffix})`;
    }
    toCallWithExact(clazz, method, body, exact) {
      if (isRegExp3(body))
        return `${method}(${this.regexToString(body)})`;
      if (exact)
        return `${method}(${this.quote(body)}, new ${clazz}.${toTitleCase(method)}Options().setExact(true))`;
      return `${method}(${this.quote(body)})`;
    }
    toHasText(body) {
      if (isRegExp3(body))
        return this.regexToString(body);
      return this.quote(body);
    }
    toTestIdValue(value) {
      if (isRegExp3(value))
        return this.regexToString(value);
      return this.quote(value);
    }
    quote(text) {
      return escapeWithQuotes(text, '"');
    }
  }

  class CSharpLocatorFactory {
    generateLocator(base, kind, body, options = {}) {
      switch (kind) {
        case "default":
          if (options.hasText !== undefined)
            return `Locator(${this.quote(body)}, new() { ${this.toHasText(options.hasText)} })`;
          if (options.hasNotText !== undefined)
            return `Locator(${this.quote(body)}, new() { ${this.toHasNotText(options.hasNotText)} })`;
          return `Locator(${this.quote(body)})`;
        case "frame-locator":
          return `FrameLocator(${this.quote(body)})`;
        case "frame":
          return `ContentFrame`;
        case "any-frame":
          return `FrameLocator()`;
        case "nth":
          return `Nth(${body})`;
        case "first":
          return `First`;
        case "last":
          return `Last`;
        case "visible":
          return `Visible`;
        case "filter-visible":
          return `Filter(new() { Visible = ${body === "true" ? "true" : "false"} })`;
        case "role":
          const attrs = [];
          if (isRegExp3(options.name))
            attrs.push(`NameRegex = ${this.regexToString(options.name)}`);
          else if (typeof options.name === "string")
            attrs.push(`Name = ${this.quote(options.name)}`);
          if (isRegExp3(options.description))
            attrs.push(`DescriptionRegex = ${this.regexToString(options.description)}`);
          else if (typeof options.description === "string")
            attrs.push(`Description = ${this.quote(options.description)}`);
          if (options.exact && (typeof options.name === "string" || typeof options.description === "string"))
            attrs.push(`Exact = true`);
          for (const { name, value } of options.attrs)
            attrs.push(`${toTitleCase(name)} = ${typeof value === "string" ? this.quote(value) : value}`);
          const attrString = attrs.length ? `, new() { ${attrs.join(", ")} }` : "";
          return `GetByRole(AriaRole.${toTitleCase(body)}${attrString})`;
        case "has-text":
          return `Filter(new() { ${this.toHasText(body)} })`;
        case "has-not-text":
          return `Filter(new() { ${this.toHasNotText(body)} })`;
        case "has":
          return `Filter(new() { Has = ${body} })`;
        case "hasNot":
          return `Filter(new() { HasNot = ${body} })`;
        case "and":
          return `And(${body})`;
        case "or":
          return `Or(${body})`;
        case "chain":
          return `Locator(${body})`;
        case "test-id":
          return `GetByTestId(${this.toTestIdValue(body)})`;
        case "text":
          return this.toCallWithExact("GetByText", body, !!options.exact);
        case "alt":
          return this.toCallWithExact("GetByAltText", body, !!options.exact);
        case "placeholder":
          return this.toCallWithExact("GetByPlaceholder", body, !!options.exact);
        case "label":
          return this.toCallWithExact("GetByLabel", body, !!options.exact);
        case "title":
          return this.toCallWithExact("GetByTitle", body, !!options.exact);
        default:
          throw new Error("Unknown selector kind " + kind);
      }
    }
    chainLocators(locators) {
      return locators.join(".");
    }
    regexToString(body) {
      const suffix = regexFlagsSuffix(body, "RegexOptions", regexFlagNames.csharp);
      return `new Regex(${this.quote(normalizeEscapedRegexQuotes(body.source))}${suffix})`;
    }
    toCallWithExact(method, body, exact) {
      if (isRegExp3(body))
        return `${method}(${this.regexToString(body)})`;
      if (exact)
        return `${method}(${this.quote(body)}, new() { Exact = true })`;
      return `${method}(${this.quote(body)})`;
    }
    toHasText(body) {
      if (isRegExp3(body))
        return `HasTextRegex = ${this.regexToString(body)}`;
      return `HasText = ${this.quote(body)}`;
    }
    toTestIdValue(value) {
      if (isRegExp3(value))
        return this.regexToString(value);
      return this.quote(value);
    }
    toHasNotText(body) {
      if (isRegExp3(body))
        return `HasNotTextRegex = ${this.regexToString(body)}`;
      return `HasNotText = ${this.quote(body)}`;
    }
    quote(text) {
      return escapeWithQuotes(text, '"');
    }
  }

  class JsonlLocatorFactory {
    generateLocator(base, kind, body, options = {}) {
      return JSON.stringify({
        kind,
        body,
        options
      });
    }
    chainLocators(locators) {
      const objects = locators.map((l) => JSON.parse(l));
      for (let i = 0;i < objects.length - 1; ++i) {
        let tail = objects[i];
        while (tail.next)
          tail = tail.next;
        tail.next = objects[i + 1];
      }
      return JSON.stringify(objects[0]);
    }
  }
  var generators = {
    javascript: JavaScriptLocatorFactory,
    python: PythonLocatorFactory,
    java: JavaLocatorFactory,
    csharp: CSharpLocatorFactory,
    jsonl: JsonlLocatorFactory
  };
  var regexFlagNames = {
    python: { i: "IGNORECASE", m: "MULTILINE", s: "DOTALL" },
    java: { i: "CASE_INSENSITIVE", m: "MULTILINE", s: "DOTALL" },
    csharp: { i: "IgnoreCase", m: "Multiline", s: "Singleline" }
  };
  function regexFlagsSuffix(body, flagsEnum, names) {
    const flags = [...body.flags].filter((flag) => (flag in names)).map((flag) => `${flagsEnum}.${names[flag]}`);
    return flags.length ? `, ${flags.join(" | ")}` : "";
  }
  function isRegExp3(obj) {
    return obj instanceof RegExp;
  }
  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/locatorUtils.ts
  function getByAttributeTextSelector(attrName, text, options) {
    return `internal:attr=[${attrName}=${escapeForAttributeSelector(text, options?.exact || false)}]`;
  }
  function encodeTestIdAttributeName(testIdAttributeName) {
    return testIdAttributeName.includes(",") ? JSON.stringify(testIdAttributeName) : testIdAttributeName;
  }
  function getByTestIdSelector(testIdAttributeName, testId) {
    return `internal:testid=[${encodeTestIdAttributeName(testIdAttributeName)}=${escapeForAttributeSelector(testId, true)}]`;
  }
  function getByLabelSelector(text, options) {
    return "internal:label=" + escapeForTextSelector(text, !!options?.exact);
  }
  function getByAltTextSelector(text, options) {
    return getByAttributeTextSelector("alt", text, options);
  }
  function getByTitleSelector(text, options) {
    return getByAttributeTextSelector("title", text, options);
  }
  function getByPlaceholderSelector(text, options) {
    return getByAttributeTextSelector("placeholder", text, options);
  }
  function getByTextSelector(text, options) {
    return "internal:text=" + escapeForTextSelector(text, !!options?.exact);
  }
  function getByRoleSelector(role, options = {}) {
    const props = [];
    if (options.checked !== undefined)
      props.push(["checked", String(options.checked)]);
    if (options.disabled !== undefined)
      props.push(["disabled", String(options.disabled)]);
    if (options.selected !== undefined)
      props.push(["selected", String(options.selected)]);
    if (options.expanded !== undefined)
      props.push(["expanded", String(options.expanded)]);
    if (options.includeHidden !== undefined)
      props.push(["include-hidden", String(options.includeHidden)]);
    if (options.level !== undefined)
      props.push(["level", String(options.level)]);
    if (options.name !== undefined)
      props.push(["name", escapeForAttributeSelector(options.name, !!options.exact)]);
    if (options.description !== undefined)
      props.push(["description", escapeForAttributeSelector(options.description, !!options.exact)]);
    if (options.pressed !== undefined)
      props.push(["pressed", String(options.pressed)]);
    return `internal:role=${role}${props.map(([n, v]) => `[${n}=${v}]`).join("")}`;
  }
  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/mimeType.ts
  function getMimeTypeForPath(path) {
    const dotIndex = path.lastIndexOf(".");
    if (dotIndex === -1)
      return null;
    const extension = path.substring(dotIndex + 1);
    return types3.get(extension) || null;
  }
  var types3 = new Map([
    ["ez", "application/andrew-inset"],
    ["aw", "application/applixware"],
    ["atom", "application/atom+xml"],
    ["atomcat", "application/atomcat+xml"],
    ["atomdeleted", "application/atomdeleted+xml"],
    ["atomsvc", "application/atomsvc+xml"],
    ["dwd", "application/atsc-dwd+xml"],
    ["held", "application/atsc-held+xml"],
    ["rsat", "application/atsc-rsat+xml"],
    ["bdoc", "application/bdoc"],
    ["xcs", "application/calendar+xml"],
    ["ccxml", "application/ccxml+xml"],
    ["cdfx", "application/cdfx+xml"],
    ["cdmia", "application/cdmi-capability"],
    ["cdmic", "application/cdmi-container"],
    ["cdmid", "application/cdmi-domain"],
    ["cdmio", "application/cdmi-object"],
    ["cdmiq", "application/cdmi-queue"],
    ["cu", "application/cu-seeme"],
    ["mpd", "application/dash+xml"],
    ["davmount", "application/davmount+xml"],
    ["dbk", "application/docbook+xml"],
    ["dssc", "application/dssc+der"],
    ["xdssc", "application/dssc+xml"],
    ["ecma", "application/ecmascript"],
    ["es", "application/ecmascript"],
    ["emma", "application/emma+xml"],
    ["emotionml", "application/emotionml+xml"],
    ["epub", "application/epub+zip"],
    ["exi", "application/exi"],
    ["exp", "application/express"],
    ["fdt", "application/fdt+xml"],
    ["pfr", "application/font-tdpfr"],
    ["geojson", "application/geo+json"],
    ["gml", "application/gml+xml"],
    ["gpx", "application/gpx+xml"],
    ["gxf", "application/gxf"],
    ["gz", "application/gzip"],
    ["hjson", "application/hjson"],
    ["stk", "application/hyperstudio"],
    ["ink", "application/inkml+xml"],
    ["inkml", "application/inkml+xml"],
    ["ipfix", "application/ipfix"],
    ["its", "application/its+xml"],
    ["ear", "application/java-archive"],
    ["jar", "application/java-archive"],
    ["war", "application/java-archive"],
    ["ser", "application/java-serialized-object"],
    ["class", "application/java-vm"],
    ["js", "application/javascript"],
    ["mjs", "application/javascript"],
    ["json", "application/json"],
    ["map", "application/json"],
    ["json5", "application/json5"],
    ["jsonml", "application/jsonml+json"],
    ["jsonld", "application/ld+json"],
    ["lgr", "application/lgr+xml"],
    ["lostxml", "application/lost+xml"],
    ["hqx", "application/mac-binhex40"],
    ["cpt", "application/mac-compactpro"],
    ["mads", "application/mads+xml"],
    ["webmanifest", "application/manifest+json"],
    ["mrc", "application/marc"],
    ["mrcx", "application/marcxml+xml"],
    ["ma", "application/mathematica"],
    ["mb", "application/mathematica"],
    ["nb", "application/mathematica"],
    ["mathml", "application/mathml+xml"],
    ["mbox", "application/mbox"],
    ["mscml", "application/mediaservercontrol+xml"],
    ["metalink", "application/metalink+xml"],
    ["meta4", "application/metalink4+xml"],
    ["mets", "application/mets+xml"],
    ["maei", "application/mmt-aei+xml"],
    ["musd", "application/mmt-usd+xml"],
    ["mods", "application/mods+xml"],
    ["m21", "application/mp21"],
    ["mp21", "application/mp21"],
    ["m4p", "application/mp4"],
    ["mp4s", "application/mp4"],
    ["doc", "application/msword"],
    ["dot", "application/msword"],
    ["mxf", "application/mxf"],
    ["nq", "application/n-quads"],
    ["nt", "application/n-triples"],
    ["cjs", "application/node"],
    ["bin", "application/octet-stream"],
    ["bpk", "application/octet-stream"],
    ["buffer", "application/octet-stream"],
    ["deb", "application/octet-stream"],
    ["deploy", "application/octet-stream"],
    ["dist", "application/octet-stream"],
    ["distz", "application/octet-stream"],
    ["dll", "application/octet-stream"],
    ["dmg", "application/octet-stream"],
    ["dms", "application/octet-stream"],
    ["dump", "application/octet-stream"],
    ["elc", "application/octet-stream"],
    ["exe", "application/octet-stream"],
    ["img", "application/octet-stream"],
    ["iso", "application/octet-stream"],
    ["lrf", "application/octet-stream"],
    ["mar", "application/octet-stream"],
    ["msi", "application/octet-stream"],
    ["msm", "application/octet-stream"],
    ["msp", "application/octet-stream"],
    ["pkg", "application/octet-stream"],
    ["so", "application/octet-stream"],
    ["oda", "application/oda"],
    ["opf", "application/oebps-package+xml"],
    ["ogx", "application/ogg"],
    ["omdoc", "application/omdoc+xml"],
    ["onepkg", "application/onenote"],
    ["onetmp", "application/onenote"],
    ["onetoc", "application/onenote"],
    ["onetoc2", "application/onenote"],
    ["oxps", "application/oxps"],
    ["relo", "application/p2p-overlay+xml"],
    ["xer", "application/patch-ops-error+xml"],
    ["pdf", "application/pdf"],
    ["pgp", "application/pgp-encrypted"],
    ["asc", "application/pgp-signature"],
    ["sig", "application/pgp-signature"],
    ["prf", "application/pics-rules"],
    ["p10", "application/pkcs10"],
    ["p7c", "application/pkcs7-mime"],
    ["p7m", "application/pkcs7-mime"],
    ["p7s", "application/pkcs7-signature"],
    ["p8", "application/pkcs8"],
    ["ac", "application/pkix-attr-cert"],
    ["cer", "application/pkix-cert"],
    ["crl", "application/pkix-crl"],
    ["pkipath", "application/pkix-pkipath"],
    ["pki", "application/pkixcmp"],
    ["pls", "application/pls+xml"],
    ["ai", "application/postscript"],
    ["eps", "application/postscript"],
    ["ps", "application/postscript"],
    ["provx", "application/provenance+xml"],
    ["pskcxml", "application/pskc+xml"],
    ["raml", "application/raml+yaml"],
    ["owl", "application/rdf+xml"],
    ["rdf", "application/rdf+xml"],
    ["rif", "application/reginfo+xml"],
    ["rnc", "application/relax-ng-compact-syntax"],
    ["rl", "application/resource-lists+xml"],
    ["rld", "application/resource-lists-diff+xml"],
    ["rs", "application/rls-services+xml"],
    ["rapd", "application/route-apd+xml"],
    ["sls", "application/route-s-tsid+xml"],
    ["rusd", "application/route-usd+xml"],
    ["gbr", "application/rpki-ghostbusters"],
    ["mft", "application/rpki-manifest"],
    ["roa", "application/rpki-roa"],
    ["rsd", "application/rsd+xml"],
    ["rss", "application/rss+xml"],
    ["rtf", "application/rtf"],
    ["sbml", "application/sbml+xml"],
    ["scq", "application/scvp-cv-request"],
    ["scs", "application/scvp-cv-response"],
    ["spq", "application/scvp-vp-request"],
    ["spp", "application/scvp-vp-response"],
    ["sdp", "application/sdp"],
    ["senmlx", "application/senml+xml"],
    ["sensmlx", "application/sensml+xml"],
    ["setpay", "application/set-payment-initiation"],
    ["setreg", "application/set-registration-initiation"],
    ["shf", "application/shf+xml"],
    ["sieve", "application/sieve"],
    ["siv", "application/sieve"],
    ["smi", "application/smil+xml"],
    ["smil", "application/smil+xml"],
    ["rq", "application/sparql-query"],
    ["srx", "application/sparql-results+xml"],
    ["gram", "application/srgs"],
    ["grxml", "application/srgs+xml"],
    ["sru", "application/sru+xml"],
    ["ssdl", "application/ssdl+xml"],
    ["ssml", "application/ssml+xml"],
    ["swidtag", "application/swid+xml"],
    ["tei", "application/tei+xml"],
    ["teicorpus", "application/tei+xml"],
    ["tfi", "application/thraud+xml"],
    ["tsd", "application/timestamped-data"],
    ["toml", "application/toml"],
    ["trig", "application/trig"],
    ["ttml", "application/ttml+xml"],
    ["ubj", "application/ubjson"],
    ["rsheet", "application/urc-ressheet+xml"],
    ["td", "application/urc-targetdesc+xml"],
    ["vxml", "application/voicexml+xml"],
    ["wasm", "application/wasm"],
    ["wgt", "application/widget"],
    ["hlp", "application/winhlp"],
    ["wsdl", "application/wsdl+xml"],
    ["wspolicy", "application/wspolicy+xml"],
    ["xaml", "application/xaml+xml"],
    ["xav", "application/xcap-att+xml"],
    ["xca", "application/xcap-caps+xml"],
    ["xdf", "application/xcap-diff+xml"],
    ["xel", "application/xcap-el+xml"],
    ["xns", "application/xcap-ns+xml"],
    ["xenc", "application/xenc+xml"],
    ["xht", "application/xhtml+xml"],
    ["xhtml", "application/xhtml+xml"],
    ["xlf", "application/xliff+xml"],
    ["rng", "application/xml"],
    ["xml", "application/xml"],
    ["xsd", "application/xml"],
    ["xsl", "application/xml"],
    ["dtd", "application/xml-dtd"],
    ["xop", "application/xop+xml"],
    ["xpl", "application/xproc+xml"],
    ["*xsl", "application/xslt+xml"],
    ["xslt", "application/xslt+xml"],
    ["xspf", "application/xspf+xml"],
    ["mxml", "application/xv+xml"],
    ["xhvml", "application/xv+xml"],
    ["xvm", "application/xv+xml"],
    ["xvml", "application/xv+xml"],
    ["yang", "application/yang"],
    ["yin", "application/yin+xml"],
    ["zip", "application/zip"],
    ["*3gpp", "audio/3gpp"],
    ["adp", "audio/adpcm"],
    ["amr", "audio/amr"],
    ["au", "audio/basic"],
    ["snd", "audio/basic"],
    ["kar", "audio/midi"],
    ["mid", "audio/midi"],
    ["midi", "audio/midi"],
    ["rmi", "audio/midi"],
    ["mxmf", "audio/mobile-xmf"],
    ["*mp3", "audio/mp3"],
    ["m4a", "audio/mp4"],
    ["mp4a", "audio/mp4"],
    ["m2a", "audio/mpeg"],
    ["m3a", "audio/mpeg"],
    ["mp2", "audio/mpeg"],
    ["mp2a", "audio/mpeg"],
    ["mp3", "audio/mpeg"],
    ["mpga", "audio/mpeg"],
    ["oga", "audio/ogg"],
    ["ogg", "audio/ogg"],
    ["opus", "audio/ogg"],
    ["spx", "audio/ogg"],
    ["s3m", "audio/s3m"],
    ["sil", "audio/silk"],
    ["wav", "audio/wav"],
    ["*wav", "audio/wave"],
    ["weba", "audio/webm"],
    ["xm", "audio/xm"],
    ["ttc", "font/collection"],
    ["otf", "font/otf"],
    ["ttf", "font/ttf"],
    ["woff", "font/woff"],
    ["woff2", "font/woff2"],
    ["exr", "image/aces"],
    ["apng", "image/apng"],
    ["avif", "image/avif"],
    ["bmp", "image/bmp"],
    ["cgm", "image/cgm"],
    ["drle", "image/dicom-rle"],
    ["emf", "image/emf"],
    ["fits", "image/fits"],
    ["g3", "image/g3fax"],
    ["gif", "image/gif"],
    ["heic", "image/heic"],
    ["heics", "image/heic-sequence"],
    ["heif", "image/heif"],
    ["heifs", "image/heif-sequence"],
    ["hej2", "image/hej2k"],
    ["hsj2", "image/hsj2"],
    ["ief", "image/ief"],
    ["jls", "image/jls"],
    ["jp2", "image/jp2"],
    ["jpg2", "image/jp2"],
    ["jpe", "image/jpeg"],
    ["jpeg", "image/jpeg"],
    ["jpg", "image/jpeg"],
    ["jph", "image/jph"],
    ["jhc", "image/jphc"],
    ["jpm", "image/jpm"],
    ["jpf", "image/jpx"],
    ["jpx", "image/jpx"],
    ["jxr", "image/jxr"],
    ["jxra", "image/jxra"],
    ["jxrs", "image/jxrs"],
    ["jxs", "image/jxs"],
    ["jxsc", "image/jxsc"],
    ["jxsi", "image/jxsi"],
    ["jxss", "image/jxss"],
    ["ktx", "image/ktx"],
    ["ktx2", "image/ktx2"],
    ["png", "image/png"],
    ["sgi", "image/sgi"],
    ["svg", "image/svg+xml"],
    ["svgz", "image/svg+xml"],
    ["t38", "image/t38"],
    ["tif", "image/tiff"],
    ["tiff", "image/tiff"],
    ["tfx", "image/tiff-fx"],
    ["webp", "image/webp"],
    ["wmf", "image/wmf"],
    ["disposition-notification", "message/disposition-notification"],
    ["u8msg", "message/global"],
    ["u8dsn", "message/global-delivery-status"],
    ["u8mdn", "message/global-disposition-notification"],
    ["u8hdr", "message/global-headers"],
    ["eml", "message/rfc822"],
    ["mime", "message/rfc822"],
    ["3mf", "model/3mf"],
    ["gltf", "model/gltf+json"],
    ["glb", "model/gltf-binary"],
    ["iges", "model/iges"],
    ["igs", "model/iges"],
    ["mesh", "model/mesh"],
    ["msh", "model/mesh"],
    ["silo", "model/mesh"],
    ["mtl", "model/mtl"],
    ["obj", "model/obj"],
    ["stpx", "model/step+xml"],
    ["stpz", "model/step+zip"],
    ["stpxz", "model/step-xml+zip"],
    ["stl", "model/stl"],
    ["vrml", "model/vrml"],
    ["wrl", "model/vrml"],
    ["*x3db", "model/x3d+binary"],
    ["x3dbz", "model/x3d+binary"],
    ["x3db", "model/x3d+fastinfoset"],
    ["*x3dv", "model/x3d+vrml"],
    ["x3dvz", "model/x3d+vrml"],
    ["x3d", "model/x3d+xml"],
    ["x3dz", "model/x3d+xml"],
    ["x3dv", "model/x3d-vrml"],
    ["appcache", "text/cache-manifest"],
    ["manifest", "text/cache-manifest"],
    ["ics", "text/calendar"],
    ["ifb", "text/calendar"],
    ["coffee", "text/coffeescript"],
    ["litcoffee", "text/coffeescript"],
    ["css", "text/css"],
    ["csv", "text/csv"],
    ["htm", "text/html"],
    ["html", "text/html"],
    ["shtml", "text/html"],
    ["jade", "text/jade"],
    ["jsx", "text/jsx"],
    ["less", "text/less"],
    ["markdown", "text/markdown"],
    ["md", "text/markdown"],
    ["mml", "text/mathml"],
    ["mdx", "text/mdx"],
    ["n3", "text/n3"],
    ["conf", "text/plain"],
    ["def", "text/plain"],
    ["in", "text/plain"],
    ["ini", "text/plain"],
    ["list", "text/plain"],
    ["log", "text/plain"],
    ["text", "text/plain"],
    ["txt", "text/plain"],
    ["rtx", "text/richtext"],
    ["*rtf", "text/rtf"],
    ["sgm", "text/sgml"],
    ["sgml", "text/sgml"],
    ["shex", "text/shex"],
    ["slim", "text/slim"],
    ["slm", "text/slim"],
    ["spdx", "text/spdx"],
    ["styl", "text/stylus"],
    ["stylus", "text/stylus"],
    ["tsv", "text/tab-separated-values"],
    ["man", "text/troff"],
    ["me", "text/troff"],
    ["ms", "text/troff"],
    ["roff", "text/troff"],
    ["t", "text/troff"],
    ["tr", "text/troff"],
    ["ttl", "text/turtle"],
    ["uri", "text/uri-list"],
    ["uris", "text/uri-list"],
    ["urls", "text/uri-list"],
    ["vcard", "text/vcard"],
    ["vtt", "text/vtt"],
    ["*xml", "text/xml"],
    ["yaml", "text/yaml"],
    ["yml", "text/yaml"],
    ["3gp", "video/3gpp"],
    ["3gpp", "video/3gpp"],
    ["3g2", "video/3gpp2"],
    ["h261", "video/h261"],
    ["h263", "video/h263"],
    ["h264", "video/h264"],
    ["m4s", "video/iso.segment"],
    ["jpgv", "video/jpeg"],
    ["jpm", "video/jpm"],
    ["jpgm", "video/jpm"],
    ["mj2", "video/mj2"],
    ["mjp2", "video/mj2"],
    ["ts", "application/typescript"],
    ["mp4", "video/mp4"],
    ["mp4v", "video/mp4"],
    ["mpg4", "video/mp4"],
    ["m1v", "video/mpeg"],
    ["m2v", "video/mpeg"],
    ["mpe", "video/mpeg"],
    ["mpeg", "video/mpeg"],
    ["mpg", "video/mpeg"],
    ["ogv", "video/ogg"],
    ["mov", "video/quicktime"],
    ["qt", "video/quicktime"],
    ["webm", "video/webm"]
  ]);
  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/urlMatch.ts
  var escapedChars = new Set(["$", "^", "+", ".", "*", "(", ")", "|", "\\", "?", "{", "}", "[", "]"]);
  function globToRegexPattern(glob) {
    const tokens = ["^"];
    let inGroup = false;
    for (let i = 0;i < glob.length; ++i) {
      const c = glob[i];
      if (c === "\\" && i + 1 < glob.length) {
        const char = glob[++i];
        tokens.push(escapedChars.has(char) ? "\\" + char : char);
        continue;
      }
      if (c === "*") {
        const charBefore = glob[i - 1];
        let starCount = 1;
        while (glob[i + 1] === "*") {
          starCount++;
          i++;
        }
        if (starCount > 1) {
          const charAfter = glob[i + 1];
          if (charAfter === "/") {
            if (charBefore === "/")
              tokens.push("((.+/)|)");
            else
              tokens.push("(.*/)");
            ++i;
          } else {
            tokens.push("(.*)");
          }
        } else {
          tokens.push("([^/]*)");
        }
        continue;
      }
      switch (c) {
        case "{":
          if (inGroup)
            throw new Error(`Invalid glob pattern ${JSON.stringify(glob)}: nested '{' is not supported`);
          inGroup = true;
          tokens.push("(");
          break;
        case "}":
          if (!inGroup)
            throw new Error(`Invalid glob pattern ${JSON.stringify(glob)}: unmatched '}'`);
          inGroup = false;
          tokens.push(")");
          break;
        case ",":
          if (inGroup) {
            tokens.push("|");
            break;
          }
          tokens.push("\\" + c);
          break;
        default:
          tokens.push(escapedChars.has(c) ? "\\" + c : c);
      }
    }
    if (inGroup)
      throw new Error(`Invalid glob pattern ${JSON.stringify(glob)}: unmatched '{'`);
    tokens.push("$");
    return tokens.join("");
  }
  // crates/neo-sdk/neo-playwright-js/src/prelude/selectors.ts
  function withLocatorOptions(api, frame, selector, options) {
    let result = selector;
    if (options?.hasText)
      result += ` >> internal:has-text=${escapeForTextSelector(options.hasText, false)}`;
    if (options?.hasNotText)
      result += ` >> internal:has-not-text=${escapeForTextSelector(options.hasNotText, false)}`;
    if (options?.has) {
      if (options.has._frame !== frame)
        throw plainError(api, 'Inner "has" locator must belong to the same frame.');
      result += ` >> internal:has=${JSON.stringify(options.has._selector)}`;
    }
    if (options?.hasNot) {
      if (options.hasNot._frame !== frame)
        throw plainError(api, 'Inner "hasNot" locator must belong to the same frame.');
      result += ` >> internal:has-not=${JSON.stringify(options.hasNot._selector)}`;
    }
    if (options?.visible !== undefined)
      result += ` >> visible=${options.visible ? "true" : "false"}`;
    return result;
  }
  function locatorBrand(api, page, frame, selector) {
    let split;
    try {
      split = splitSelectorByFrame(selector);
    } catch (error) {
      throw clientError(api, error instanceof Error ? error.message : String(error));
    }
    if (split.anyFrame)
      throw unsupportedError(api, "frameLocator() needs a selector in Neo, such as frameLocator('iframe') or locator('#pay').contentFrame()");
    return {
      $neo: "locator",
      page,
      frame,
      chunks: JSON.parse(JSON.stringify(split.chunks)),
      display: asLocator("javascript", selector)
    };
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/signal.ts
  function readSignal(api, options) {
    if (typeof options !== "object" || options === null)
      return;
    const signal = Reflect.get(options, "signal");
    if (signal === undefined)
      return;
    if (typeof signal !== "object" || signal === null || typeof Reflect.get(signal, "aborted") !== "boolean" || typeof Reflect.get(signal, "addEventListener") !== "function" || typeof Reflect.get(signal, "removeEventListener") !== "function")
      throw clientError(api, "signal: expected an AbortSignal");
    return signal;
  }
  function signalOf(api, options) {
    const signal = readSignal(api, options);
    if (signal?.aborted)
      throw abortedError(api, signal);
    return signal;
  }
  function assertionAbortedMessage(reason) {
    const detail = reason instanceof Error ? reason.message : reason === undefined || reason === null ? "" : String(reason);
    return `The assertion was aborted${detail ? `: ${detail}` : ""}`;
  }
  async function untilAborted(signal, aborted, work) {
    if (signal === undefined)
      return await work();
    if (signal.aborted)
      throw aborted();
    let detach = () => {};
    const abort = new Promise((_, reject) => {
      const listener = () => reject(aborted());
      signal.addEventListener("abort", listener, { once: true });
      detach = () => signal.removeEventListener("abort", listener);
    });
    try {
      return await Promise.race([work(), abort]);
    } finally {
      detach();
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/locator.ts
  var testIdAttribute = "data-testid";
  function testIdAttributeName() {
    return testIdAttribute;
  }
  function setTestIdAttribute(attributeName) {
    testIdAttribute = attributeName;
  }

  class Locator {
    _frame;
    _selector;
    constructor(frame, selector) {
      this._frame = frame;
      this._selector = selector;
      markHandle(this);
    }
    page() {
      return this._frame.page();
    }
    toString() {
      return asLocatorDescription("javascript", this._selector);
    }
    [inspectCustom]() {
      return this.toString();
    }
    description() {
      return locatorCustomDescription(this._selector) ?? null;
    }
    locator(selectorOrLocator, options) {
      const api = "locator.locator";
      if (typeof selectorOrLocator === "string")
        return new Locator(this._frame, withLocatorOptions(api, this._frame, `${this._selector} >> ${selectorOrLocator}`, options));
      if (selectorOrLocator._frame !== this._frame)
        throw plainError(api, "Locators must belong to the same frame.");
      return new Locator(this._frame, withLocatorOptions(api, this._frame, `${this._selector} >> internal:chain=${JSON.stringify(selectorOrLocator._selector)}`, options));
    }
    within(locator) {
      return locator.locator(this);
    }
    getByTestId(testId) {
      return this.locator(getByTestIdSelector(testIdAttributeName(), testId));
    }
    getByAltText(text, options) {
      return this.locator(getByAltTextSelector(text, options));
    }
    getByLabel(text, options) {
      return this.locator(getByLabelSelector(text, options));
    }
    getByPlaceholder(text, options) {
      return this.locator(getByPlaceholderSelector(text, options));
    }
    getByText(text, options) {
      return this.locator(getByTextSelector(text, options));
    }
    getByTitle(text, options) {
      return this.locator(getByTitleSelector(text, options));
    }
    getByRole(role, options = {}) {
      return this.locator(getByRoleSelector(role, options));
    }
    frameLocator(selector) {
      return new FrameLocator(this._frame, `${this._selector} >> ${selector}`);
    }
    contentFrame() {
      return new FrameLocator(this._frame, this._selector);
    }
    filter(options) {
      return new Locator(this._frame, withLocatorOptions("locator.filter", this._frame, this._selector, options));
    }
    visible() {
      return new Locator(this._frame, withLocatorOptions("locator.visible", this._frame, this._selector, {
        visible: true
      }));
    }
    describe(description) {
      return new Locator(this._frame, `${this._selector} >> internal:describe=${JSON.stringify(description)}`);
    }
    first() {
      return new Locator(this._frame, `${this._selector} >> nth=0`);
    }
    last() {
      return new Locator(this._frame, `${this._selector} >> nth=-1`);
    }
    nth(index) {
      return new Locator(this._frame, `${this._selector} >> nth=${index}`);
    }
    and(locator) {
      if (locator._frame !== this._frame)
        throw plainError("locator.and", "Locators must belong to the same frame.");
      return new Locator(this._frame, `${this._selector} >> internal:and=${JSON.stringify(locator._selector)}`);
    }
    or(locator) {
      if (locator._frame !== this._frame)
        throw plainError("locator.or", "Locators must belong to the same frame.");
      return new Locator(this._frame, `${this._selector} >> internal:or=${JSON.stringify(locator._selector)}`);
    }
    click(options = {}) {
      return this._frame._click("locator.click", this._selector, {
        ...options,
        strict: true
      });
    }
    dblclick(options = {}) {
      return this._frame._dblclick("locator.dblclick", this._selector, {
        ...options,
        strict: true
      });
    }
    hover(options = {}) {
      return this._frame._hover("locator.hover", this._selector, {
        ...options,
        strict: true
      });
    }
    check(options = {}) {
      return this._frame._check("locator.check", this._selector, true, {
        ...options,
        strict: true
      });
    }
    uncheck(options = {}) {
      return this._frame._check("locator.uncheck", this._selector, false, {
        ...options,
        strict: true
      });
    }
    setChecked(checked, options = {}) {
      return this._frame._check("locator.setChecked", this._selector, checked, {
        ...options,
        strict: true
      });
    }
    dragTo(target, options = {}) {
      return this._frame._dragAndDrop("locator.dragTo", this._selector, target._selector, {
        ...options,
        strict: true
      });
    }
    fill(value, options = {}) {
      return this._frame._fill("locator.fill", this._selector, value, {
        ...options,
        strict: true
      });
    }
    clear(options = {}) {
      return this._frame._fill("locator.clear", this._selector, "", {
        ...options,
        strict: true
      });
    }
    press(key, options = {}) {
      return this._frame._press("locator.press", this._selector, key, {
        ...options,
        strict: true
      });
    }
    pressSequentially(text, options = {}) {
      return this._frame._type("locator.pressSequentially", this._selector, text, {
        ...options,
        strict: true
      });
    }
    type(text, options = {}) {
      return this._frame._type("locator.type", this._selector, text, {
        ...options,
        strict: true
      });
    }
    selectOption(values, options = {}) {
      return this._frame._selectOption("locator.selectOption", this._selector, values, {
        ...options,
        strict: true
      });
    }
    selectText(options = {}) {
      return this._frame._selectText("locator.selectText", this._selector, {
        ...options,
        strict: true
      });
    }
    focus(options = {}) {
      return this._frame._focus("locator.focus", this._selector, {
        ...options,
        strict: true
      });
    }
    blur(options = {}) {
      return this._frame._blur("locator.blur", this._selector, {
        ...options,
        strict: true
      });
    }
    drop(payload, options = {}) {
      return this._frame._drop(this._selector, payload, options);
    }
    setInputFiles(files, options = {}) {
      return this._frame._setInputFiles("locator.setInputFiles", this._selector, files, {
        ...options,
        strict: true
      });
    }
    dispatchEvent(type, eventInit = {}, options = {}) {
      return this._frame._dispatchEvent("locator.dispatchEvent", this._selector, type, eventInit, {
        ...options,
        strict: true
      });
    }
    scrollIntoViewIfNeeded(options = {}) {
      return this._frame._scrollIntoViewIfNeeded("locator.scrollIntoViewIfNeeded", this._selector, {
        ...options,
        strict: true
      });
    }
    textContent(options = {}) {
      return this._frame._read("locator.textContent", "locator.textContent", this._selector, {
        ...options,
        strict: true
      });
    }
    innerText(options = {}) {
      return this._frame._read("locator.innerText", "locator.innerText", this._selector, {
        ...options,
        strict: true
      });
    }
    innerHTML(options = {}) {
      return this._frame._read("locator.innerHTML", "locator.innerHTML", this._selector, {
        ...options,
        strict: true
      });
    }
    inputValue(options = {}) {
      return this._frame._read("locator.inputValue", "locator.inputValue", this._selector, {
        ...options,
        strict: true
      });
    }
    ref(options = {}) {
      return this._frame._read("locator.ref", "locator.ref", this._selector, {
        ...options,
        strict: true
      });
    }
    getAttribute(name, options = {}) {
      return this._frame._getAttribute("locator.getAttribute", this._selector, name, {
        ...options,
        strict: true
      });
    }
    isChecked(options = {}) {
      return this._frame._read("locator.isChecked", "locator.isChecked", this._selector, {
        ...options,
        strict: true
      });
    }
    isDisabled(options = {}) {
      return this._frame._read("locator.isDisabled", "locator.isDisabled", this._selector, {
        ...options,
        strict: true
      });
    }
    isEditable(options = {}) {
      return this._frame._read("locator.isEditable", "locator.isEditable", this._selector, {
        ...options,
        strict: true
      });
    }
    isEnabled(options = {}) {
      return this._frame._read("locator.isEnabled", "locator.isEnabled", this._selector, {
        ...options,
        strict: true
      });
    }
    isHidden(_options) {
      return this._frame._isVisible("locator.isHidden", "locator.isHidden", this._selector, {
        strict: true
      });
    }
    isVisible(_options) {
      return this._frame._isVisible("locator.isVisible", "locator.isVisible", this._selector, {
        strict: true
      });
    }
    count() {
      return this._frame._everyMatch("locator.count", "locator.count", this._selector);
    }
    async normalize() {
      const resolved = await this._frame._normalize("locator.normalize", this._selector);
      return new Locator(this._frame, resolved);
    }
    async all() {
      const count = await this._frame._everyMatch("locator.count", "locator.all", this._selector);
      return Array.from({ length: count }, (_, index) => this.nth(index));
    }
    allTextContents() {
      return this._frame._everyMatch("locator.allTextContents", "locator.allTextContents", this._selector);
    }
    allInnerTexts() {
      return this._frame._everyMatch("locator.allInnerTexts", "locator.allInnerTexts", this._selector);
    }
    boundingBox(options = {}) {
      return this._frame._boundingBox("locator.boundingBox", this._selector, options);
    }
    async waitFor(options = {}) {
      await this._frame._waitForSelector("locator.waitFor", this._selector, { ...options, strict: true }, true);
    }
    async elementHandle(options = {}) {
      const handle = await this._frame._elementHandle("locator.elementHandle", this._selector, true, false, options);
      if (!handle)
        throw internalError("locator.elementHandle", `Could not resolve ${this} to DOM Element`);
      return handle;
    }
    elementHandles() {
      return this._frame._elementHandles("locator.elementHandles", this._selector);
    }
    async evaluate(pageFunction, arg, options) {
      const site = captureSite();
      const api = "locator.evaluate";
      signalOf(api, options);
      const script = await this._frame._page._evaluationScript(api, site, "locator", pageFunction, arg, options);
      return await this._frame._evaluateOn(api, site, this._selector, true, script, false, typeof options === "object" && options !== null ? options : {});
    }
    async waitForFunction(pageFunction, arg, options) {
      const site = captureSite();
      const api = "locator.waitForFunction";
      const script = pageCall(api, "query", pageFunction, arg);
      const wait = this._frame._wait(api, options ?? {});
      const addressed = await this._frame._targetArgs(api, this._selector, true);
      await send["locator.waitForFunction"](site, this._frame._call(api, wait), { ...addressed, ...script }, wait.signal);
    }
    async evaluateAll(pageFunction, arg) {
      const api = "locator.evaluateAll";
      return await this._frame._evaluateAll(api, this._selector, pageCall(api, "query", pageFunction, arg));
    }
    ariaSnapshot(options) {
      return this._frame._ariaSnapshot("locator.ariaSnapshot", this._selector, options);
    }
    ariaSnapshotJSON(options) {
      return this._frame._ariaSnapshotJSON("locator.ariaSnapshotJSON", this._selector, options);
    }
    screenshot(options) {
      return this._frame._screenshot("locator.screenshot", this._selector, options);
    }
  }

  class FrameLocator {
    _frame;
    _frameSelector;
    constructor(frame, selector) {
      this._frame = frame;
      this._frameSelector = selector;
      markHandle(this);
    }
    #childSelector(selector) {
      if (this._frameSelector === kAnyFrameSelector)
        return `${this._frameSelector} >> ${selector}`;
      return `${this._frameSelector} >> internal:control=enter-frame >> ${selector}`;
    }
    locator(selectorOrLocator, options) {
      const api = "frameLocator.locator";
      if (typeof selectorOrLocator === "string")
        return new Locator(this._frame, withLocatorOptions(api, this._frame, this.#childSelector(selectorOrLocator), options));
      if (selectorOrLocator._frame !== this._frame)
        throw plainError(api, "Locators must belong to the same frame.");
      return new Locator(this._frame, withLocatorOptions(api, this._frame, this.#childSelector(selectorOrLocator._selector), options));
    }
    getByTestId(testId) {
      return this.locator(getByTestIdSelector(testIdAttributeName(), testId));
    }
    getByAltText(text, options) {
      return this.locator(getByAltTextSelector(text, options));
    }
    getByLabel(text, options) {
      return this.locator(getByLabelSelector(text, options));
    }
    getByPlaceholder(text, options) {
      return this.locator(getByPlaceholderSelector(text, options));
    }
    getByText(text, options) {
      return this.locator(getByTextSelector(text, options));
    }
    getByTitle(text, options) {
      return this.locator(getByTitleSelector(text, options));
    }
    getByRole(role, options = {}) {
      return this.locator(getByRoleSelector(role, options));
    }
    owner() {
      return new Locator(this._frame, this._frameSelector);
    }
    frameLocator(selector) {
      return new FrameLocator(this._frame, this.#childSelector(selector));
    }
    #nthSelector(api, nth) {
      if (this._frameSelector === kAnyFrameSelector)
        throw plainError(api, "Selecting the nth frame is not allowed on frameLocator().");
      return `${this._frameSelector} >> nth=${nth}`;
    }
    first() {
      return new FrameLocator(this._frame, this.#nthSelector("frameLocator.first", "0"));
    }
    last() {
      return new FrameLocator(this._frame, this.#nthSelector("frameLocator.last", "-1"));
    }
    nth(index) {
      return new FrameLocator(this._frame, this.#nthSelector("frameLocator.nth", String(index)));
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/screenshot.ts
  function screenshotType({
    api,
    path
  }) {
    const mime = getMimeTypeForPath(path.toLowerCase());
    if (mime === "image/png")
      return "png";
    if (mime === "image/jpeg")
      return "jpeg";
    if (mime === "image/webp")
      return "webp";
    throw plainError(api, `path: unsupported mime type "${mime}"`);
  }
  async function saveScreenshot({
    api,
    site,
    bytes,
    path,
    signal
  }) {
    if (!path)
      return;
    await send["page.saveScreenshot"](site, { api, timeoutMs: 0 }, { path, base64: decode(bytes, "base64") }, signal);
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/snapshot-cap.ts
  var CHARS_PER_TOKEN = 4;
  function aboutTokens(chars) {
    return Math.max(100, Math.round(chars / CHARS_PER_TOKEN / 100) * 100);
  }
  function partialHead(result) {
    const roots = result.closedRoots;
    return roots ? [
      `# partial: closed shadow roots not all read (${roots.sent} of ${roots.found})`
    ] : [];
  }
  function cap(head, pinned, lines, limit, call = "ariaSnapshot()") {
    const whole = [...head, ...pinned, ...lines.map((line) => line.text)].join(`
`);
    const measured = whole.length - pinned.reduce((sum, line) => sum + line.length + 1, 0);
    if (measured <= limit)
      return whole;
    let used = -1;
    let taken = 0;
    for (const text of [...head, ...lines.map((line) => line.text)]) {
      if (used + 1 + text.length > limit)
        break;
      used += 1 + text.length;
      taken += 1;
    }
    const top = head.slice(0, taken);
    let cut = Math.max(0, taken - head.length);
    for (let index = 0;index < cut; index++) {
      const end = lines[index].keptEnd;
      if (end !== undefined && end > cut) {
        cut = index;
        break;
      }
    }
    const blocks = [];
    let more = 0;
    let withRefs = 0;
    let later;
    for (let index = cut;index < lines.length; ) {
      const line = lines[index];
      const end = line.keptEnd;
      if (end !== undefined) {
        const indent = line.text.length - line.text.trimStart().length;
        for (const kept of lines.slice(index, end))
          blocks.push(kept.text.slice(indent));
        index = end;
        continue;
      }
      more += 1;
      if (line.ref)
        withRefs += 1;
      later ??= line.section;
      index += 1;
    }
    if (more === 0)
      return whole;
    const size = `the whole snapshot is about ${aboutTokens(measured)} tokens`;
    const open = openSection(lines, cut, limit);
    const offer = open ? `page.getByRef('${open.ref}').${call} shows all of the ${open.label} section. Or pass a larger maxTokens.` : later ? `page.getByRef('${later.ref}').${call} shows the ${later.label} section, which is not shown above. Or pass a larger maxTokens.` : "Pass a larger maxTokens.";
    const cutLine = `# cut: ${more} more lines (${withRefs} with refs); ${size}. ${offer}`;
    return [
      ...top,
      ...pinned,
      ...linesBefore(lines, cut),
      cutLine,
      ...blocks
    ].join(`
`);
  }
  function linesBefore(lines, cut) {
    return lines.slice(0, cut).map((line) => line.text);
  }
  function openSection(lines, cut, limit) {
    for (let index = 0;index < cut; index++) {
      const section = lines[index].section;
      if (section === undefined || section.end <= cut)
        continue;
      const own = lines.slice(index, section.end).map((line) => line.text);
      if (own.join(`
`).length <= limit)
        return section;
    }
    return;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/snapshot-inert.ts
  function inertRoots(json) {
    const roots = [];
    const pending = [...json].reverse();
    while (pending.length) {
      const node = pending.pop();
      if (!node)
        continue;
      if (node.inert)
        roots.push(node);
      else {
        const children = node.children ?? [];
        for (let index = children.length - 1;index >= 0; index--) {
          const child = children[index];
          if (child && typeof child !== "string")
            pending.push(child);
        }
      }
    }
    return roots;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/snapshot-hidden.ts
  function beside(hidden, node) {
    if (node.role === "iframe")
      return "no";
    return hidden === "carried" || node.ariaHidden ? "carried" : hidden;
  }
  function under(hidden, node) {
    if (node.role === "iframe")
      return "no";
    return hidden !== "no" || node.ariaHidden ? "enclosed" : "no";
  }
  function movable(hidden) {
    return hidden === "no" ? "no" : "carried";
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/snapshot-on-top.ts
  function onTopHead(result) {
    return (result.onTop ?? []).flatMap((layer) => layer.line.split(`
`));
  }
  function isOnTopLine(line) {
    return line.startsWith("# on top: ") || line.startsWith("#   its controls: ") || line.startsWith("# no longer on top: ");
  }
  function onTopDelta(previous, result) {
    const current = new Set((result.onTop ?? []).map((layer) => layer.ref));
    const removed = [];
    for (const line of previous.split(`
`)) {
      const match = /^# on top: (\S+ (?:"(?:[^"\\]|\\.)*" )?\[ref=([^\]]+)\])/.exec(line);
      if (match && !current.has(match[2]))
        removed.push(`# no longer on top: ${match[1]}`);
    }
    return [...onTopHead(result), ...removed];
  }
  function onTopContent(result) {
    const layers = (result.onTop ?? []).filter((layer) => layer.wholeView);
    if (!layers.length)
      return { first: [], rest: result.json };
    const front = new Map(layers.map((layer) => [layer.ref, []]));
    const nodes = [];
    const selected = new Set;
    const pending = [...result.json].reverse().map((node) => ({ node, hidden: "no" }));
    while (pending.length) {
      const candidate = pending.pop();
      if (!candidate)
        continue;
      const { node, hidden } = candidate;
      nodes.push(node);
      if (node.inert)
        continue;
      const block = node.onTop ? front.get(node.onTop) : undefined;
      if (block) {
        selected.add(node);
        block.push(candidate);
      } else {
        const below = beside(hidden, node);
        for (const child of [...node.children ?? []].reverse())
          if (typeof child !== "string")
            pending.push({ node: child, hidden: below });
      }
    }
    const remaining = new Map;
    for (const node of nodes.reverse()) {
      if (selected.has(node)) {
        remaining.set(node, undefined);
        continue;
      }
      const children = node.children?.flatMap((child) => {
        if (typeof child === "string" || !remaining.has(child))
          return [child];
        const kept = remaining.get(child);
        return kept ? [kept] : [];
      });
      const changed = children && (children.length !== node.children?.length || children.some((child, index) => child !== node.children?.[index]));
      remaining.set(node, changed ? { ...node, children } : node);
    }
    return {
      first: layers.flatMap((layer) => front.get(layer.ref) ?? []),
      rest: result.json.flatMap((node) => {
        const kept = remaining.get(node);
        return kept ? [kept] : [];
      })
    };
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/snapshot-unmarked.ts
  var PREFIX = "# refs missing: ";
  function unmarkedHead(result) {
    return result.unmarked ? [
      `${PREFIX}the check for clickable elements did not finish on this page (${result.unmarked.reason}). Some clickable elements may have no ref here, and content inside closed shadow roots may be missing. Take the snapshot again; if this line is still here, use a locator.`
    ] : [];
  }
  function isUnmarkedLine(line) {
    return line.startsWith(PREFIX);
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/snapshot-v1.ts
  var INTERACTIVE = new Set([
    "button",
    "link",
    "textbox",
    "checkbox",
    "radio",
    "combobox",
    "listbox",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "option",
    "searchbox",
    "slider",
    "spinbutton",
    "switch",
    "tab",
    "treeitem"
  ]);
  var FIELD = new Set([
    "textbox",
    "searchbox",
    "spinbutton",
    "slider",
    "combobox",
    "listbox",
    "checkbox",
    "radio",
    "switch",
    "menuitemcheckbox",
    "menuitemradio"
  ]);
  var SECTION = new Set([
    "banner",
    "navigation",
    "main",
    "complementary",
    "contentinfo",
    "search",
    "form",
    "region",
    "article",
    "iframe"
  ]);
  var KEPT = new Set([
    "dialog",
    "alertdialog",
    "alert",
    "status"
  ]);
  var KEPT_WITH_REF = new Set(["dialog", "alertdialog"]);
  function shownText(node) {
    return node.role === "iframe" ? undefined : node.text;
  }
  function sectionLabel(node) {
    return node.name ? `${node.role} ${JSON.stringify(node.name)}` : node.role;
  }
  function keptRef(node) {
    return KEPT_WITH_REF.has(node.role) || actionable(node);
  }
  var TEXT_LIMIT_CHARS = 3000 * CHARS_PER_TOKEN;
  var DEFAULT_MAX_TOKENS = 8000;
  var OWN_TEXT_CLIP = 80;
  var LONG_SELECT = 12;
  var SEPARATORS_ONLY = /^[\s|·•‧∙/\\\-–—‐›»«‹><:;,.()[\]{}]*$/;
  function withDefaults(passed) {
    return {
      text: passed.text,
      urls: passed.urls ?? false,
      maxTokens: passed.maxTokens ?? DEFAULT_MAX_TOKENS,
      ...passed.inert ? { inert: true } : {}
    };
  }
  function renderSnapshotV1(result, options) {
    const { urls, maxTokens } = options;
    const textForm = options.text === false ? null : walk(result, urls, true, options.inert === true);
    let text;
    if (textForm === null)
      text = "never";
    else if (options.text === true)
      text = "always";
    else
      text = joinedLength(textForm.lines) <= TEXT_LIMIT_CHARS ? "kept" : "leftOut";
    const form = {
      text,
      urls,
      maxTokens,
      ...options.inert ? { inert: true } : {}
    };
    return { text: renderForm(result, form, textForm), form };
  }
  function renderSnapshotV1As(result, form) {
    return renderForm(result, form, null);
  }
  function renderForm(result, form, walked) {
    const limit = form.maxTokens * CHARS_PER_TOKEN;
    const text = form.text === "kept" || form.text === "always";
    const shown = text && walked ? walked : walk(result, form.urls, text, form.inert === true);
    const omitted = shown.omitted;
    const inertHead = shown.skipped ? [
      `# not listed: ${omitted.length} lines (${omitted.filter((line) => line.ref).length} with refs) of this page are inert: nothing in them can be clicked or typed into now. Pass { inert: true } to list them.`
    ] : [];
    const partial = partialHead(result);
    const finish = (head, lines) => {
      const body = cap(head, partial, lines, limit);
      return [
        ...onTopHead(result),
        ...unmarkedHead(result),
        ...inertHead,
        ...body ? [body] : []
      ].join(`
`);
    };
    if (form.text !== "leftOut")
      return finish([], shown.lines);
    const textForm = walked ?? walk(result, form.urls, true, form.inert === true);
    const left = joinedLength(textForm.lines) - joinedLength(shown.lines);
    const about = aboutTokens(left);
    const notice = `# text left out: about ${about} tokens. Pass { text: true } to include it.`;
    return finish([notice], shown.lines);
  }
  function walk(result, urls, text, inert) {
    const partials = new Map;
    for (const partial of result.partial)
      partials.set(partial.ref, [...partials.get(partial.ref) ?? [], partial]);
    const omitted = [];
    let segment;
    let boundary;
    let skipped = 0;
    const printer = new Printer(urls, partials, inert, (node, text, level, hidden) => {
      skipped++;
      const line = printer.lines.at(-1);
      if (!segment || !boundary || boundary.line !== line || boundary.body !== line?.body || boundary.length !== printer.lines.length || boundary.level !== level) {
        segment = new Printer(urls, new Map, true);
        omitted.push(segment);
      }
      segment.walk([node], level, text, hidden);
      boundary = { line, body: line?.body, length: printer.lines.length, level };
    });
    const front = onTopContent(result);
    if (front.first.length) {
      for (const held of front.first)
        printer.walk([held.node], 0, true, held.hidden);
      printer.separateText();
    }
    printer.walk(front.rest, 0, text, "no");
    for (const unplaced of partials.values())
      for (const partial of unplaced)
        printer.comment(partialComment(partial), 0);
    return {
      lines: printedLines(printer.finish()),
      omitted: omitted.flatMap((segment) => printedLines(segment.finish())),
      skipped
    };
  }
  function printedLines(lines) {
    return lines.map((line) => ({
      text: "  ".repeat(line.level) + (line.textLine ? renderAriaSnapshotAsYaml([{ role: "text", text: line.body }]) : line.body),
      ref: line.ref,
      section: line.section,
      keptEnd: line.keptEnd
    }));
  }

  class Printer {
    urls;
    partials;
    inert;
    onOmit;
    lines = [];
    steps = [];
    textBoundary = 0;
    constructor(urls, partials, inert, onOmit) {
      this.urls = urls;
      this.partials = partials;
      this.inert = inert;
      this.onOmit = onOmit;
    }
    walk(children, level, text, hidden) {
      this.content({ children: [...children] }, level, text, hidden);
      for (let step = this.steps.pop();step; step = this.steps.pop()) {
        if (step.kind === "node")
          this.node(step.child, step.level, step.text, step.hidden);
        else if (step.kind === "piece")
          this.piece(step.raw, step.level, step.text);
        else if (step.kind === "kept")
          this.closeKept(step.node, step.header, step.level, step.hidden);
        else
          this.closeSection(step.node, step.header);
      }
    }
    separateText() {
      this.textBoundary = this.lines.length;
    }
    comment(body, level) {
      this.lines.push({ level, body, textLine: false, comment: true, ref: false });
    }
    finish() {
      const printed = [];
      const moved = [];
      for (const line of this.lines) {
        moved.push(printed.length);
        if (!separatorsOnly(line))
          printed.push(line);
      }
      moved.push(printed.length);
      for (const line of printed) {
        if (line.section)
          line.section.end = moved[line.section.end];
        if (line.keptEnd !== undefined)
          line.keptEnd = moved[line.keptEnd];
      }
      return printed;
    }
    omit(root) {
      const pending = [root];
      while (pending.length) {
        const node = pending.pop();
        if (!node)
          continue;
        if (node.ref)
          this.partials.delete(node.ref);
        for (const child of node.children ?? [])
          if (typeof child !== "string")
            pending.push(child);
      }
    }
    node(child, level, text, hidden) {
      if (typeof child !== "string" && child.inert && !this.inert) {
        this.onOmit?.(child, text, level, hidden);
        this.omit(child);
        return;
      }
      if (typeof child === "string")
        this.piece(child, level, text);
      else if (child.role === "text")
        this.piece(child.text ?? "", level, text);
      else if (KEPT.has(child.role))
        this.kept(child, level, hidden);
      else if (SECTION.has(child.role))
        this.section(child, level, text, hidden);
      else if (child.role === "heading")
        this.heading(child, level, hidden);
      else if (actionable(child) || fieldWithoutRef(child))
        this.control(child, level, text, hidden);
      else {
        if (child.role === "img") {
          if (child.name && text)
            this.element(copy(child, { ref: false, urls: false, hidden }), level);
        } else {
          const named = nameAsContent(child);
          if (named !== undefined)
            this.piece(named, level, text);
        }
        this.content(child, level, text, beside(hidden, child));
      }
    }
    content(node, level, text, hidden) {
      const children = node.children ?? [];
      for (let index = children.length - 1;index >= 0; index--)
        this.steps.push({
          kind: "node",
          child: children[index],
          level,
          text,
          hidden
        });
      const own = "role" in node ? shownText(node) : undefined;
      if (own !== undefined)
        this.steps.push({ kind: "piece", raw: own, level, text });
    }
    piece(raw, level, text) {
      if (!text || raw === "")
        return;
      const last = this.lines[this.lines.length - 1];
      if (this.lines.length > this.textBoundary && last?.textLine && last.level === level)
        last.body += ` ${raw}`;
      else
        this.lines.push({
          level,
          body: raw,
          textLine: true,
          comment: false,
          ref: false
        });
    }
    kept(node, level, inherited) {
      const hidden = movable(inherited);
      const header = this.header(node, level, keptRef(node), hidden);
      this.steps.push({ kind: "kept", node, header, level, hidden });
      this.content(node, level + 1, true, under(hidden, node));
    }
    closeKept(node, header, level, hidden) {
      const inside = this.lines.slice(header + 1);
      if (inside.length === 1 && inside[0].textLine && !separatorsOnly(inside[0])) {
        this.lines.length = header;
        this.element(copy(node, {
          ref: keptRef(node),
          urls: false,
          text: inside[0].body,
          hidden
        }), level);
      } else if (!this.close(header, Boolean(node.name)))
        return;
      this.lines[header].keptEnd = this.lines.length;
    }
    section(node, level, text, hidden) {
      const header = this.header(node, level, true, hidden);
      if (node.role === "iframe" && node.ref !== undefined) {
        for (const partial of this.partials.get(node.ref) ?? [])
          this.comment(partialComment(partial), level + 1);
        this.partials.delete(node.ref);
      }
      this.steps.push({ kind: "section", node, header });
      this.content(node, level + 1, text, under(hidden, node));
    }
    closeSection(node, header) {
      if (this.close(header, node.role === "iframe") && this.lines[header].body.endsWith(":") && node.ref !== undefined)
        this.lines[header].section = {
          ref: node.ref,
          label: sectionLabel(node),
          end: this.lines.length
        };
    }
    heading(node, level, hidden) {
      const own = node.name ? "" : ownText(node, this.inert);
      this.element(copy(node, {
        ref: actionable(node),
        urls: false,
        text: own === "" ? undefined : own,
        hidden
      }), level);
      this.content(node, level, false, beside(hidden, node));
    }
    control(node, level, text, hidden) {
      let value;
      if (node.text !== undefined && node.text !== node.name)
        value = text || node.role !== "generic" || node.name ? node.text : clip(node.text, OWN_TEXT_CLIP);
      else if (FIELD.has(node.role) && node.text === undefined) {
        const own = ownText(node, this.inert);
        if (own !== "" && own !== node.name)
          value = own;
      } else if (!node.name) {
        const label = ownText(node, this.inert) || (node.role === "link" && !this.urls ? node.url ?? "" : "");
        if (label !== "")
          value = text ? label : clip(label, OWN_TEXT_CLIP);
      }
      const line = copy(node, { ref: true, urls: this.urls, text: value, hidden });
      const choices = node.role === "combobox" || node.role === "listbox" ? nativeOptions(node, under(hidden, node)) : [];
      if (choices.length === 0)
        this.element(line, level);
      else {
        this.header(node, level, true, hidden, line);
        this.lines[this.lines.length - 1].body += ":";
        const shown = text || choices.length <= LONG_SELECT ? choices : choices.filter((choice) => choice.option.selected === true);
        for (const choice of shown)
          this.element(copy(choice.option, {
            ref: false,
            urls: false,
            text: choice.option.text,
            hidden: choice.hidden
          }), level + 1);
        if (shown.length < choices.length)
          this.lines.push({
            level: level + 1,
            body: `- text: ${choices.length - shown.length} more options`,
            textLine: false,
            comment: false,
            ref: false
          });
      }
      this.content(node, level, false, beside(hidden, node));
    }
    element(line, level) {
      const bodies = renderAriaSnapshotAsYaml([line]).split(`
`);
      for (const [index, body] of bodies.entries())
        this.lines.push({
          level,
          body,
          textLine: false,
          comment: false,
          ref: index === 0 && line.ref !== undefined
        });
    }
    header(node, level, ref, hidden, line = copy(node, { ref, urls: false, hidden })) {
      const { text: _text, url: _url, placeholder: _placeholder, ...key } = line;
      this.lines.push({
        level,
        body: renderAriaSnapshotAsYaml([key]),
        textLine: false,
        comment: false,
        ref: key.ref !== undefined
      });
      return this.lines.length - 1;
    }
    close(header, keepEmpty) {
      const inside = this.lines.slice(header + 1);
      if (inside.some((line) => !line.comment && !separatorsOnly(line))) {
        this.lines[header].body += ":";
        return true;
      }
      if (keepEmpty || inside.some((line) => line.comment))
        return true;
      this.lines.length = header;
      return false;
    }
  }
  function actionable(node) {
    return node.ref !== undefined && (INTERACTIVE.has(node.role) || node.cursor === "pointer");
  }
  function fieldWithoutRef(node) {
    return node.ref === undefined && FIELD.has(node.role);
  }
  function copy(node, keep) {
    const { children: _children, ref, cursor, url, text: _text, ...line } = node;
    const copied = { ...line };
    if (keep.ref && ref !== undefined) {
      copied.ref = ref;
      if (cursor !== undefined && !INTERACTIVE.has(node.role))
        copied.cursor = cursor;
    }
    if (keep.urls && url !== undefined)
      copied.url = url;
    if (keep.text !== undefined)
      copied.text = keep.text;
    if (keep.hidden === "carried")
      copied.ariaHidden = true;
    return copied;
  }
  function nativeOptions(select, hidden) {
    const options = [];
    const visit = (children, hidden) => {
      for (const child of children ?? []) {
        if (typeof child === "string")
          continue;
        if (child.role === "option" && !child.ref)
          options.push({ option: child, hidden });
        else if (child.role === "group" && !actionable(child))
          visit(child.children, beside(hidden, child));
      }
    };
    visit(select.children, hidden);
    return options;
  }
  function separatorsOnly(line) {
    return line.textLine && SEPARATORS_ONLY.test(line.body);
  }
  function nameAsContent(node) {
    if (!node.name || node.text !== undefined || node.role === "heading" || fieldWithoutRef(node))
      return;
    return saysNothing(node.children) ? node.name : undefined;
  }
  function saysNothing(children) {
    const pending = [];
    const add = (nodes) => {
      for (const node of nodes ?? [])
        pending.push(node);
    };
    add(children);
    for (let item = pending.pop();item !== undefined; item = pending.pop()) {
      if (typeof item === "string") {
        if (item !== "")
          return false;
      } else if (shownText(item) || item.name)
        return false;
      else
        add(item.children);
    }
    return true;
  }
  function ownText(node, inert) {
    const pieces = [];
    const stack = [node];
    for (let item = stack.pop();item !== undefined; item = stack.pop()) {
      if (typeof item === "string") {
        pieces.push(item);
        continue;
      }
      const shown = shownText(item);
      if (shown !== undefined)
        pieces.push(shown);
      const children = item.children ?? [];
      for (let index = children.length - 1;index >= 0; index--) {
        const child = children[index];
        if (typeof child !== "string" && child.inert && !inert)
          continue;
        if (typeof child === "string" || child.role === "text")
          stack.push(child);
        else if (!actionable(child) && !fieldWithoutRef(child))
          stack.push(nameAsContent(child) ?? child);
      }
    }
    return pieces.filter((piece) => piece !== "").join(" ");
  }
  function clip(text, length) {
    if (text.length <= length)
      return text;
    const last = text.charCodeAt(length - 1);
    if (last >= 55296 && last <= 56319)
      length--;
    return `${text.slice(0, length).trimEnd()}…`;
  }
  function partialComment(partial) {
    return `# partial: ${partial.frame} not read (${partial.reason})`;
  }
  function joinedLength(lines) {
    return lines.reduce((length, line, index) => length + line.text.length + (index > 0 ? 1 : 0), 0);
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/snapshot.ts
  var FULL_CALL = "ariaSnapshot({ mode: 'full' })";
  function comment(partial) {
    return `# partial: ${partial.frame} not read (${partial.reason})`;
  }
  function treeLines(json, keepFallback) {
    const lines = [];
    const steps = [];
    const later = (children, depth) => {
      for (let index = children.length - 1;index >= 0; index--)
        steps.push({ child: children[index], depth });
    };
    later(json, 0);
    for (let step = steps.pop();step; step = steps.pop()) {
      const indent = "  ".repeat(step.depth);
      const { child } = step;
      if (typeof child === "string" || child.role === "text") {
        const text = typeof child === "string" ? child : child.text || "";
        const line = renderAriaSnapshotAsYaml([{ role: "text", text }]);
        if (line !== "")
          lines.push({ text: indent + line });
        continue;
      }
      const { children, text: _text, ...own } = child;
      const text = keepFallback ? child.text : shownText(child);
      const alone = text === undefined ? own : { ...own, text };
      const [key, ...rest] = renderAriaSnapshotAsYaml([alone]).split(`
`);
      const block = text === undefined && own.url === undefined && own.placeholder === undefined && (children?.length ?? 0) > 0;
      lines.push({ text: indent + key + (block ? ":" : ""), node: child });
      for (const line of rest)
        lines.push({ text: indent + line });
      if (text === undefined && children)
        later(children, step.depth + 1);
    }
    return lines;
  }
  function iframeLine(lines, ref) {
    const placed = lines.findIndex((line) => line.node?.ref === ref);
    if (placed !== -1)
      return placed;
    const tag = `[ref=${ref}]`;
    return lines.findIndex((line) => /^\s*- /.test(line.text) && line.text.includes(tag));
  }
  function yamlLines(result, keepFallback) {
    const lines = treeLines(result.json, keepFallback);
    if (result.partial.length === 0)
      return lines;
    const placed = result.partial.map((partial) => ({
      partial,
      line: iframeLine(lines, partial.ref)
    }));
    const unplaced = [];
    for (const { partial, line } of placed.sort((a, b) => b.line - a.line)) {
      if (line === -1) {
        unplaced.unshift({ text: comment(partial) });
        continue;
      }
      const indent = /^\s*/.exec(lines[line]?.text ?? "")?.[0] ?? "";
      lines.splice(line + 1, 0, { text: `${indent}  ${comment(partial)}` });
    }
    return [...lines, ...unplaced];
  }
  function renderSnapshot(result) {
    return yamlLines(result, true).map((line) => line.text).join(`
`);
  }
  function renderFullSnapshot(result, maxTokens) {
    const roots = inertRoots(result.json);
    const count = roots.length ? treeLines(roots, false).length : 0;
    const head = count ? [
      `# inert: ${count} lines of this page cannot be clicked or typed into now. page.ariaSnapshot() lists what can.`
    ] : [];
    const body = cap([], partialHead(result), printed(yamlLines(result, false)), maxTokens * CHARS_PER_TOKEN, FULL_CALL);
    return [
      ...onTopHead(result),
      ...unmarkedHead(result),
      ...head,
      ...body ? [body] : []
    ].join(`
`);
  }
  function printed(lines) {
    const ends = lines.map(() => lines.length);
    const open = [];
    for (let index = 0;index < lines.length; index++) {
      const text = lines[index].text;
      const indent = text.length - text.trimStart().length;
      for (let last = open.at(-1);last !== undefined && last.indent >= indent; last = open.at(-1)) {
        ends[last.index] = index;
        open.pop();
      }
      open.push({ index, indent });
    }
    return lines.map(({ text, node }, index) => {
      const line = { text, ref: text.includes("[ref=") };
      const end = ends[index];
      if (node === undefined)
        return line;
      if (KEPT.has(node.role))
        line.keptEnd = end;
      else if (SECTION.has(node.role) && node.ref !== undefined && end > index + 1)
        line.section = { ref: node.ref, label: sectionLabel(node), end };
      return line;
    });
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/snapshot-delta.ts
  var NO_BASELINE = "# whole page: no earlier snapshot of this page";
  var NO_CHANGE = "# no change since your last snapshot of this tab";
  var TOO_MUCH = "# whole page: too much differs from your last snapshot to list as changes";
  var NO_TIME = "# whole page: no time was left to look for an earlier snapshot of this page";
  var CONTEXT = 3;
  var MAX_CHANGED_LINES = 1000;
  function renderDelta(stored, result, passed) {
    if (stored === null) {
      const whole = renderSnapshotV1(result, withDefaults(passed));
      return {
        returned: [
          NO_BASELINE,
          ...onTopHead(result),
          ...unmarkedHead(result),
          withoutReadHeads(whole.text)
        ].join(`
`),
        baseline: whole
      };
    }
    const { form } = stored;
    if (agrees(passed, form)) {
      const current = renderSnapshotV1As(result, form);
      const changes = listChanges(stored.text, current);
      if (changes !== null) {
        const [status, ...body] = changes.split(`
`);
        return {
          returned: [
            status,
            ...onTopDelta(stored.text, result),
            ...unmarkedHead(result),
            ...body
          ].join(`
`),
          baseline: { text: current, form }
        };
      }
    }
    const whole = renderSnapshotV1(result, {
      text: passed.text ?? passedText(form.text),
      urls: passed.urls ?? form.urls,
      maxTokens: passed.maxTokens ?? form.maxTokens,
      inert: passed.inert ?? form.inert ?? false
    });
    return {
      returned: [
        TOO_MUCH,
        ...onTopDelta(stored.text, result),
        ...unmarkedHead(result),
        withoutReadHeads(whole.text)
      ].join(`
`),
      baseline: whole
    };
  }
  function renderUncompared(result, passed) {
    return [
      NO_TIME,
      ...onTopHead(result),
      ...unmarkedHead(result),
      withoutReadHeads(renderSnapshotV1(result, withDefaults(passed)).text)
    ].join(`
`);
  }
  function agrees(passed, form) {
    return (passed.text === undefined || passed.text === showsText(form.text)) && (passed.urls === undefined || passed.urls === form.urls) && (passed.maxTokens === undefined || passed.maxTokens === form.maxTokens) && (passed.inert === undefined || passed.inert === (form.inert ?? false));
  }
  function showsText(text) {
    return text === "kept" || text === "always";
  }
  function passedText(text) {
    if (text === "always")
      return true;
    if (text === "never")
      return false;
    return;
  }
  function sizeLine(line) {
    return isOnTopLine(line) || isUnmarkedLine(line) || line.startsWith("# text left out: ") || line.startsWith("# cut: ") || line.startsWith("# not listed: ");
  }
  function listChanges(previous, current) {
    const before = previous.split(`
`).filter((line) => !sizeLine(line));
    const after = current.split(`
`).filter((line) => !sizeLine(line));
    const edits = diff(before, after, current.length);
    if (edits === null)
      return null;
    if (edits.every((edit) => edit.kind === " "))
      return NO_CHANGE;
    const changes = hunks(edits, before, after).join(`
`);
    if (changes.length > current.length / 2)
      return null;
    const added = edits.filter((edit) => edit.kind === "+").length;
    const removed = edits.filter((edit) => edit.kind === "-").length;
    return `# changes since your last snapshot of this tab: ${added} added, ${removed} removed
${changes}`;
  }
  function diff(before, after, limit) {
    let head = 0;
    while (head < before.length && head < after.length && before[head] === after[head])
      head += 1;
    let tail = 0;
    while (tail < before.length - head && tail < after.length - head && before[before.length - 1 - tail] === after[after.length - 1 - tail])
      tail += 1;
    const n = before.length - head - tail;
    const m = after.length - head - tail;
    if (unmatchedCost(before, after, head, n, m) > limit / 2)
      return null;
    let shortest = Number.POSITIVE_INFINITY;
    for (let index = head;index < head + n; index++)
      shortest = Math.min(shortest, before[index].length);
    for (let index = head;index < head + m; index++)
      shortest = Math.min(shortest, after[index].length);
    const most = Math.min(MAX_CHANGED_LINES, n + m, n + m === 0 ? 0 : Math.floor(limit / 2 / (shortest + 2)));
    const middle = middleScript(before, after, head, n, m, most);
    if (middle === null)
      return null;
    const edits = [];
    for (let index = 0;index < head; index++)
      edits.push({ kind: " ", before: index, after: index });
    edits.push(...middle);
    for (let index = 0;index < tail; index++)
      edits.push({
        kind: " ",
        before: head + n + index,
        after: head + m + index
      });
    return edits;
  }
  function unmatchedCost(before, after, offset, n, m) {
    const spare = new Map;
    for (let index = offset;index < offset + m; index++)
      spare.set(after[index], (spare.get(after[index]) ?? 0) + 1);
    let cost = 0;
    for (let index = offset;index < offset + n; index++) {
      const left = spare.get(before[index]) ?? 0;
      if (left > 0)
        spare.set(before[index], left - 1);
      else
        cost += before[index].length + 2;
    }
    for (const [line, left] of spare)
      cost += left * (line.length + 2);
    return cost;
  }
  function middleScript(before, after, offset, n, m, most) {
    const width = 2 * most + 3;
    const reach = new Int32Array(width);
    const rounds = [];
    const at = (k) => k + most + 1;
    for (let d = 0;d <= most; d++) {
      for (let k = -d;k <= d; k += 2) {
        const down = k === -d || k !== d && reach[at(k - 1)] < reach[at(k + 1)];
        let x = down ? reach[at(k + 1)] : reach[at(k - 1)] + 1;
        let y = x - k;
        while (x < n && y < m && before[offset + x] === after[offset + y]) {
          x += 1;
          y += 1;
        }
        reach[at(k)] = x;
        if (x >= n && y >= m) {
          rounds.push(reach.slice(at(-d), at(d) + 1));
          return walkBack(rounds, n, m, offset);
        }
      }
      rounds.push(reach.slice(at(-d), at(d) + 1));
    }
    return null;
  }
  function walkBack(rounds, n, m, offset) {
    const reversed = [];
    let x = n;
    let y = m;
    for (let d = rounds.length - 1;d > 0; d--) {
      const k = x - y;
      const previous = rounds[d - 1];
      const at = (diagonal) => diagonal + d - 1;
      const down = k === -d || k !== d && previous[at(k - 1)] < previous[at(k + 1)];
      const fromK = down ? k + 1 : k - 1;
      const fromX = previous[at(fromK)];
      const fromY = fromX - fromK;
      while (x > (down ? fromX : fromX + 1) && y > (down ? fromY + 1 : fromY)) {
        x -= 1;
        y -= 1;
        reversed.push({ kind: " ", before: offset + x, after: offset + y });
      }
      if (down) {
        y -= 1;
        reversed.push({ kind: "+", before: offset + x, after: offset + y });
      } else {
        x -= 1;
        reversed.push({ kind: "-", before: offset + x, after: offset + y });
      }
    }
    while (x > 0 && y > 0) {
      x -= 1;
      y -= 1;
      reversed.push({ kind: " ", before: offset + x, after: offset + y });
    }
    return reversed.reverse();
  }
  function hunks(edits, before, after) {
    const out = [];
    let index = 0;
    while (index < edits.length) {
      if (edits[index].kind === " ") {
        index += 1;
        continue;
      }
      const start = Math.max(0, index - CONTEXT);
      let end = index;
      let quiet = 0;
      for (let next = index;next < edits.length; next++) {
        if (edits[next].kind === " ") {
          quiet += 1;
          if (quiet > 2 * CONTEXT)
            break;
        } else {
          quiet = 0;
          end = next;
        }
      }
      const stop = Math.min(edits.length, end + 1 + CONTEXT);
      const lines = edits.slice(start, stop);
      out.push(blockLine(lines, before, after));
      for (const edit of lines)
        out.push(edit.kind + (edit.kind === "+" ? after[edit.after] : before[edit.before]));
      index = stop;
    }
    return out;
  }
  function blockLine(lines, before, after) {
    const first = lines.find((edit) => edit.kind !== " ");
    if (first === undefined)
      return "@@";
    const removesOnly = lines.every((edit) => edit.kind !== "+");
    const text = removesOnly ? before : after;
    const position = removesOnly ? first.before : first.after;
    const changed = first.kind === "+" ? after[first.after] : before[first.before];
    const depth = indentOf(changed);
    for (let index = position - 1;index >= 0; index--) {
      if (indentOf(text[index]) < depth)
        return `@@ ${text[index].trimStart().replace(/^- /, "").replace(/:$/, "")}`;
    }
    return "@@";
  }
  function indentOf(line) {
    return line.length - line.trimStart().length;
  }
  function withoutReadHeads(text) {
    return text.split(`
`).filter((line) => !isOnTopLine(line) && !isUnmarkedLine(line)).join(`
`);
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/snapshot-late.ts
  var LATE_SNAPSHOT = "return";
  async function baselineOp(late, deadline, op) {
    const left = deadline.remaining();
    if (late === "fail")
      return { value: await op(left ?? 0) };
    if (left === null)
      return null;
    try {
      return { value: await op(left) };
    } catch (error) {
      if (error instanceof Error && Reflect.get(error, "code") === "wait_timeout")
        return null;
      throw error;
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/snapshot-text.ts
  var SNAPSHOT_TEXT = "rust";
  var comparisons = (() => {
    const counters = Reflect.get(globalThis, "__neo_compare_snapshots");
    return typeof counters === "object" && counters !== null ? counters : null;
  })();
  var compareEngines = comparisons !== null;
  function compareSnapshots(api, rust, prelude) {
    if (comparisons === null)
      return;
    if (rust.snapshot.startsWith(NO_TIME) || prelude.text.startsWith(NO_TIME)) {
      comparisons.noTime += 1;
      return;
    }
    comparisons.compared += 1;
    const difference = textDifference("text", rust.snapshot, prelude.text) ?? pendingDifference(rust.pending ?? null, prelude.pending);
    if (difference === null)
      return;
    comparisons.differed += 1;
    throw internalError(api, `the two snapshot engines differ: ${difference}`);
  }
  function textDifference(what, rust, prelude) {
    if (rust === prelude)
      return null;
    const rustLines = rust.split(`
`);
    const preludeLines = prelude.split(`
`);
    let line = 0;
    while (line < rustLines.length && line < preludeLines.length && rustLines[line] === preludeLines[line])
      line += 1;
    return `${what} at line ${line + 1} (Rust's is ${rust.length} UTF-16 units, the prelude's ${prelude.length})`;
  }
  function pendingDifference(rust, prelude) {
    if (rust === null || prelude === null)
      return rust === prelude ? null : `pending baseline recorded by ${rust === null ? "the prelude" : "Rust"} only`;
    const text = textDifference("pending text", rust.text, prelude.text);
    if (text !== null)
      return text;
    for (const field of ["text", "urls", "maxTokens"])
      if (rust.form[field] !== prelude.form[field])
        return `pending form's ${field}`;
    if (rust.form.inert === true !== (prelude.form.inert === true))
      return "pending form's inert";
    return null;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/timeouts.ts
  var DEFAULT_TIMEOUT = 30000;
  var DEFAULT_EXPECT_TIMEOUT = 5000;
  var DEFAULT_NAVIGATION_TIMEOUT = 30000;
  function timeoutMs(api, timeout) {
    if (!Number.isFinite(timeout) || timeout < 0)
      throw clientError(api, `timeout: expected a non-negative number, got ${timeout}`);
    return Math.ceil(timeout);
  }
  function headerTimeout(api, resolved) {
    if (typeof resolved === "number")
      return { timeoutMs: timeoutMs(api, resolved) };
    return {
      timeoutMs: timeoutMs(api, resolved.timeout),
      ...resolved.builtIn ? { timeoutBuiltIn: true } : {}
    };
  }

  class TimeoutSettings {
    parent;
    defaultTimeout;
    defaultNavigationTimeout;
    constructor(parent) {
      this.parent = parent;
    }
    setDefaultTimeout(timeout) {
      this.defaultTimeout = timeout;
    }
    setDefaultNavigationTimeout(timeout) {
      this.defaultNavigationTimeout = timeout;
    }
    timeout(options) {
      return this.resolved(options).timeout;
    }
    resolved(options) {
      if (typeof options?.timeout === "number")
        return { timeout: options.timeout };
      const set = this.set();
      return set === undefined ? { timeout: DEFAULT_TIMEOUT, builtIn: true } : { timeout: set };
    }
    navigationTimeout(options) {
      if (typeof options?.timeout === "number")
        return options.timeout;
      return this.inheritedNavigation();
    }
    set() {
      return this.defaultTimeout ?? this.parent?.set();
    }
    inheritedNavigation() {
      return this.defaultNavigationTimeout ?? this.defaultTimeout ?? this.parent?.inheritedNavigation() ?? DEFAULT_NAVIGATION_TIMEOUT;
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/url.ts
  function normalizeUrl(text) {
    return URL.parse(text)?.href ?? text;
  }
  function globMatches(glob, url) {
    if (glob === "")
      return true;
    return new RegExp(globToRegexPattern(glob)).test(url);
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/frame.ts
  function knownLoadState(state) {
    if (state === "networkidle0")
      return "networkidle";
    if (state === "load" || state === "domcontentloaded" || state === "networkidle" || state === "commit")
      return state;
    return null;
  }
  function loadStateError(name) {
    return `${name}: expected one of (load|domcontentloaded|networkidle|commit)`;
  }
  function loadState(api, name, state) {
    const known = knownLoadState(state);
    if (known === null)
      throw plainError(api, loadStateError(name));
    return known;
  }
  function snapshotV1Options(api, options) {
    const { text, urls, maxTokens, delta, inert } = options;
    for (const [name, value] of [
      ["text", text],
      ["urls", urls],
      ["delta", delta],
      ["inert", inert]
    ])
      if (value !== undefined && typeof value !== "boolean")
        throw clientError(api, `${name}: expected boolean, got ${typeof value}`);
    return {
      text,
      urls,
      maxTokens: maxTokensOption(api, maxTokens),
      delta: delta ?? false,
      inert
    };
  }
  function locatorAsk(ask) {
    if (!("format" in ask))
      return ask;
    const { format, compare } = ask;
    if (format === "playwright" || "full" in format)
      return { format, compare };
    const { text, urls, maxTokens, inert } = format.neo;
    return { format: { neo: { text, urls, maxTokens, inert } }, compare };
  }
  function textCall(api, selector, options) {
    const mode = options.mode ?? (upstreamSnapshots ? "default" : "ai");
    if (upstreamSnapshots)
      return { mode, format: "playwright" };
    if (mode === "default")
      return { mode, format: "playwright" };
    if (mode === "full")
      return {
        mode: "ai",
        format: { full: { maxTokens: maxTokensOption(api, options.maxTokens) } }
      };
    if (mode !== "ai")
      throw clientError(api, "mode: expected one of (ai|default|full)");
    const { delta, ...passed } = snapshotV1Options(api, options);
    return {
      mode,
      format: { neo: selector === null ? { ...passed, delta } : passed }
    };
  }
  function maxTokensOption(api, maxTokens) {
    if (maxTokens !== undefined && !(typeof maxTokens === "number" && Number.isFinite(maxTokens) && maxTokens > 0))
      throw clientError(api, `maxTokens: expected a positive number, got ${String(maxTokens)}`);
    return maxTokens;
  }

  class Frame extends EventEmitter {
    _page;
    _id;
    _name = "";
    _url = "";
    _parentFrame;
    _detached = false;
    #eventView = null;
    constructor(page, id, parent) {
      super();
      this._page = page;
      this._id = id;
      this._parentFrame = parent;
      markHandle(this);
    }
    page() {
      return this._page;
    }
    name() {
      return this.#eventView?.info.name ?? this._name;
    }
    url() {
      return this.#eventView?.info.url ?? (this._id === null ? this._page._url : this._url);
    }
    _duringEvent(info, event, read) {
      const previous = this.#eventView;
      this.#eventView = { info, detached: event === "framedetached" };
      try {
        return read();
      } finally {
        this.#eventView = previous;
      }
    }
    parentFrame() {
      return this._parentFrame;
    }
    childFrames() {
      return this._page.frames().filter((frame) => frame._parentFrame === this);
    }
    isDetached() {
      return this.#eventView?.detached ?? this._detached;
    }
    toJSON() {
      return { name: this.name(), url: this.url() };
    }
    locator(selector, options) {
      return this._locator("frame.locator", selector, options);
    }
    _locator(api, selector, options) {
      return new Locator(this, withLocatorOptions(api, this, selector, options));
    }
    getByTestId(testId) {
      return this.locator(getByTestIdSelector(testIdAttributeName(), testId));
    }
    getByAltText(text, options) {
      return this.locator(getByAltTextSelector(text, options));
    }
    getByLabel(text, options) {
      return this.locator(getByLabelSelector(text, options));
    }
    getByPlaceholder(text, options) {
      return this.locator(getByPlaceholderSelector(text, options));
    }
    getByText(text, options) {
      return this.locator(getByTextSelector(text, options));
    }
    getByTitle(text, options) {
      return this.locator(getByTitleSelector(text, options));
    }
    getByRole(role, options = {}) {
      return this.locator(getByRoleSelector(role, options));
    }
    frameLocator(selector) {
      return new FrameLocator(this, selector === undefined ? kAnyFrameSelector : selector);
    }
    click(selector, options) {
      return this._click("frame.click", selector, options);
    }
    dblclick(selector, options) {
      return this._dblclick("frame.dblclick", selector, options);
    }
    hover(selector, options) {
      return this._hover("frame.hover", selector, options);
    }
    check(selector, options) {
      return this._check("frame.check", selector, true, options);
    }
    uncheck(selector, options) {
      return this._check("frame.uncheck", selector, false, options);
    }
    setChecked(selector, checked, options) {
      return this._check("frame.setChecked", selector, checked, options);
    }
    dragAndDrop(source, target, options) {
      return this._dragAndDrop("frame.dragAndDrop", source, target, options);
    }
    fill(selector, value, options) {
      return this._fill("frame.fill", selector, value, options);
    }
    press(selector, key, options) {
      return this._press("frame.press", selector, key, options);
    }
    type(selector, text, options) {
      return this._type("frame.type", selector, text, options);
    }
    focus(selector, options) {
      return this._focus("frame.focus", selector, options);
    }
    selectOption(selector, values, options) {
      return this._selectOption("frame.selectOption", selector, values, options);
    }
    setInputFiles(selector, files, options) {
      return this._setInputFiles("frame.setInputFiles", selector, files, options);
    }
    dispatchEvent(selector, type, eventInit, options) {
      return this._dispatchEvent("frame.dispatchEvent", selector, type, eventInit, options);
    }
    textContent(selector, options) {
      return this._read("locator.textContent", "frame.textContent", selector, options);
    }
    innerText(selector, options) {
      return this._read("locator.innerText", "frame.innerText", selector, options);
    }
    innerHTML(selector, options) {
      return this._read("locator.innerHTML", "frame.innerHTML", selector, options);
    }
    getAttribute(selector, name, options) {
      return this._getAttribute("frame.getAttribute", selector, name, options);
    }
    inputValue(selector, options) {
      return this._read("locator.inputValue", "frame.inputValue", selector, options);
    }
    isChecked(selector, options) {
      return this._read("locator.isChecked", "frame.isChecked", selector, options);
    }
    isDisabled(selector, options) {
      return this._read("locator.isDisabled", "frame.isDisabled", selector, options);
    }
    isEditable(selector, options) {
      return this._read("locator.isEditable", "frame.isEditable", selector, options);
    }
    isEnabled(selector, options) {
      return this._read("locator.isEnabled", "frame.isEnabled", selector, options);
    }
    isHidden(selector, options) {
      return this._isVisible("locator.isHidden", "frame.isHidden", selector, options);
    }
    isVisible(selector, options) {
      return this._isVisible("locator.isVisible", "frame.isVisible", selector, options);
    }
    $(selector, options) {
      return this._elementHandle("frame.$", selector, options?.strict === true, true);
    }
    $$(selector) {
      return this._elementHandles("frame.$$", selector);
    }
    async $eval(selector, pageFunction, arg) {
      const site = captureSite();
      assertMaxArguments("frame.$eval", arguments.length, 3);
      const api = "frame.$eval";
      return await this._evaluateOn(api, site, selector, false, pageCall(api, "query", pageFunction, arg), true);
    }
    async $$eval(selector, pageFunction, arg) {
      assertMaxArguments("frame.$$eval", arguments.length, 3);
      const api = "frame.$$eval";
      return await this._evaluateAll(api, selector, pageCall(api, "query", pageFunction, arg));
    }
    waitForSelector(selector, options) {
      return this._waitForSelector("frame.waitForSelector", selector, options, false);
    }
    goto(url, options) {
      return this._goto("frame.goto", url, options);
    }
    waitForLoadState(state, options) {
      const site = captureSite();
      return this._waitForLoadState("frame.waitForLoadState", site, state, options);
    }
    waitForNavigation(options) {
      return this._page._waitForNavigation("frame.waitForNavigation", this, options);
    }
    waitForURL(url, options) {
      const site = captureSite();
      return this._page._waitForURL("frame.waitForURL", site, this, url, options);
    }
    async title() {
      const site = captureSite();
      const api = "frame.title";
      const { page, frame } = await this._frameArgs(api);
      return await send["page.title"](site, this._call(api, 0), { page, frame });
    }
    content(options = {}) {
      return this._content("frame.content", options);
    }
    addScriptTag(options = {}) {
      return this._addTag("frame.addScriptTag", "page.addScriptTag", options);
    }
    addStyleTag(options = {}) {
      return this._addTag("frame.addStyleTag", "page.addStyleTag", options);
    }
    setContent(html, options) {
      return this._setContent("frame.setContent", html, options);
    }
    async evaluate(pageFunction, arg, options) {
      assertMaxArguments("frame.evaluate", arguments.length, 3);
      return await this._evaluate("frame.evaluate", pageFunction, arg, options);
    }
    waitForFunction(pageFunction, arg, options) {
      return this._waitForFunction("frame.waitForFunction", pageFunction, arg, options);
    }
    async waitForTimeout(timeout) {
      await sleep("frame.waitForTimeout", timeout);
      await this._page._context._refreshUsedFrames("frame.waitForTimeout");
    }
    _call(api, timeout) {
      return { api, ...headerTimeout(api, timeout) };
    }
    _timeout(options) {
      return this._page._timeoutSettings.timeout(options);
    }
    _wait(api, options) {
      return {
        ...this._page._timeoutSettings.resolved(options),
        signal: signalOf(api, options)
      };
    }
    _navigationTimeout(options) {
      return this._page._timeoutSettings.navigationTimeout(options);
    }
    async _frameArgs(api) {
      const page = await this._page._brand(api);
      return this._id === null ? { page } : { page, frame: this._id };
    }
    async _locatorBrand(api, selector) {
      if (typeof selector !== "string")
        throw clientError(api, `selector: expected string, got ${typeof selector}`);
      return locatorBrand(api, await this._page._brand(api), this._id, selector);
    }
    async _targetArgs(api, selector, strict) {
      return {
        target: await this._locatorBrand(api, selector),
        strict: strict === true ? "strict" : "firstMatch"
      };
    }
    async _selectorOp(op, site, api, selector, strict, wait, args) {
      const input = {
        ...await this._targetArgs(api, selector, strict),
        ...args
      };
      return await invoke(op, site, this._call(api, wait), input, wait.signal);
    }
    async _click(api, selector, options = {}) {
      const site = captureSite();
      const wait = this._wait(api, options);
      const deadline = new EventDeadline(api, null, Date.now(), wait.timeout);
      const strict = options.strict;
      const picked = pick(options, OPTION_KEYS["locator.click"]);
      const addressed = await this._targetArgs(api, selector, strict);
      const result = await send["locator.click"](site, this._call(api, wait), { ...addressed, ...picked }, wait.signal);
      if (result?.navigation) {
        try {
          await this._page._context._events.publishNavigation(this._page, result.navigation, api, deadline, wait.signal);
        } catch (error) {
          if (error instanceof Error)
            Object.assign(error, { delivery: "unknown", retryable: false });
          throw error;
        }
      }
    }
    async _dblclick(api, selector, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const picked = pick(options, OPTION_KEYS["locator.dblclick"]);
      const addressed = await this._targetArgs(api, selector, strict);
      await send["locator.dblclick"](site, this._call(api, wait), { ...addressed, ...picked }, wait.signal);
    }
    async _hover(api, selector, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const picked = pick(options, OPTION_KEYS["locator.hover"]);
      const addressed = await this._targetArgs(api, selector, strict);
      await send["locator.hover"](site, this._call(api, wait), { ...addressed, ...picked }, wait.signal);
    }
    async _check(api, selector, checked, options = {}) {
      const site = captureSite();
      const op = checked ? "locator.check" : "locator.uncheck";
      const strict = options.strict;
      const wait = this._wait(api, options);
      const picked = pick(options, OPTION_KEYS[op]);
      const addressed = await this._targetArgs(api, selector, strict);
      await send[op](site, this._call(api, wait), { ...addressed, ...picked }, wait.signal);
    }
    async _dragAndDrop(api, source, target, options = {}) {
      const site = captureSite();
      const wait = this._wait(api, options);
      const to = await this._locatorBrand(api, target);
      const strict = options.strict;
      const picked = pick(options, OPTION_KEYS["locator.dragTo"]);
      const addressed = await this._targetArgs(api, source, strict);
      await send["locator.dragTo"](site, this._call(api, wait), { ...addressed, to, ...picked }, wait.signal);
    }
    async _fill(api, selector, value, options = {}) {
      const site = captureSite();
      if (typeof value !== "string")
        throw clientError(api, `value: expected string, got ${typeof value}`);
      const strict = options.strict;
      const wait = this._wait(api, options);
      const picked = pick(options, OPTION_KEYS["locator.fill"]);
      const addressed = await this._targetArgs(api, selector, strict);
      await send["locator.fill"](site, this._call(api, wait), { ...addressed, value, ...picked }, wait.signal);
    }
    async _press(api, selector, key, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const picked = pick(options, OPTION_KEYS["locator.press"]);
      const addressed = await this._targetArgs(api, selector, strict);
      await send["locator.press"](site, this._call(api, wait), { ...addressed, key, ...picked }, wait.signal);
    }
    async _type(api, selector, text, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const picked = pick(options, OPTION_KEYS["locator.pressSequentially"]);
      const addressed = await this._targetArgs(api, selector, strict);
      await send["locator.pressSequentially"](site, this._call(api, wait), { ...addressed, text, ...picked }, wait.signal);
    }
    async _focus(api, selector, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const addressed = await this._targetArgs(api, selector, strict);
      await send["locator.focus"](site, this._call(api, wait), { ...addressed }, wait.signal);
    }
    async _blur(api, selector, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const addressed = await this._targetArgs(api, selector, strict);
      await send["locator.blur"](site, this._call(api, wait), { ...addressed }, wait.signal);
    }
    async _selectOption(api, selector, values, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const converted = selectOptionValues(api, values);
      const picked = pick(options, ["force"]);
      const addressed = await this._targetArgs(api, selector, strict);
      return await send["locator.selectOption"](site, this._call(api, wait), {
        ...addressed,
        options: converted.options.length ? converted.options : undefined,
        elements: converted.elements.length ? converted.elements : undefined,
        ...picked
      }, wait.signal);
    }
    async _selectText(api, selector, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const picked = pick(options, ["force"]);
      const addressed = await this._targetArgs(api, selector, strict);
      await send["locator.selectText"](site, this._call(api, wait), { ...addressed, ...picked }, wait.signal);
    }
    async _drop(selector, payload, options) {
      const site = captureSite();
      const api = "locator.drop";
      const files = payload.files === undefined ? undefined : dropFiles(api, payload.files);
      await withClientErrors(api, async () => {
        const wait = this._wait(api, options);
        const data = Object.entries(payload.data ?? {}).map(([mimeType, value]) => ({
          mimeType,
          value
        }));
        const position = options.position;
        const addressed = await this._targetArgs(api, selector, true);
        return await send["locator.drop"](site, this._call(api, wait), { ...addressed, files, data, position }, wait.signal);
      });
    }
    async _setInputFiles(api, selector, files, options = {}) {
      const site = captureSite();
      const input = inputFiles(api, files);
      await withClientErrors(api, async () => {
        const strict = options.strict;
        const wait = this._wait(api, options);
        const addressed = await this._targetArgs(api, selector, strict);
        return await send["locator.setInputFiles"](site, this._call(api, wait), { ...addressed, files: input }, wait.signal);
      });
    }
    async _dispatchEvent(api, selector, type, eventInit, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const init = eventInit ?? {};
      const addressed = await this._targetArgs(api, selector, strict);
      await send["locator.dispatchEvent"](site, this._call(api, wait), { ...addressed, type, eventInit: init }, wait.signal);
    }
    async _scrollIntoViewIfNeeded(api, selector, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const addressed = await this._targetArgs(api, selector, strict);
      await send["locator.scrollIntoViewIfNeeded"](site, this._call(api, wait), { ...addressed }, wait.signal);
    }
    async _read(op, api, selector, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const addressed = await this._targetArgs(api, selector, strict);
      return await send[op](site, this._call(api, wait), { ...addressed }, wait.signal);
    }
    async _getAttribute(api, selector, name, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const wait = this._wait(api, options);
      const addressed = await this._targetArgs(api, selector, strict);
      return await send["locator.getAttribute"](site, this._call(api, wait), { ...addressed, name }, wait.signal);
    }
    async _isVisible(op, api, selector, options = {}) {
      const site = captureSite();
      const strict = options.strict;
      const addressed = await this._targetArgs(api, selector, strict);
      return await send[op](site, this._call(api, 0), { ...addressed });
    }
    async _everyMatch(op, api, selector) {
      const site = captureSite();
      const target = await this._locatorBrand(api, selector);
      return await send[op](site, this._call(api, 0), { target });
    }
    async _normalize(api, selector) {
      const site = captureSite();
      const target = await this._locatorBrand(api, selector);
      const resolved = await send["locator.normalize"](site, this._call(api, 0), {
        target,
        selector
      });
      return resolved.resolvedSelector;
    }
    async _boundingBox(api, selector, options = {}) {
      const site = captureSite();
      const wait = this._wait(api, options);
      const addressed = await this._targetArgs(api, selector, true);
      return await send["locator.boundingBox"](site, this._call(api, wait), { ...addressed }, wait.signal);
    }
    async _waitForSelector(api, selector, options = {}, omitReturnValue) {
      const site = captureSite();
      const raw = options;
      const waitFor = typeof raw === "object" && raw !== null && "waitFor" in raw ? raw.waitFor : undefined;
      if (waitFor && waitFor !== "visible")
        throw clientError(api, "options.waitFor is not supported, did you mean options.state?");
      if (typeof raw === "object" && raw !== null && "visibility" in raw)
        throw clientError(api, "options.visibility is not supported, did you mean options.state?");
      const state = options.state ?? "visible";
      const strict = options.strict;
      const wait = this._wait(api, options);
      const addressed = await this._targetArgs(api, selector, strict);
      const handle = await send["locator.waitFor"](site, this._call(api, wait), { ...addressed, state, omitReturnValue }, wait.signal);
      return this._page._handle(handle);
    }
    async _elementHandle(api, selector, strict, immediate, options = {}) {
      const site = captureSite();
      const wait = immediate ? { timeout: 0 } : this._wait(api, options);
      const addressed = await this._targetArgs(api, selector, strict);
      const handle = immediate ? await send["locator.elementHandle"](site, this._call(api, wait), { ...addressed }, wait.signal) : await send["locator.waitFor"](site, this._call(api, wait), { ...addressed, state: "attached", omitReturnValue: false }, wait.signal);
      return this._page._handle(handle);
    }
    async _elementHandles(api, selector) {
      const site = captureSite();
      const target = await this._locatorBrand(api, selector);
      const handles = await send["locator.elementHandles"](site, this._call(api, 0), {
        target
      });
      return handles.flatMap((handle) => {
        const element = this._page._handle(handle);
        return element ? [element] : [];
      });
    }
    async _evaluateOn(api, site, selector, strict, script, noWait, options = {}) {
      const wait = noWait ? { timeout: 0 } : this._wait(api, options);
      const addressed = await this._targetArgs(api, selector, strict);
      const call = this._call(api, wait);
      const value = noWait ? await send["page.evalOnSelector"](site, call, {
        ...addressed,
        selector,
        ...script
      }) : await send["locator.evaluate"](site, call, { ...addressed, ...script }, wait.signal);
      return fromPageValue(api, value);
    }
    async _evaluateAll(api, selector, script) {
      const site = captureSite();
      const target = await this._locatorBrand(api, selector);
      const value = await send["locator.evaluateAll"](site, this._call(api, 0), {
        target,
        ...script
      });
      return fromPageValue(api, value);
    }
    async _snapshotAt(api, selector) {
      if (selector !== null)
        return { locator: await this._targetArgs(api, selector, true) };
      if (this._id !== null)
        throw unsupportedError(api, "snapshot a child frame through its iframe: page.locator('iframe').contentFrame().locator('body').ariaSnapshot()");
      return { page: await this._page._brand(api) };
    }
    async _snapshot(api, selector, options, mode, ask = {}) {
      const site = captureSite();
      const { depth, boxes } = options;
      const wait = this._wait(api, options);
      const at = await this._snapshotAt(api, selector);
      if ("locator" in at)
        return await send["locator.ariaSnapshot"](site, this._call(api, wait), { ...at.locator, mode, depth, boxes, ...locatorAsk(ask) }, wait.signal);
      return await send["page.ariaSnapshot"](site, this._call(api, wait), { page: at.page, mode, depth, boxes, ...ask }, wait.signal);
    }
    _tree(api, answer) {
      if ("json" in answer)
        return answer;
      throw internalError(api, "the snapshot op answered a text for a tree");
    }
    async _ariaSnapshot(api, selector, options = {}) {
      const site = captureSite();
      const { mode, format } = textCall(api, selector, options);
      if (SNAPSHOT_TEXT === "rust") {
        const answer = await this._snapshot(api, selector, options, mode, {
          format
        });
        if ("snapshot" in answer)
          return answer.snapshot;
        throw internalError(api, "the snapshot op answered a tree for a text");
      }
      const marked = (clickable) => compareEngines ? { format, compare: true } : clickable ? { clickable } : {};
      const compared = (answer, prelude) => {
        if ("rust" in answer)
          compareSnapshots(api, answer.rust, prelude);
        return prelude.text;
      };
      if (format === "playwright") {
        const answer = await this._snapshot(api, selector, options, mode, marked(false));
        return compared(answer, {
          text: renderSnapshot(this._tree(api, answer)),
          pending: null
        });
      }
      if ("full" in format) {
        const answer = await this._snapshot(api, selector, options, mode, marked(true));
        return compared(answer, {
          text: renderFullSnapshot(this._tree(api, answer), format.full.maxTokens ?? DEFAULT_MAX_TOKENS),
          pending: null
        });
      }
      const { delta = false, ...passed } = format.neo;
      const wait = this._wait(api, options);
      const deadline = new EventDeadline(api, null, Date.now(), wait.timeout);
      const answer = await this._snapshot(api, selector, options, mode, marked(true));
      const result = this._tree(api, answer);
      if (selector !== null)
        return compared(answer, {
          text: renderSnapshotV1(result, withDefaults(passed)).text,
          pending: null
        });
      const { document, snapshotCall } = result;
      const page = await this._page._brand(api);
      let returned;
      let baseline;
      if (delta) {
        const stored = await baselineOp(LATE_SNAPSHOT, deadline, (timeoutMs) => send["page.snapshotBaseline"](site, this._call(api, timeoutMs), { page, document, snapshotCall }, wait.signal));
        if (stored === null)
          return compared(answer, {
            text: renderUncompared(result, passed),
            pending: null
          });
        ({ returned, baseline } = renderDelta(stored.value, result, passed));
      } else {
        baseline = renderSnapshotV1(result, withDefaults(passed));
        returned = baseline.text;
      }
      await baselineOp(LATE_SNAPSHOT, deadline, (timeoutMs) => send["page.snapshotPending"](site, this._call(api, timeoutMs), {
        page,
        document,
        snapshotCall,
        text: baseline.text,
        form: baseline.form,
        delta,
        returned: delta ? returned : undefined
      }, wait.signal));
      return compared(answer, {
        text: returned,
        pending: { text: baseline.text, form: baseline.form }
      });
    }
    async _ariaSnapshotJSON(api, selector, options = {}) {
      const site = captureSite();
      const { depth, boxes } = options;
      const mode = options.mode ?? "default";
      const wait = this._wait(api, options);
      const at = await this._snapshotAt(api, selector);
      const answer = "locator" in at ? await send["locator.ariaSnapshotJSON"](site, this._call(api, wait), { ...at.locator, mode, depth, boxes }, wait.signal) : await send["page.ariaSnapshotJSON"](site, this._call(api, wait), { page: at.page, mode, depth, boxes }, wait.signal);
      return answer.snapshot;
    }
    async _screenshot(api, selector, options = {}) {
      const site = captureSite();
      const wire = await screenshotOptions(api, options);
      if (!wire.type && options.path)
        wire.type = screenshotType({ api, path: options.path });
      const { timeout, signal } = this._wait(api, options);
      const page = await this._page._brand(api);
      const target = selector === null ? undefined : await this._locatorBrand(api, selector);
      const image = await send["page.screenshot"](site, this._call(api, timeout), {
        page,
        target,
        strict: selector === null ? undefined : "strict",
        type: wire.type,
        quality: wire.quality,
        omitBackground: wire.omitBackground,
        fullPage: wire.fullPage,
        clip: wire.clip,
        animations: wire.animations,
        caret: wire.caret,
        style: wire.style,
        scale: wire.scale,
        maskColor: wire.maskColor,
        mask: wire.mask
      }, signal);
      await saveScreenshot({
        api,
        site,
        bytes: image,
        path: options.path,
        signal
      });
      return image;
    }
    async _goto(api, url, options = {}) {
      const site = captureSite();
      if (typeof url !== "string")
        throw clientError(api, `url: expected string, got ${typeof url}`);
      const waitUntil = loadState(api, "waitUntil", options.waitUntil ?? "load");
      const signal = signalOf(api, options);
      return await this._page._navigating(async (ready, publication) => {
        const args = await this._frameArgs(api);
        let completion;
        const { value: result, observed } = await invokeObserved("page.goto", site, this._call(api, this._navigationTimeout(options)), {
          ...args,
          url,
          waitUntil,
          publication,
          ...pick(options, ["referer"])
        }, (result, observed) => {
          completion = this._page._navigated(api, this, result, observed, ready);
        }, signal);
        return await (completion ?? this._page._navigated(api, this, result, observed, ready));
      });
    }
    async _waitForLoadState(api, site, state, options = {}, deadline) {
      const verified = loadState(api, "state", state ?? "load");
      const signal = signalOf(api, options);
      await untilAborted(signal, () => abortedError(api, signal), async () => {
        let replied;
        const wait = invokeObserved("page.waitForLoadState", site, this._call(api, this._navigationTimeout(options)), { ...await this._frameArgs(api), state: verified }, undefined, signal, (value, at) => {
          replied = this._page._navigationReplied(this, value, at);
        });
        const { value: result, observed } = await (deadline ? deadline.race(wait) : wait);
        const navigated = this._page._navigated(api, this, result, observed, undefined, replied);
        await (deadline ? deadline.within(navigated) : navigated);
      });
    }
    async _content(api, options = {}) {
      const site = captureSite();
      const { page, frame } = await this._frameArgs(api);
      return await send["page.content"](site, this._call(api, 0), {
        page,
        frame,
        includeShadow: options.includeShadow
      });
    }
    async _addTag(api, op, options) {
      const site = captureSite();
      const keys = op === "page.addScriptTag" ? ["url", "path", "content", "type"] : ["url", "path", "content"];
      const input = pick(options, keys);
      for (const key of keys) {
        const value = input[key];
        if (value !== undefined && typeof value !== "string")
          throw clientError(api, `${key}: expected string, got ${value === null ? "object" : typeof value}`);
      }
      let handle;
      try {
        const { page, frame } = await this._frameArgs(api);
        const { value: result } = await invokeObserved(op, site, this._call(api, 0), {
          page,
          frame,
          url: input.url,
          path: input.path,
          content: input.content,
          type: op === "page.addScriptTag" ? input.type : undefined
        }, undefined, undefined, (value, at) => this._page._evaluated(value.frames, at));
        handle = this._page._handle(result.element);
      } catch (error) {
        if (error instanceof Error && error.message.startsWith(`${api}: `) && /^(?:E[A-Z0-9]+|UNKNOWN): .*?, (?:open|read) '/.test(error.message.slice(api.length + 2)))
          error.message = error.message.slice(api.length + 2);
        throw error;
      }
      if (!handle)
        throw plainError(api, "The inserted tag did not return an element");
      return handle;
    }
    async _setContent(api, html, options = {}) {
      const site = captureSite();
      const waitUntil = loadState(api, "waitUntil", options.waitUntil ?? "load");
      const signal = signalOf(api, options);
      let replied;
      const { value: result, observed } = await invokeObserved("page.setContent", site, this._call(api, this._navigationTimeout(options)), { ...await this._frameArgs(api), html, waitUntil }, undefined, signal, (value, at) => {
        replied = this._page._navigationReplied(this, value, at);
      });
      await this._page._navigated(api, this, result, observed, undefined, replied);
    }
    async _evaluate(api, pageFunction, arg, options) {
      const site = captureSite();
      const script = await this._page._evaluationScript(api, site, "frame", pageFunction, arg, options);
      const { page, frame } = await this._frameArgs(api);
      const { value: result } = await invokeObserved("page.evaluate", site, this._call(api, 0), { page, frame, ...script }, undefined, undefined, (value, at) => this._page._evaluated(value.frames, at));
      await this._page._publishCompleted();
      return fromPageValue(api, result.value);
    }
    async _waitForFunction(api, pageFunction, arg, options = {}) {
      const site = captureSite();
      if (typeof options.polling === "string" && options.polling !== "raf")
        throw plainError(api, `Unknown polling option: ${options.polling}`);
      const script = pageCall(api, "frame", pageFunction, arg);
      const wait = this._wait(api, options);
      const { page, frame } = await this._frameArgs(api);
      const { value, preview } = await send["page.waitForFunction"](site, this._call(api, wait), {
        page,
        frame,
        ...script,
        pollingInterval: typeof options.polling === "number" ? options.polling : undefined
      }, wait.signal);
      return new WaitHandle(value, preview);
    }
    _update(info) {
      this._name = info.name;
      this._url = info.url;
    }
  }
  function frameMatches(frame, selector) {
    const name = typeof selector === "string" ? selector : selector.name;
    if (name)
      return frame.name() === name;
    const url = typeof selector === "string" ? undefined : selector.url;
    if (url === undefined)
      return false;
    if (typeof url === "string")
      return globMatches(url, frame.url());
    if (url instanceof RegExp) {
      url.lastIndex = 0;
      return url.test(frame.url());
    }
    return Boolean(url(frame.url()));
  }
  async function screenshotOptions(api, options) {
    const wire = pick(options, OPTION_KEYS["page.screenshot"].filter((key) => key !== "mask"));
    if (options.mask !== undefined) {
      wire.mask = await Promise.all(options.mask.map((locator) => {
        if (!(locator instanceof Locator))
          throw clientError(api, "mask: expected a Locator");
        return locator._frame._locatorBrand(api, locator._selector);
      }));
    }
    return wire;
  }
  var HELD_VALUE = "Neo's waitForFunction handle holds the value, not the page's object; read it with jsonValue()";

  class WaitHandle {
    #value;
    #preview;
    #held;
    constructor(value, preview, held = HELD_VALUE) {
      this.#value = value;
      this.#preview = preview;
      this.#held = held;
      markHandle(this);
    }
    async jsonValue() {
      return this._value("jsHandle.jsonValue");
    }
    _value(api) {
      const value = this.#value;
      if (value && typeof value === "object" && "unheld" in value)
        throw unsupportedError(api, value.unheld);
      return fromPageValue(api, value);
    }
    asElement() {
      return null;
    }
    async dispose() {}
    toString() {
      return this.#preview;
    }
    evaluate() {
      return Promise.reject(unsupportedError("jsHandle.evaluate", this.#held));
    }
    evaluateHandle() {
      return Promise.reject(unsupportedError("jsHandle.evaluateHandle", this.#held));
    }
    getProperty() {
      return Promise.reject(unsupportedError("jsHandle.getProperty", this.#held));
    }
    getProperties() {
      return Promise.reject(unsupportedError("jsHandle.getProperties", this.#held));
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/element-handle.ts
  function elementBrand(value) {
    if (value instanceof ElementHandle)
      return value._brand;
    if (typeof value !== "object" || value === null)
      return null;
    if (Reflect.get(value, "$neo") !== "element")
      return null;
    return value;
  }
  function handleGuid() {
    let digits = "";
    for (let i = 0;i < 32; i++)
      digits += Math.floor(Math.random() * 16).toString(16);
    return `handle@${digits}`;
  }

  class ElementHandle extends EventEmitter {
    _page;
    _brand;
    _guid = handleGuid();
    _disposed = false;
    constructor(page, brand) {
      super();
      this._page = page;
      this._brand = brand;
      markHandle(this);
    }
    asElement() {
      return this;
    }
    async dispose() {
      this._disposed = true;
    }
    #live(api) {
      if (this._disposed)
        throw clientError(api, "Target page, context or browser has been closed");
    }
    toString() {
      return `JSHandle@${this._brand.display}`;
    }
    toJSON() {
      return this._brand;
    }
    async#op(op, site, api, timeout, args) {
      this.#live(api);
      const input = {
        target: this._brand,
        strict: "strict",
        ...args
      };
      return await invoke(op, site, { api, ...headerTimeout(api, timeout) }, input);
    }
    async#read(op, site, api) {
      this.#live(api);
      const target = this._brand;
      return await send[op](site, { api, ...headerTimeout(api, 0) }, { target, strict: "strict" });
    }
    #timeout(options) {
      return this._page._timeoutSettings.resolved(options);
    }
    #rooted(api, selector) {
      this.#live(api);
      if (typeof selector !== "string")
        throw clientError(api, `selector: expected string, got ${typeof selector}`);
      return {
        ...locatorBrand(api, this._brand.page, null, selector),
        root: this._brand
      };
    }
    async $(selector) {
      const site = captureSite();
      const api = "elementHandle.$";
      const handle = await send["locator.elementHandle"](site, { api, ...headerTimeout(api, 0) }, {
        target: this.#rooted(api, selector),
        strict: "firstMatch"
      });
      return this._page._handle(handle);
    }
    async $$(selector) {
      const site = captureSite();
      const api = "elementHandle.$$";
      const handles = await send["locator.elementHandles"](site, { api, ...headerTimeout(api, 0) }, { target: this.#rooted(api, selector) });
      return handles.flatMap((handle) => {
        const element = this._page._handle(handle);
        return element ? [element] : [];
      });
    }
    async click(options = {}) {
      const site = captureSite();
      const api = "elementHandle.click";
      const timeout = this.#timeout(options);
      const picked = pick(options, OPTION_KEYS["locator.click"]);
      this.#live(api);
      await send["locator.click"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", ...picked });
    }
    async dblclick(options = {}) {
      const site = captureSite();
      const api = "elementHandle.dblclick";
      const timeout = this.#timeout(options);
      const picked = pick(options, OPTION_KEYS["locator.dblclick"]);
      this.#live(api);
      await send["locator.dblclick"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", ...picked });
    }
    async hover(options = {}) {
      const site = captureSite();
      const api = "elementHandle.hover";
      const timeout = this.#timeout(options);
      const picked = pick(options, OPTION_KEYS["locator.hover"]);
      this.#live(api);
      await send["locator.hover"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", ...picked });
    }
    async check(options = {}) {
      const site = captureSite();
      const api = "elementHandle.check";
      const timeout = this.#timeout(options);
      const picked = pick(options, OPTION_KEYS["locator.check"]);
      this.#live(api);
      await send["locator.check"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", ...picked });
    }
    async uncheck(options = {}) {
      const site = captureSite();
      const api = "elementHandle.uncheck";
      const timeout = this.#timeout(options);
      const picked = pick(options, OPTION_KEYS["locator.uncheck"]);
      this.#live(api);
      await send["locator.uncheck"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", ...picked });
    }
    async setChecked(checked, options = {}) {
      const site = captureSite();
      const op = checked ? "locator.check" : "locator.uncheck";
      const api = "elementHandle.setChecked";
      const timeout = this.#timeout(options);
      const picked = pick(options, OPTION_KEYS[op]);
      this.#live(api);
      await send[op](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", ...picked });
    }
    async fill(value, options = {}) {
      const site = captureSite();
      const api = "elementHandle.fill";
      const timeout = this.#timeout(options);
      const picked = pick(options, OPTION_KEYS["locator.fill"]);
      this.#live(api);
      await send["locator.fill"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", value, ...picked });
    }
    async press(key, options = {}) {
      const site = captureSite();
      const api = "elementHandle.press";
      const timeout = this.#timeout(options);
      const picked = pick(options, OPTION_KEYS["locator.press"]);
      this.#live(api);
      await send["locator.press"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", key, ...picked });
    }
    async type(text, options = {}) {
      const site = captureSite();
      const api = "elementHandle.type";
      const timeout = this.#timeout(options);
      const picked = pick(options, OPTION_KEYS["locator.pressSequentially"]);
      this.#live(api);
      await send["locator.pressSequentially"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", text, ...picked });
    }
    async selectOption(values, options = {}) {
      const site = captureSite();
      const api = "elementHandle.selectOption";
      const timeout = this.#timeout(options);
      const converted = selectOptionValues(api, values);
      const picked = pick(options, ["force"]);
      this.#live(api);
      return await send["locator.selectOption"](site, { api, ...headerTimeout(api, timeout) }, {
        target: this._brand,
        strict: "strict",
        options: converted.options.length ? converted.options : undefined,
        elements: converted.elements.length ? converted.elements : undefined,
        ...picked
      });
    }
    async selectText(options = {}) {
      const site = captureSite();
      const api = "elementHandle.selectText";
      const timeout = this.#timeout(options);
      const picked = pick(options, ["force"]);
      this.#live(api);
      await send["locator.selectText"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", ...picked });
    }
    async setInputFiles(files, options = {}) {
      const site = captureSite();
      const api = "elementHandle.setInputFiles";
      const input = inputFiles(api, files);
      await withClientErrors(api, async () => {
        const timeout = this.#timeout(options);
        this.#live(api);
        return await send["locator.setInputFiles"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", files: input });
      });
    }
    async focus() {
      const site = captureSite();
      const api = "elementHandle.focus";
      const timeout = 0;
      this.#live(api);
      await send["locator.focus"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict" });
    }
    async dispatchEvent(type, eventInit = {}) {
      const site = captureSite();
      const api = "elementHandle.dispatchEvent";
      const timeout = 0;
      this.#live(api);
      await send["locator.dispatchEvent"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict", type, eventInit });
    }
    async scrollIntoViewIfNeeded(options = {}) {
      const site = captureSite();
      const api = "elementHandle.scrollIntoViewIfNeeded";
      const timeout = this.#timeout(options);
      this.#live(api);
      await send["locator.scrollIntoViewIfNeeded"](site, { api, ...headerTimeout(api, timeout) }, { target: this._brand, strict: "strict" });
    }
    async waitForElementState(state, options = {}) {
      const site = captureSite();
      const api = "elementHandle.waitForElementState";
      const timeout = this.#timeout(options);
      this.#live(api);
      const target = this._brand;
      await send["locator.waitFor"](site, { api, ...headerTimeout(api, timeout) }, { target, strict: "strict", state, omitReturnValue: true });
    }
    textContent() {
      const site = captureSite();
      return this.#read("locator.textContent", site, "elementHandle.textContent");
    }
    innerText() {
      const site = captureSite();
      return this.#read("locator.innerText", site, "elementHandle.innerText");
    }
    innerHTML() {
      const site = captureSite();
      return this.#read("locator.innerHTML", site, "elementHandle.innerHTML");
    }
    inputValue() {
      const site = captureSite();
      return this.#read("locator.inputValue", site, "elementHandle.inputValue");
    }
    async getAttribute(name) {
      const site = captureSite();
      const api = "elementHandle.getAttribute";
      this.#live(api);
      const target = this._brand;
      return await send["locator.getAttribute"](site, { api, ...headerTimeout(api, 0) }, { target, strict: "strict", name });
    }
    isChecked() {
      const site = captureSite();
      return this.#read("locator.isChecked", site, "elementHandle.isChecked");
    }
    isDisabled() {
      const site = captureSite();
      return this.#read("locator.isDisabled", site, "elementHandle.isDisabled");
    }
    isEditable() {
      const site = captureSite();
      return this.#read("locator.isEditable", site, "elementHandle.isEditable");
    }
    isEnabled() {
      const site = captureSite();
      return this.#read("locator.isEnabled", site, "elementHandle.isEnabled");
    }
    isHidden() {
      const site = captureSite();
      return this.#read("locator.isHidden", site, "elementHandle.isHidden");
    }
    isVisible() {
      const site = captureSite();
      return this.#read("locator.isVisible", site, "elementHandle.isVisible");
    }
    boundingBox() {
      const site = captureSite();
      return this.#read("locator.boundingBox", site, "elementHandle.boundingBox");
    }
    async evaluate(pageFunction, arg, options) {
      const site = captureSite();
      const api = "elementHandle.evaluate";
      this.#live(api);
      const script = await this._page._evaluationScript(api, site, "handle", pageFunction, arg, options);
      this.#live(api);
      return fromPageValue(api, await send["locator.evaluate"](site, { api, ...headerTimeout(api, 0) }, { target: this._brand, strict: "strict", ...script }));
    }
    async $eval(selector, pageFunction, arg) {
      const site = captureSite();
      const api = "elementHandle.$eval";
      const script = pageCall(api, "query", pageFunction, arg);
      const value = await send["page.evalOnSelector"](site, { api, ...headerTimeout(api, 0) }, {
        target: this.#rooted(api, selector),
        strict: "firstMatch",
        selector,
        ...script
      });
      return fromPageValue(api, value);
    }
    async $$eval(selector, pageFunction, arg) {
      const site = captureSite();
      const api = "elementHandle.$$eval";
      const script = pageCall(api, "query", pageFunction, arg);
      const value = await send["locator.evaluateAll"](site, { api, ...headerTimeout(api, 0) }, { target: this.#rooted(api, selector), ...script });
      return fromPageValue(api, value);
    }
    async screenshot(options = {}) {
      const site = captureSite();
      const api = "elementHandle.screenshot";
      const wire = await screenshotOptions(api, options);
      if (!wire.type && options.path)
        wire.type = screenshotType({ api, path: options.path });
      const signal = signalOf(api, options);
      const image = await send["page.screenshot"](site, { api, ...headerTimeout(api, this.#timeout(options)) }, {
        page: await this._page._brand(api),
        target: this._brand,
        strict: "strict",
        type: wire.type,
        quality: wire.quality,
        omitBackground: wire.omitBackground,
        fullPage: wire.fullPage,
        clip: wire.clip,
        animations: wire.animations,
        caret: wire.caret,
        style: wire.style,
        scale: wire.scale,
        maskColor: wire.maskColor,
        mask: wire.mask
      }, signal);
      await saveScreenshot({
        api,
        site,
        bytes: image,
        path: options.path,
        signal
      });
      return image;
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/init-script.ts
  var TOO_MANY_ARGUMENTS = "Too many arguments. If you need to pass more than 1 argument to the function wrap them in an object.";
  async function addInitScript(api, owner, script, arg, options) {
    if (options !== undefined && (typeof options !== "object" || options === null || Array.isArray(options)))
      throw plainError(api, TOO_MANY_ARGUMENTS);
    if (options && Reflect.get(options, "exposeFunctions")) {
      if (typeof script !== "function")
        throw plainError(api, "Passing functions requires the init script to be a function");
      return await withExposedFunctions(owner, script, arg);
    }
    return registration(await owner.register(initSource(api, script, arg)));
  }
  async function withExposedFunctions(owner, script, arg) {
    const exposing = [];
    const undo = async (error) => {
      const settled = await Promise.allSettled(exposing);
      await Promise.all(settled.map((outcome) => outcome.status === "fulfilled" ? outcome.value.dispose().catch(() => {}) : undefined));
      throw error;
    };
    let serialized;
    try {
      serialized = serializeAsCallArgument(arg, (value) => {
        if (typeof value === "function") {
          const name = callbackName();
          exposing.push(owner.expose(name, (_source, ...args) => Reflect.apply(value, undefined, args)));
          return { fn: name };
        }
        return { fallThrough: value };
      });
    } catch (error) {
      return await undo(error);
    }
    let bindings;
    let init;
    try {
      bindings = await Promise.all(exposing);
      const source = `(${String(script)})(globalThis['${kBindingsControllerProperty}'].parseInitScriptArg(${JSON.stringify(serialized)}))`;
      init = registration(await owner.register({ source }));
    } catch (error) {
      return await undo(error);
    }
    let disposed = false;
    return new Disposable(async (site) => {
      if (disposed)
        return;
      disposed = true;
      await Promise.all(bindings.map((binding) => binding._dispose(site).catch(() => {})));
      await init._dispose(site);
    });
  }
  function callbackName() {
    let text = kFunctionBindingPrefix;
    for (let index = 0;index < 16; index++)
      text += Math.floor(Math.random() * 256).toString(16).padStart(2, "0");
    return text;
  }
  function initSource(api, script, arg) {
    if (typeof script === "function") {
      const argText = Object.is(arg, undefined) ? "undefined" : JSON.stringify(arg);
      return { source: `(${String(script)})(${argText})` };
    }
    if (arg !== undefined)
      throw plainError(api, "Cannot evaluate a string with arguments");
    if (typeof script === "string")
      return { source: script };
    if (typeof script === "object" && script !== null) {
      const content = Reflect.get(script, "content");
      if (content !== undefined)
        return { source: String(content) };
      const path = Reflect.get(script, "path");
      if (path !== undefined)
        return { path: String(path) };
    }
    throw plainError(api, "Either path or content property must be present");
  }

  class Disposable {
    #dispose;
    constructor(dispose) {
      this.#dispose = dispose;
    }
    async dispose() {
      const site = captureSite();
      await this.#dispose(site);
    }
    async _dispose(site) {
      await this.#dispose(site);
    }
  }
  function registration(id, forget) {
    return new Disposable(async (site) => {
      try {
        await send["disposable.dispose"](site, { api: "disposable.dispose", timeoutMs: 0 }, { id });
      } finally {
        forget?.();
      }
    });
  }
  var asyncDispose = Reflect.get(Symbol, "asyncDispose");
  if (typeof asyncDispose === "symbol")
    Object.defineProperty(Disposable.prototype, asyncDispose, {
      configurable: true,
      writable: true,
      value() {
        return this.dispose();
      }
    });

  // crates/neo-sdk/neo-playwright-js/src/prelude/evaluation.ts
  function exposesFunctions(options) {
    return typeof options === "object" && options !== null && !!Reflect.get(options, "exposeFunctions");
  }
  var TOO_MANY_ARGUMENTS2 = "Too many arguments. If you need to pass more than 1 argument to the function wrap them in an object.";
  var REFUSALS = {
    unsupported: unsupportedError,
    client: clientError,
    plain: plainError
  };

  class FailedCheck extends Error {
    kind;
    constructor(kind, message) {
      super(message);
      this.kind = kind;
    }
  }
  function assertMaxArguments(api, count, max) {
    if (count > max)
      throw plainError(api, TOO_MANY_ARGUMENTS2);
  }
  function assertEvaluateOptions(options) {
    if (options !== undefined && (typeof options !== "object" || options === null || Array.isArray(options)))
      throw new FailedCheck("plain", TOO_MANY_ARGUMENTS2);
  }
  var fallThrough = (value) => ({ fallThrough: value });
  var FORMS = {
    frame: { options: true, afterWait: false },
    locator: { options: true, afterWait: true },
    handle: { options: true, afterWait: false },
    query: { options: false, afterWait: false }
  };
  function pageCall(api, form, pageFunction, arg, options, callbacks) {
    const { options: checksOptions, afterWait } = FORMS[form];
    try {
      if (checksOptions)
        assertEvaluateOptions(options);
      return script(api, pageFunction, arg, callbacks);
    } catch (error) {
      if (afterWait) {
        const message = error instanceof Error ? error.message : String(error);
        return {
          expression: "",
          isFunction: typeof pageFunction === "function",
          refused: message.startsWith(`${api}: `) ? message.slice(api.length + 2) : message
        };
      }
      if (error instanceof FailedCheck)
        throw REFUSALS[error.kind](api, error.message);
      throw error;
    }
  }
  function script(api, pageFunction, arg, callbacks) {
    const isFunction = typeof pageFunction === "function";
    const { serialized, clientHandles } = serializeArgument(api, arg, callbacks);
    let source = "";
    let expression;
    try {
      source = String(pageFunction);
      expression = normalizeEvaluationExpression(source, isFunction);
    } catch (error) {
      return {
        expression: source,
        isFunction,
        refused: error instanceof Error ? error.message : String(error)
      };
    }
    const onServer = parseSerializedValue(serialized, clientHandles);
    const handles = [];
    const text = JSON.stringify(serializeAsCallArgument(onServer, (value) => {
      if (!(value instanceof ElementHandle))
        return fallThrough(value);
      handles.push(value._brand);
      return { h: handles.length - 1 };
    }));
    return { expression, isFunction, arg: { value: text, handles } };
  }
  function serializeArgument(api, arg, callbacks) {
    let serialized;
    const clientHandles = [];
    const copies = new Map;
    try {
      serialized = serializeValue(arg, (value) => {
        if (typeof value === "function" && callbacks) {
          const name = callbackName();
          callbacks.push([name, value]);
          return { fn: name };
        }
        if (value instanceof ElementHandle) {
          clientHandles.push(value);
          return { h: clientHandles.length - 1 };
        }
        if (value instanceof WaitHandle) {
          if (!copies.has(value))
            copies.set(value, value._value(api));
          return fallThrough(copies.get(value));
        }
        if (!isHandle(value))
          return fallThrough(value);
        throw new FailedCheck("unsupported", "Neo passes element handles as evaluate arguments, not pages, frames, locators or JSHandles; pass the value itself, or an element handle");
      });
    } catch (error) {
      if (error instanceof FailedCheck)
        throw error;
      throw new FailedCheck("plain", error instanceof Error ? error.message : String(error));
    }
    validateValue(serialized, "arg.value");
    clientHandles.forEach((handle, index) => {
      if (handle._disposed)
        throw new FailedCheck("client", `arg.handles[${index}]: no object with guid ${handle._guid}`);
    });
    return { serialized, clientHandles };
  }
  function validateValue(value, path) {
    const expectString = (field, at) => {
      if (typeof field !== "string" && !(field instanceof String))
        throw new FailedCheck("client", `${at}: expected string, got ${typeof field}`);
    };
    if (value.d !== undefined)
      expectString(value.d, `${path}.d`);
    if (value.e !== undefined)
      for (const key of ["m", "n", "s"])
        expectString(value.e[key], `${path}.e.${key}`);
    value.a?.forEach((item, index) => {
      validateValue(item, `${path}.a[${index}]`);
    });
    value.o?.forEach((entry, index) => {
      validateValue(entry.v, `${path}.o[${index}].v`);
    });
  }
  function inPageArgument(value) {
    const serialized = serializeValue(value, (item) => {
      if (isHandle(item) || item instanceof WaitHandle)
        throw new Error("Neo answers a binding with values, not handles; return the value itself");
      return fallThrough(item);
    });
    return JSON.stringify(serializeAsCallArgument(parseSerializedValue(serialized, []), fallThrough));
  }
  function fromInPageArgument(value) {
    return parseEvaluationResultValue(value);
  }
  function fromPageValue(api, value) {
    try {
      return parseEvaluationResultValue(value);
    } catch (error) {
      throw answerError(api, error);
    }
  }
  function normalizeEvaluationExpression(expression, isFunction) {
    expression = expression.trim();
    if (isFunction) {
      try {
        new Function(`(${expression})`);
      } catch {
        if (expression.startsWith("async "))
          expression = `async function ${expression.substring("async ".length)}`;
        else
          expression = `function ${expression}`;
        try {
          new Function(`(${expression})`);
        } catch {
          throw new Error("Passed function is not well-serializable!");
        }
      }
    }
    if (/^(async)?\s*function(\s|\()/.test(expression))
      expression = `(${expression})`;
    return expression;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/bindings.ts
  async function exposeOnPage(page, site, api, name, callback, noGlobal = false) {
    if (page._exposed.has(name))
      throw clientError(api, `Function "${name}" has been already registered`);
    if (page._context._exposed.has(name))
      throw clientError(api, `Function "${name}" has been already registered in the browser context`);
    page._exposed.set(name, (source, ...args) => callback(source, ...args));
    const events = page._context._events;
    events.bindingAdded();
    const forget = once(() => {
      page._exposed.delete(name);
      events.bindingRemoved();
    });
    try {
      const id = await send["page.exposeBinding"](site, { api, timeoutMs: 0 }, {
        page: await page._brand(api),
        name,
        noGlobal: noGlobal ? true : undefined
      });
      return registration(id, forget);
    } catch (error) {
      forget();
      throw error;
    }
  }
  async function exposeOnContext(context, site, api, name, callback, noGlobal = false) {
    if (context._exposed.has(name))
      throw clientError(api, `Function "${name}" has been already registered`);
    if (context._knownPages().some((page) => page._exposed.has(name)))
      throw clientError(api, `Function "${name}" has been already registered in one of the pages`);
    context._exposed.set(name, (source, ...args) => callback(source, ...args));
    context._events.bindingAdded();
    const forget = once(() => {
      context._exposed.delete(name);
      context._events.bindingRemoved();
    });
    try {
      const id = await send["context.exposeBinding"](site, { api, timeoutMs: 0 }, { name, noGlobal: noGlobal ? true : undefined });
      return registration(id, forget);
    } catch (error) {
      forget();
      throw error;
    }
  }
  function once(forget) {
    let done = false;
    return () => {
      if (done)
        return;
      done = true;
      forget();
    };
  }
  async function answerBindingCall(page, record) {
    const site = INTERNAL_SITE;
    let payload;
    try {
      payload = JSON.parse(record.payload);
    } catch {
      return;
    }
    const { name, seq } = payload;
    if (typeof name !== "string")
      return;
    const callback = page._exposed.get(name) ?? page._context._exposed.get(name);
    if (!callback)
      return;
    let answer;
    try {
      if (!Array.isArray(payload.serializedArgs))
        throw new Error("serializedArgs is not an array. This can happen when Array.prototype.toJSON is defined incorrectly");
      const args = payload.serializedArgs.map(fromInPageArgument);
      const frame = page._knownBindingFrame(record.frame) ?? await page._bindingFrame(record.frame);
      const result = await callback({ context: page._context, page, frame }, ...args);
      answer = { name, seq, result };
    } catch (error) {
      answer = { name, seq, error };
    }
    if ((page._exposed.get(name) ?? page._context._exposed.get(name)) !== callback)
      return;
    let arg;
    try {
      arg = inPageArgument(answer);
    } catch (error) {
      arg = inPageArgument({ name, seq, error });
    }
    const api = "bindingCall.resolve";
    await send["bindingCall.resolve"](site, { api, timeoutMs: 0 }, { page: await page._brand(api), context: record.executionContext, arg }).catch(() => {});
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/event-values.ts
  class FileChooser {
    #pageValue;
    #element;
    #multiple;
    constructor(page, info) {
      this.#pageValue = page;
      const element = page._handle(info.element);
      if (!element)
        throw new Error("Rust returned a chooser without its input");
      this.#element = element;
      this.#multiple = info.isMultiple;
      markHandle(this);
    }
    element() {
      return this.#element;
    }
    isMultiple() {
      return this.#multiple;
    }
    page() {
      return this.#pageValue;
    }
    async setFiles(files, options) {
      await this.#element.setInputFiles(files, options);
    }
  }

  class Dialog {
    #pageValue;
    #info;
    constructor(page, info) {
      this.#pageValue = page;
      this.#info = info;
      markHandle(this);
    }
    page() {
      return this.#pageValue;
    }
    type() {
      return this.#info.type;
    }
    message() {
      return this.#info.message;
    }
    defaultValue() {
      return this.#info.defaultValue;
    }
    async accept(promptText) {
      const site = captureSite();
      const api = "dialog.accept";
      await send["dialog.accept"](site, { api, timeoutMs: 0 }, {
        page: await this.#pageValue._brand(api),
        dialog: this.#info.id,
        promptText
      });
    }
    async dismiss() {
      const site = captureSite();
      const api = "dialog.dismiss";
      const page = await this.#pageValue._brand(api);
      try {
        await send["dialog.dismiss"](site, { api, timeoutMs: 0 }, { page, dialog: this.#info.id });
      } catch (error) {
        if (Reflect.get(Object(error), "code") === "target_closed")
          return;
        throw error;
      }
    }
  }

  class Download {
    #pageValue;
    #info;
    constructor(page, info) {
      this.#pageValue = page;
      this.#info = info;
      markHandle(this);
    }
    page() {
      return this.#pageValue;
    }
    url() {
      return this.#info.url;
    }
    suggestedFilename() {
      return this.#info.suggestedFilename;
    }
    async path() {
      const site = captureSite();
      const api = "download.path";
      const done = await send["download.path"](site, { api, timeoutMs: 0 }, { download: this.#info.id });
      if (done.path === null)
        throw new Error(`${api}: ${done.failure ?? "download failed"}`);
      return done.path;
    }
    async failure() {
      const site = captureSite();
      const api = "download.failure";
      const done = await send["download.path"](site, { api, timeoutMs: 0 }, { download: this.#info.id });
      return done.failure;
    }
    async saveAs(path) {
      const site = captureSite();
      const api = "download.saveAs";
      await send["download.saveAs"](site, { api, timeoutMs: 0 }, { download: this.#info.id, path });
    }
  }

  class ConsoleMessage {
    #pageValue;
    #workerValue;
    #info;
    constructor(page, info) {
      this.#workerValue = info.worker ? page._worker(info.worker) : null;
      this.#pageValue = page;
      this.#info = info;
      markHandle(this);
    }
    page() {
      return this.#pageValue;
    }
    worker() {
      return this.#workerValue;
    }
    type() {
      return this.#info.type;
    }
    text() {
      return this.#info.text;
    }
    args() {
      return this.#info.args.map(consoleArgument);
    }
    location() {
      const { url, lineNumber, columnNumber } = this.#info.location;
      return {
        url,
        line: lineNumber,
        column: columnNumber,
        lineNumber,
        columnNumber
      };
    }
    timestamp() {
      return this.#info.timestamp;
    }
    toString() {
      return this.#info.text;
    }
    [inspectCustom]() {
      return this.text();
    }
  }
  var CONSOLE_ARGUMENT = "Neo keeps a console argument as the value the console reported, not the page's object; read it with jsonValue()";
  var CONSOLE_PREVIEW = "the console reported this argument only in part (nested objects, more than 5 properties or 100 items, long strings), so Neo cannot give its value; log a JSON string instead, or read message.text()";
  function consoleArgument(arg) {
    return new WaitHandle("value" in arg ? arg.value : { unheld: CONSOLE_PREVIEW }, arg.preview, CONSOLE_ARGUMENT);
  }
  function pageError(info) {
    const error = new Error(info.message);
    error.name = info.name;
    error.stack = info.stack;
    return error;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/events.ts
  var PAGE_EVENTS = new Set([
    "worker",
    "popup",
    "close",
    "dialog",
    "dialogclosed",
    "console",
    "pageerror",
    "download",
    "filechooser",
    "load",
    "domcontentloaded",
    "frameattached",
    "framenavigated",
    "framedetached",
    "crash"
  ]);
  var CONTEXT_EVENTS = new Set([
    "page",
    "pageload",
    "dialog",
    "dialogclosed",
    "frameattached",
    "framenavigated",
    "framedetached"
  ]);
  var UNREPORTED = {
    request: "Neo does not report network events; wait for what the page shows instead",
    response: "Neo does not report network events; wait for what the page shows instead",
    requestfailed: "Neo does not report network events; wait for what the page shows instead",
    requestfinished: "Neo does not report network events; wait for what the page shows instead",
    websocket: "Neo does not report WebSockets",
    serviceworker: "Neo does not report service workers",
    backgroundpage: "Neo does not report extension background pages",
    pageclose: 'listen for close on the page itself: page.on("close")',
    weberror: "the context reports no weberror events; pageerror listeners are silent in hosted BrowserOS"
  };
  function checkReported(api, event, reported) {
    if (typeof event !== "string")
      return;
    const ours = reported === "page" ? PAGE_EVENTS : CONTEXT_EVENTS;
    if (ours.has(event))
      return;
    const other = reported === "page" ? CONTEXT_EVENTS : PAGE_EVENTS;
    const hint = UNREPORTED[event] ?? (other.has(event) ? reported === "page" ? `"${event}" is a browser context event: context.on("${event}")` : `Neo reports "${event}" on pages: page.on("${event}")` : undefined);
    if (hint !== undefined)
      throw unsupportedError(`${api}('${event}')`, hint);
  }
  function isReported(event, on) {
    return typeof event === "string" && (on === "page" ? PAGE_EVENTS : CONTEXT_EVENTS).has(event);
  }

  class EventHub {
    owner;
    listening = 0;
    workerPages = new Set;
    pumping = false;
    batch = null;
    newestSeen = null;
    dialogs = new Map;
    takenDialogs = new WeakSet;
    dialogWaits = new Map;
    downloads = new Map;
    choosers = new Map;
    nextChooserLease = 0;
    chooserListeners = new Map;
    chooserChanges = new Map;
    contextChanges = new Map;
    contextSince = new Map;
    navigationWaits = new Set;
    navigationLostThrough = 0;
    navigationPublications = new Set;
    pageNavigationSince = new WeakMap;
    navigationDelivered = new WeakMap;
    constructor(owner) {
      this.owner = owner;
    }
    observeWorkers(page) {
      if (this.workerPages.has(page))
        return;
      this.workerPages.add(page);
      this.listen(INTERNAL_SITE, page, "workerstate", true);
    }
    forgetWorkers(page) {
      if (this.workerPages.delete(page))
        this.listen(INTERNAL_SITE, page, "workerstate", false);
    }
    listen(site, page, event, on) {
      const since = Date.now();
      this.listening += on ? 1 : -1;
      if (page && event === "framenavigated") {
        if (on)
          this.pageNavigationSince.set(page, since);
        else
          this.pageNavigationSince.delete(page);
      }
      if (page === null) {
        if (on)
          this.contextSince.set(event, since);
        else
          this.contextSince.delete(event);
        const previous = this.contextChanges.get(event) ?? Promise.resolve();
        const changed = previous.then(() => this.sendListen(site, null, event, on, since));
        this.contextChanges.set(event, changed);
      } else if (event === "filechooser") {
        const lease = on ? this.intercept(page) : this.chooserListeners.get(page);
        if (on && lease)
          this.chooserListeners.set(page, lease);
        else
          this.chooserListeners.delete(page);
        const previous = this.chooserChanges.get(page) ?? Promise.resolve();
        const changed = previous.then(() => this.sendListen(site, page, event, on, since, lease));
        this.chooserChanges.set(page, changed);
        trackChooserSetup(page, changed);
      } else
        this.sendListen(site, page, event, on, since);
      this.settleNavigationPublications();
      if (on && !this.pumping) {
        this.pumping = true;
        this.pump();
      }
    }
    bindingAdded() {
      this.listening++;
      if (!this.pumping) {
        this.pumping = true;
        this.pump();
      }
    }
    bindingRemoved() {
      this.listening--;
    }
    async wait(api, site, page, event, optionsOrPredicate, since, settings) {
      const seen = this.newestSeen;
      const kind = page === null ? "context" : "page";
      checkReported(api, event, kind);
      if (!isReported(event, kind))
        throw unsupportedError(api, `Neo reports only Playwright's events, not "${event}"`);
      const options = typeof optionsOrPredicate === "function" ? { predicate: optionsOrPredicate } : optionsOrPredicate ?? {};
      const deadline = new EventDeadline(api, event, since, timeoutMs(api, settings.timeout(options)));
      const signal = signalOf(api, options);
      const lease = event === "filechooser" && page ? this.intercept(page) : null;
      let finish = () => {};
      const publication = event === "framenavigated" && !options.predicate ? {
        page,
        since,
        after: seen,
        done: new Promise((resolve) => {
          finish = resolve;
        })
      } : null;
      if (publication)
        this.navigationWaits.add(publication);
      const dialogWait = event === "dialog";
      if (dialogWait)
        this.dialogWaits.set(page, (this.dialogWaits.get(page) ?? 0) + 1);
      try {
        const value = await untilAborted(signal, () => abortedError(api, signal), async () => {
          if (lease)
            await deadline.race(lease.ready);
          return this.waitFor(api, site, page, event, options, { since, after: seen }, deadline, signal);
        });
        if (dialogWait && value instanceof Dialog)
          this.takenDialogs.add(value);
        return value;
      } finally {
        if (lease)
          lease.release().catch(() => {});
        if (publication)
          this.navigationWaits.delete(publication);
        if (dialogWait) {
          const left = (this.dialogWaits.get(page) ?? 1) - 1;
          if (left > 0)
            this.dialogWaits.set(page, left);
          else
            this.dialogWaits.delete(page);
        }
        finish();
      }
    }
    async publishNavigation(page, cut, api, deadline, signal) {
      const waits = [...this.navigationWaits].filter((wait) => (wait.page === null || wait.page === page) && wait.since <= cut.at && (wait.after === null || wait.after < cut.seq)).map((wait) => wait.done);
      let finish;
      let fail;
      const delivered = new Promise((resolve, reject) => {
        finish = resolve;
        fail = reject;
      });
      const publication = { page, cut, finish, fail, api };
      this.navigationPublications.add(publication);
      this.settleNavigationPublications();
      try {
        await untilAborted(signal, () => abortedError(api, signal), () => deadline.within(Promise.all([...waits, delivered])));
      } finally {
        this.navigationPublications.delete(publication);
      }
    }
    settleNavigationPublications() {
      for (const publication of this.navigationPublications) {
        const { page, cut } = publication;
        const delivered = this.navigationDelivered.get(page);
        const pagePending = (this.pageNavigationSince.get(page) ?? Infinity) <= cut.at && (delivered?.page ?? 0) < cut.seq;
        const contextPending = (this.contextSince.get("framenavigated") ?? Infinity) <= cut.at && (delivered?.context ?? 0) < cut.seq;
        if (page.isClosed() || !pagePending && !contextPending) {
          this.navigationPublications.delete(publication);
          publication.finish();
        } else if (cut.seq <= this.navigationLostThrough) {
          this.navigationPublications.delete(publication);
          publication.fail(internalError(publication.api, "Navigation events were lost before click completion"));
        }
      }
    }
    async waitFor(api, site, page, event, options, from, deadline, signal) {
      const { since } = from;
      const target = page === null ? null : await page._openedBrand(api);
      let after = from.after;
      for (;; ) {
        const left = deadline.left();
        let record;
        let observed = null;
        try {
          ({ value: record, observed } = await invokeObserved("events.wait", site, { api, timeoutMs: left }, { page: target, event, since, after }, (received) => this.saw(received.seq), signal));
        } catch (error) {
          throw deadline.named(error);
        }
        if (record.event === "close" && this.batch?.closes.has(record.seq))
          await this.batch.done;
        let value;
        try {
          value = this.value(record, observed);
        } finally {
          this.settleCloses(observed);
        }
        const predicate = options.predicate;
        if (!predicate)
          return value;
        let accepted;
        try {
          accepted = await deadline.race(this.duringEvent(record, () => Reflect.apply(predicate, undefined, [value])));
        } catch (error) {
          throw prefixed(api, error);
        }
        if (accepted)
          return value;
        after = record.seq;
      }
    }
    async sendListen(site, page, event, on, since, lease) {
      const api = `${page === null ? "browserContext" : "page"}.${on ? "on" : "off"}`;
      try {
        if (on && lease)
          await lease.ready;
        if (!on && event === "workerstate" && page?._tab != null)
          await send["events.listen"](site, { api, timeoutMs: 0 }, { page: null, retiredTab: page._tab, event, enabled: false, since });
        else
          await send["events.listen"](site, { api, timeoutMs: 0 }, {
            page: page === null ? null : await page._openedBrand(api, {
              working: site !== INTERNAL_SITE
            }),
            event,
            enabled: on,
            since
          });
      } catch {
        if (on && lease)
          lease.release().catch(() => {});
      } finally {
        if (!on && lease)
          await lease.release().catch(() => {});
      }
    }
    intercept(page) {
      const site = INTERNAL_SITE;
      const id = ++this.nextChooserLease;
      const api = "page.filechooser";
      const target = page._openedBrand(api);
      const ready = target.then(async (page) => {
        await send["events.interceptFileChooser"](site, { api, timeoutMs: 0 }, { page, event: "fileChooser", enabled: true, lease: id });
      });
      trackChooserSetup(page, ready);
      let released = null;
      return {
        ready,
        release: () => {
          if (!released) {
            released = ready.then(async () => {
              await send["events.interceptFileChooser"](site, { api, timeoutMs: 0 }, {
                page: await target,
                event: "fileChooser",
                enabled: false,
                lease: id
              });
            });
            trackChooserSetup(page, released);
          }
          return released;
        }
      };
    }
    async pump() {
      const site = INTERNAL_SITE;
      try {
        while (this.listening > 0) {
          try {
            await invokeObserved("events.next", site, { api: "events.next", timeoutMs: 0 }, {}, ({ events, lost }, observed) => this.deliverBatch(events, lost, observed));
          } catch (error) {
            pumpDispatched();
            throw error;
          }
        }
      } catch {} finally {
        this.pumping = false;
      }
    }
    saw(seq) {
      if (this.newestSeen === null || seq > this.newestSeen)
        this.newestSeen = seq;
    }
    deliverBatch(events, lost, observed) {
      for (const event of events)
        this.saw(event.seq);
      this.stageBatch(events);
      try {
        for (const event of events)
          this.deliver(event, observed);
      } finally {
        if (lost > 0)
          this.navigationLostThrough = Math.max(this.navigationLostThrough, observed?.events ?? Infinity);
        try {
          this.settleCloses(observed);
        } finally {
          const batch = this.batch;
          this.batch = null;
          batch?.finish();
          pumpDispatched();
        }
      }
    }
    stageBatch(events) {
      const closes = new Set(events.filter((event) => event.event === "close").map((event) => event.seq));
      if (closes.size === 0)
        return;
      let finish;
      const done = new Promise((resolve) => {
        finish = resolve;
      });
      this.batch = { closes, done, finish };
    }
    page(value, url) {
      const page = this.owner._pageFromResult(value, url);
      if (!page)
        throw new Error(`Rust named no page in an event: ${String(value)}`);
      return page;
    }
    settleCloses(observed) {
      this.owner._settleWorkerFacts(observed);
      for (const close of observed?.closes ?? [])
        this.page({ $neo: "page", tab: close.tab })._settleClose(observed);
      this.settleNavigationPublications();
    }
    deliver(record, observed) {
      if (record.event === "binding") {
        answerBindingCall(this.page(record.page), record).catch(() => {});
        return;
      }
      const context = record.event === "page" || record.event === "pageload" || "context" in record && record.context;
      if (context && typeof record.at === "number" && record.at < (this.contextSince.get(record.event) ?? Infinity)) {
        if (record.event === "dialog") {
          const page = this.page(record.page);
          this.answerUnheld(page, this.dialog(page, record.dialog), true);
        }
        return;
      }
      switch (record.event) {
        case "workerstate": {
          const worker = this.page(record.page)._worker(record.worker);
          if (record.closed)
            worker._didClose();
          return;
        }
        case "worker":
          this.page(record.page).emit("worker", this.page(record.page)._worker(record.worker));
          return;
        case "workerclosed":
          this.page(record.page)._worker(record.worker)._didClose();
          return;
        case "popup":
          this.page(record.page).emit("popup", this.page(record.popup.page, record.popup.url));
          return;
        case "page":
          this.owner.emit("page", this.page(record.page, record.url));
          return;
        case "load":
        case "domcontentloaded": {
          const page = this.page(record.page);
          page._eventFrame(record.seq, "framenavigated", record.frame);
          this.duringEvent(record, () => page.emit(record.event, page));
          return;
        }
        case "pageload": {
          const page = this.page(record.page);
          page._eventFrame(record.seq, "framenavigated", record.frame);
          this.duringEvent(record, () => this.owner.emit("pageload", page));
          return;
        }
        case "frameattached":
        case "framenavigated":
        case "framedetached": {
          const page = this.page(record.page);
          const frame = page._eventFrame(record.seq, record.event, record.frame);
          const emitter = record.context ? this.owner : page;
          try {
            frame._duringEvent(record.frame, record.event, () => emitter.emit(record.event, frame));
          } finally {
            if (record.event === "framenavigated") {
              const delivered = this.navigationDelivered.get(page) ?? {
                page: 0,
                context: 0
              };
              const audience = record.context ? "context" : "page";
              delivered[audience] = Math.max(delivered[audience], record.seq);
              this.navigationDelivered.set(page, delivered);
              this.settleNavigationPublications();
            }
          }
          return;
        }
        case "close":
          this.page(record.page)._closeEvent(record.seq, observed);
          return;
        case "dialogclosed": {
          const page = this.page(record.page);
          const emitter = record.context ? this.owner : page;
          emitter.emit("dialogclosed", this.dialog(page, record.dialog));
          return;
        }
        case "dialog": {
          const page = this.page(record.page);
          const dialog = this.dialog(page, record.dialog);
          const emitter = record.context ? this.owner : page;
          if (emitter.emit("dialog", dialog))
            this.takenDialogs.add(dialog);
          this.answerUnheld(page, dialog, record.context);
          return;
        }
        case "crash": {
          const page = this.page(record.page);
          page.emit("crash", page);
          return;
        }
        case "console": {
          const page = this.page(record.page);
          page.emit("console", new ConsoleMessage(page, record.message));
          return;
        }
        case "pageerror":
          this.page(record.page).emit("pageerror", pageError(record.error));
          return;
        case "download": {
          const page = this.page(record.page);
          page.emit("download", this.download(page, record.download));
          return;
        }
        case "filechooser": {
          const page = this.page(record.page);
          page.emit("filechooser", this.chooser(record.seq, page, record.chooser));
          return;
        }
      }
    }
    duringEvent(record, read) {
      switch (record.event) {
        case "frameattached":
        case "framenavigated":
        case "framedetached": {
          const frame = this.page(record.page)._eventFrame(record.seq, record.event, record.frame);
          return frame._duringEvent(record.frame, record.event, read);
        }
        case "load":
        case "domcontentloaded":
        case "pageload":
          return this.page(record.page).mainFrame()._duringEvent(record.frame, "framenavigated", read);
        default:
          return read();
      }
    }
    value(record, observed) {
      switch (record.event) {
        case "workerstate":
          return;
        case "worker":
          return this.page(record.page)._worker(record.worker);
        case "workerclosed": {
          const worker = this.page(record.page)._worker(record.worker);
          worker._didClose();
          return worker;
        }
        case "popup":
          return this.page(record.popup.page, record.popup.url);
        case "page":
          return this.page(record.page, record.url);
        case "load":
        case "domcontentloaded":
        case "pageload": {
          const page = this.page(record.page);
          page._eventFrame(record.seq, "framenavigated", record.frame);
          return page;
        }
        case "frameattached":
        case "framenavigated":
        case "framedetached":
          return this.page(record.page)._eventFrame(record.seq, record.event, record.frame);
        case "close": {
          const page = this.page(record.page);
          page._closeEvent(record.seq, observed);
          return page;
        }
        case "crash":
          return this.page(record.page);
        case "dialog":
        case "dialogclosed":
          return this.dialog(this.page(record.page), record.dialog);
        case "console":
          return new ConsoleMessage(this.page(record.page), record.message);
        case "pageerror":
          return pageError(record.error);
        case "download":
          return this.download(this.page(record.page), record.download);
        case "filechooser":
          return this.chooser(record.seq, this.page(record.page), record.chooser);
        case "binding":
          return;
      }
    }
    answerUnheld(page, dialog, context) {
      const other = context ? page : this.owner;
      if (this.takenDialogs.has(dialog) || this.dialogWaits.has(page) || this.dialogWaits.has(null) || other.listenerCount("dialog") > 0)
        return;
      (dialog.type() === "beforeunload" ? dialog.accept() : dialog.dismiss()).catch(() => {});
    }
    dialog(page, info) {
      const known = this.dialogs.get(info.id);
      if (known)
        return known;
      const dialog = new Dialog(page, info);
      this.dialogs.set(info.id, dialog);
      return dialog;
    }
    download(page, info) {
      const known = this.downloads.get(info.id);
      if (known)
        return known;
      const download = new Download(page, info);
      this.downloads.set(info.id, download);
      return download;
    }
    chooser(seq, page, info) {
      const known = this.choosers.get(seq);
      if (known)
        return known;
      const chooser = new FileChooser(page, info);
      this.choosers.set(seq, chooser);
      return chooser;
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/locator-handlers.ts
  class LocatorHandlers {
    #byUid = new Map;
    #pulling = false;
    async add(api, page, locator, handler, options = {}) {
      const site = captureSite();
      if (!(locator instanceof Locator) || locator._frame !== page._mainFrame)
        throw plainError(api, "Locator must belong to the main frame of this page");
      if (options.times === 0)
        return;
      const target = await locator._frame._locatorBrand(api, locator._selector);
      const uid = await send["page.addLocatorHandler"](site, { api, timeoutMs: 0 }, { target, noWaitAfter: options.noWaitAfter ? true : undefined });
      this.#byUid.set(uid, { page, locator, handler, times: options.times });
      if (!this.#pulling) {
        this.#pulling = true;
        this.pull();
      }
    }
    async remove(api, page, locator) {
      const site = captureSite();
      for (const [uid, registration] of this.#byUid) {
        if (registration.page !== page || !(locator instanceof Locator) || registration.locator._frame !== locator._frame || registration.locator._selector !== locator._selector)
          continue;
        this.#byUid.delete(uid);
        await send["page.removeLocatorHandler"](site, { api, timeoutMs: 0 }, { uid }).catch(() => {});
      }
    }
    async pull() {
      const site = INTERNAL_SITE;
      try {
        while (this.#byUid.size > 0) {
          const { uid } = await send["page.locatorHandlerTriggered"](site, { api: "page.locatorHandlerTriggered", timeoutMs: 0 }, {});
          if (uid !== null)
            this.#run(uid);
        }
      } catch {} finally {
        this.#pulling = false;
      }
    }
    async#run(uid) {
      const site = INTERNAL_SITE;
      let remove = false;
      const registration = this.#byUid.get(uid);
      try {
        if (registration && registration.times !== 0) {
          if (registration.times !== undefined)
            registration.times--;
          await registration.handler(registration.locator);
        }
        remove = registration?.times === 0;
      } catch (error) {
        const thrown = error instanceof Error ? `${error.name}: ${error.message}` : String(error);
        logError(`page.addLocatorHandler: the handler for ${String(registration?.locator)} threw: ${thrown}`);
      } finally {
        if (remove)
          this.#byUid.delete(uid);
        await send["page.resolveLocatorHandler"](site, { api: "page.resolveLocatorHandler", timeoutMs: 0 }, { uid, remove: remove ? true : undefined }).catch(() => {});
      }
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/input.ts
  var hasOwn = Object.hasOwn;
  function ownOption(picked, key) {
    return hasOwn(picked, key) ? picked[key] : undefined;
  }

  class Keyboard {
    #page;
    constructor(page) {
      this.#page = page;
      markHandle(this);
    }
    async down(key) {
      const site = captureSite();
      const api = "keyboard.down";
      await send["keyboard.down"](site, { api, timeoutMs: 0 }, { page: await this.#page._brand(api), key });
    }
    async up(key) {
      const site = captureSite();
      const api = "keyboard.up";
      await send["keyboard.up"](site, { api, timeoutMs: 0 }, { page: await this.#page._brand(api), key });
    }
    async press(key, options = {}) {
      const site = captureSite();
      const api = "keyboard.press";
      const page = await this.#page._brand(api);
      const picked = pick(options, OPTION_KEYS["keyboard.press"]);
      await send["keyboard.press"](site, { api, timeoutMs: 0 }, { page, key, delay: ownOption(picked, "delay") });
    }
    async type(text, options = {}) {
      const site = captureSite();
      const api = "keyboard.type";
      const page = await this.#page._brand(api);
      const picked = pick(options, OPTION_KEYS["keyboard.type"]);
      await send["keyboard.type"](site, { api, timeoutMs: 0 }, { page, text, delay: ownOption(picked, "delay") });
    }
    async insertText(text) {
      const site = captureSite();
      const api = "keyboard.insertText";
      await send["keyboard.insertText"](site, { api, timeoutMs: 0 }, { page: await this.#page._brand(api), text });
    }
  }

  class Mouse {
    #page;
    constructor(page) {
      this.#page = page;
      markHandle(this);
    }
    async move(x, y, options = {}) {
      const site = captureSite();
      const api = "mouse.move";
      const page = await this.#page._brand(api);
      const picked = pick(options, OPTION_KEYS["mouse.move"]);
      await send["mouse.move"](site, { api, timeoutMs: 0 }, { page, x, y, steps: ownOption(picked, "steps") });
    }
    async down(options = {}) {
      const site = captureSite();
      const api = "mouse.down";
      const page = await this.#page._brand(api);
      const picked = pick(options, OPTION_KEYS["mouse.down"]);
      await send["mouse.down"](site, { api, timeoutMs: 0 }, {
        page,
        button: ownOption(picked, "button"),
        clickCount: ownOption(picked, "clickCount")
      });
    }
    async up(options = {}) {
      const site = captureSite();
      const api = "mouse.up";
      const page = await this.#page._brand(api);
      const picked = pick(options, OPTION_KEYS["mouse.up"]);
      await send["mouse.up"](site, { api, timeoutMs: 0 }, {
        page,
        button: ownOption(picked, "button"),
        clickCount: ownOption(picked, "clickCount")
      });
    }
    click(x, y, options = {}) {
      return this.#clickAt("mouse.click", x, y, options);
    }
    dblclick(x, y, options = {}) {
      return this.#clickAt("mouse.dblclick", x, y, { ...options, clickCount: 2 });
    }
    async wheel(deltaX, deltaY) {
      const site = captureSite();
      const api = "mouse.wheel";
      await send["mouse.wheel"](site, { api, timeoutMs: 0 }, { page: await this.#page._brand(api), deltaX, deltaY });
    }
    async#clickAt(api, x, y, options) {
      const site = captureSite();
      const page = await this.#page._brand(api);
      const picked = pick(options, OPTION_KEYS["mouse.click"]);
      await send["mouse.click"](site, { api, timeoutMs: 0 }, {
        page,
        x,
        y,
        button: ownOption(picked, "button"),
        clickCount: ownOption(picked, "clickCount"),
        delay: ownOption(picked, "delay")
      });
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/pdf-options.ts
  function length(value) {
    return typeof value === "number" ? `${value}px` : value;
  }
  function normalizeMargin(value) {
    if (typeof value !== "object" || value === null)
      return value;
    const margin = { ...value };
    return {
      ...margin,
      top: length(margin.top),
      right: length(margin.right),
      bottom: length(margin.bottom),
      left: length(margin.left)
    };
  }
  function normalizePdfOptions(options) {
    const wire = pick(options, OPTION_KEYS["page.pdf"]);
    return {
      ...wire,
      width: length(wire.width),
      height: length(wire.height),
      margin: normalizeMargin(wire.margin)
    };
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/response.ts
  class Response {
    #frameValue;
    #info;
    constructor(frame, info) {
      this.#frameValue = frame;
      this.#info = info;
      markHandle(this);
    }
    url() {
      return this.#info.url;
    }
    status() {
      return this.#info.status;
    }
    statusText() {
      return this.#info.statusText;
    }
    async httpVersion() {
      return this.#info.httpVersion;
    }
    ok() {
      return this.#info.ok;
    }
    frame() {
      return this.#frameValue;
    }
    headers() {
      return {};
    }
    async allHeaders() {
      return {};
    }
    async headersArray() {
      return [];
    }
    async headerValue(_name) {
      return null;
    }
    async headerValues(_name) {
      return [];
    }
    async finished() {
      return null;
    }
    fromServiceWorker() {
      return false;
    }
    toJSON() {
      return this.#info;
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/web-storage.ts
  class WebStorage {
    #page;
    #kind;
    constructor(page, kind) {
      this.#page = page;
      this.#kind = kind;
    }
    async items() {
      const site = captureSite();
      const api = "webStorage.items";
      const items = await send["webStorage.items"](site, { api, timeoutMs: 0 }, { page: await this.#page._brand(api), kind: this.#kind });
      return Array.isArray(items) ? items : [];
    }
    async getItem(name) {
      const site = captureSite();
      const api = "webStorage.getItem";
      const value = await send["webStorage.getItem"](site, { api, timeoutMs: 0 }, {
        page: await this.#page._brand(api),
        kind: this.#kind,
        name: text(api, "name", name)
      });
      return typeof value === "string" ? value : null;
    }
    async setItem(name, value) {
      const site = captureSite();
      const api = "webStorage.setItem";
      await send["webStorage.setItem"](site, { api, timeoutMs: 0 }, {
        page: await this.#page._brand(api),
        kind: this.#kind,
        name: text(api, "name", name),
        value: text(api, "value", value)
      });
    }
    async removeItem(name) {
      const site = captureSite();
      const api = "webStorage.removeItem";
      await send["webStorage.removeItem"](site, { api, timeoutMs: 0 }, {
        page: await this.#page._brand(api),
        kind: this.#kind,
        name: text(api, "name", name)
      });
    }
    async clear() {
      const site = captureSite();
      const api = "webStorage.clear";
      await send["webStorage.clear"](site, { api, timeoutMs: 0 }, { page: await this.#page._brand(api), kind: this.#kind });
    }
  }
  function text(api, field, value) {
    if (typeof value !== "string")
      throw clientError(api, `${field}: expected string, got ${typeof value}`);
    return value;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/worker.ts
  class Worker extends EventEmitter {
    #page;
    #info;
    _closed = false;
    #consoleForward = null;
    constructor(page, info) {
      super();
      this.#page = page;
      this.#info = info;
      markHandle(this);
    }
    url() {
      return this.#info.url;
    }
    async evaluate(pageFunction, arg) {
      const site = captureSite();
      const api = "worker.evaluate";
      assertMaxArguments(api, arguments.length, 2);
      const script = pageCall(api, "frame", pageFunction, arg);
      if (this._closed)
        throw clientError(api, "Target page, context or browser has been closed");
      const value = await send["worker.evaluate"](site, { api, timeoutMs: 0 }, { page: await this.#page._brand(api), worker: this.#info.id, ...script });
      return fromPageValue(api, value);
    }
    evaluateHandle() {
      throw unsupportedError("worker.evaluateHandle", "JS handles are not available in Neo; use worker.evaluate instead");
    }
    async waitForEvent(event, optionsOrPredicate = {}) {
      const api = "worker.waitForEvent";
      if (event !== "close" && event !== "console")
        throw unsupportedError(api, `Worker event "${event}" is not available in Neo`);
      const object = typeof optionsOrPredicate === "object" && optionsOrPredicate !== null ? optionsOrPredicate : {};
      const predicate = typeof optionsOrPredicate === "function" ? optionsOrPredicate : Reflect.get(object, "predicate");
      const timeout = Reflect.get(object, "timeout");
      if (predicate !== undefined && typeof predicate !== "function")
        throw clientError(api, "predicate: expected function");
      if (timeout !== undefined && typeof timeout !== "number")
        throw clientError(api, "timeout: expected number");
      const options = timeout === undefined ? {} : { timeout };
      const deadline = new EventDeadline(api, event, Date.now(), timeoutMs(api, this.#page._timeoutSettings.timeout(options)));
      let listener = () => {};
      let closed = () => {};
      const result = new Promise((resolve, reject) => {
        listener = (value) => {
          if (typeof predicate !== "function") {
            resolve(value);
            return;
          }
          try {
            const accepted = predicate(value);
            if ((typeof accepted === "object" || typeof accepted === "function") && accepted !== null && typeof Reflect.get(accepted, "then") === "function") {
              Promise.resolve(accepted).then((result) => {
                if (result)
                  resolve(value);
              }, reject);
            } else if (accepted)
              resolve(value);
          } catch (error) {
            reject(error);
          }
        };
        closed = () => reject(clientError(api, "Target page, context or browser has been closed"));
        this.on(event, listener);
        if (event !== "close")
          this.on("close", closed);
        if (this._closed)
          closed();
      });
      try {
        return await deadline.race(result);
      } finally {
        this.off(event, listener);
        this.off("close", closed);
      }
    }
    _didClose() {
      if (this._closed)
        return;
      this._closed = true;
      if (this.#consoleForward)
        this.#page.off("console", this.#consoleForward);
      this.emit("close", this);
    }
    _listenersChanged(event, listening) {
      if (event !== "console")
        return;
      if (listening && !this._closed) {
        this.#consoleForward = (message) => {
          if (message.worker() === this)
            this.emit("console", message);
        };
        this.#page.on("console", this.#consoleForward);
      } else if (this.#consoleForward) {
        this.#page.off("console", this.#consoleForward);
        this.#consoleForward = null;
      }
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/page.ts
  var FRAMES_RETRY_MS = 100;

  class Page extends EventEmitter {
    _tab;
    #taskId = null;
    _context;
    _timeoutSettings;
    _mainFrame;
    keyboard;
    mouse;
    localStorage;
    sessionStorage;
    _url;
    #urlKnown;
    _title = "";
    _closed = false;
    #viewportSize = null;
    #viewportSet = false;
    #observedSeq = 0;
    #observedHead = 0;
    #liveHead = 0;
    #closeEvent = 0;
    #approvedClose = null;
    _working = false;
    _framesWatched = false;
    _newInRun = false;
    #leftUnanswered = false;
    #superseded = false;
    _framesChanged = 0;
    #framesReadAt = 0;
    #framesAskedAt = 0;
    #framesIncomplete = false;
    #framesRead = null;
    #firstRead = null;
    _navigationsInFlight = 0;
    #publications = new Publications;
    #childFrames = new Map;
    #knownFrames = new Map;
    #frameEvents = new Map;
    #frameSequences = new Map;
    _exposed = new Map;
    constructor(context, tab, url) {
      super();
      this._context = context;
      this._tab = tab;
      this._url = url ?? "about:blank";
      this.#urlKnown = url !== undefined;
      this._timeoutSettings = new TimeoutSettings(context._timeoutSettings);
      this._mainFrame = new Frame(this, null, null);
      this.keyboard = new Keyboard(this);
      this.mouse = new Mouse(this);
      this.localStorage = new WebStorage(this, "local");
      this.sessionStorage = new WebStorage(this, "session");
      markHandle(this);
    }
    get tabId() {
      return this._tab;
    }
    get taskId() {
      return this.#taskId;
    }
    context() {
      return this._context;
    }
    mainFrame() {
      return this._mainFrame;
    }
    frames() {
      this._framesWatched = true;
      return [this._mainFrame, ...this.#childFrames.values()];
    }
    frame(selector) {
      const name = typeof selector === "string" ? selector : selector.name;
      const url = typeof selector === "string" ? undefined : selector.url;
      if (!name && url === undefined)
        throw plainError("page.frame", "Either name or url matcher should be specified");
      return this.frames().find((frame) => frameMatches(frame, selector)) ?? null;
    }
    url() {
      return this._mainFrame.url();
    }
    isClosed() {
      return this._closed;
    }
    setDefaultTimeout(timeout) {
      this._timeoutSettings.setDefaultTimeout(timeout);
    }
    setDefaultNavigationTimeout(timeout) {
      this._timeoutSettings.setDefaultNavigationTimeout(timeout);
    }
    video() {
      return null;
    }
    viewportSize() {
      return this.#viewportSize || null;
    }
    async setViewportSize(viewportSize) {
      const site = captureSite();
      this.#viewportSize = viewportSize;
      this.#viewportSet = true;
      for (const side of ["width", "height"]) {
        if (!Number.isInteger(viewportSize?.[side]))
          throw clientError("page.setViewportSize", `viewportSize.${side}: expected integer`);
      }
      const size = { width: viewportSize.width, height: viewportSize.height };
      await send["page.setViewportSize"](site, { api: "page.setViewportSize", timeoutMs: 0 }, { page: await this._brand("page.setViewportSize"), viewportSize: size });
    }
    #workers = new Map;
    #workerBatches = new Set;
    #workerSnapshot = null;
    workers() {
      return [...this.#workers.values()].filter((worker) => !worker._closed);
    }
    _worker(info) {
      let worker = this.#workers.get(info.id);
      if (!worker) {
        worker = new Worker(this, info);
        this.#workers.set(info.id, worker);
      }
      return worker;
    }
    _settleWorkerFacts(at) {
      if (at)
        this.#workerBatches.delete(at.seq);
      if (this.#workerBatches.size === 0 && this.#workerSnapshot)
        this.#applyWorkers(this.#workerSnapshot);
    }
    #applyWorkers(workers) {
      const live = new Set(workers.map((worker) => worker.id));
      for (const [id, worker] of this.#workers)
        if (!live.has(id))
          worker._didClose();
      for (const info of workers)
        this._worker(info);
    }
    toJSON() {
      return this._tab === null ? { $neo: "page", tab: null } : { $neo: "page", tab: this._tab };
    }
    locator(selector, options) {
      return this._mainFrame._locator("page.locator", selector, options);
    }
    getByRef(ref) {
      return this.locator(`aria-ref=${ref}`);
    }
    getByTestId(testId) {
      return this._mainFrame.getByTestId(testId);
    }
    getByAltText(text, options) {
      return this._mainFrame.getByAltText(text, options);
    }
    getByLabel(text, options) {
      return this._mainFrame.getByLabel(text, options);
    }
    getByPlaceholder(text, options) {
      return this._mainFrame.getByPlaceholder(text, options);
    }
    getByText(text, options) {
      return this._mainFrame.getByText(text, options);
    }
    getByTitle(text, options) {
      return this._mainFrame.getByTitle(text, options);
    }
    getByRole(role, options = {}) {
      return this._mainFrame.getByRole(role, options);
    }
    frameLocator(selector) {
      return this._mainFrame.frameLocator(selector);
    }
    click(selector, options) {
      return this._mainFrame._click("page.click", selector, options);
    }
    dblclick(selector, options) {
      return this._mainFrame._dblclick("page.dblclick", selector, options);
    }
    hover(selector, options) {
      return this._mainFrame._hover("page.hover", selector, options);
    }
    check(selector, options) {
      return this._mainFrame._check("page.check", selector, true, options);
    }
    uncheck(selector, options) {
      return this._mainFrame._check("page.uncheck", selector, false, options);
    }
    setChecked(selector, checked, options) {
      return this._mainFrame._check("page.setChecked", selector, checked, options);
    }
    dragAndDrop(source, target, options) {
      return this._mainFrame._dragAndDrop("page.dragAndDrop", source, target, options);
    }
    fill(selector, value, options) {
      return this._mainFrame._fill("page.fill", selector, value, options);
    }
    press(selector, key, options) {
      return this._mainFrame._press("page.press", selector, key, options);
    }
    type(selector, text, options) {
      return this._mainFrame._type("page.type", selector, text, options);
    }
    focus(selector, options) {
      return this._mainFrame._focus("page.focus", selector, options);
    }
    selectOption(selector, values, options) {
      return this._mainFrame._selectOption("page.selectOption", selector, values, options);
    }
    setInputFiles(selector, files, options) {
      return this._mainFrame._setInputFiles("page.setInputFiles", selector, files, options);
    }
    dispatchEvent(selector, type, eventInit, options) {
      return this._mainFrame._dispatchEvent("page.dispatchEvent", selector, type, eventInit, options);
    }
    textContent(selector, options) {
      return this._mainFrame._read("locator.textContent", "page.textContent", selector, options);
    }
    innerText(selector, options) {
      return this._mainFrame._read("locator.innerText", "page.innerText", selector, options);
    }
    innerHTML(selector, options) {
      return this._mainFrame._read("locator.innerHTML", "page.innerHTML", selector, options);
    }
    getAttribute(selector, name, options) {
      return this._mainFrame._getAttribute("page.getAttribute", selector, name, options);
    }
    inputValue(selector, options) {
      return this._mainFrame._read("locator.inputValue", "page.inputValue", selector, options);
    }
    isChecked(selector, options) {
      return this._mainFrame._read("locator.isChecked", "page.isChecked", selector, options);
    }
    isDisabled(selector, options) {
      return this._mainFrame._read("locator.isDisabled", "page.isDisabled", selector, options);
    }
    isEditable(selector, options) {
      return this._mainFrame._read("locator.isEditable", "page.isEditable", selector, options);
    }
    isEnabled(selector, options) {
      return this._mainFrame._read("locator.isEnabled", "page.isEnabled", selector, options);
    }
    isHidden(selector, options) {
      return this._mainFrame._isVisible("locator.isHidden", "page.isHidden", selector, options);
    }
    isVisible(selector, options) {
      return this._mainFrame._isVisible("locator.isVisible", "page.isVisible", selector, options);
    }
    $(selector, options) {
      return this._mainFrame._elementHandle("page.$", selector, options?.strict === true, true);
    }
    $$(selector) {
      return this._mainFrame._elementHandles("page.$$", selector);
    }
    async $eval(selector, pageFunction, arg) {
      const site = captureSite();
      assertMaxArguments("page.$eval", arguments.length, 3);
      const api = "page.$eval";
      return await this._mainFrame._evaluateOn(api, site, selector, false, pageCall(api, "query", pageFunction, arg), true);
    }
    async $$eval(selector, pageFunction, arg) {
      assertMaxArguments("page.$$eval", arguments.length, 3);
      const api = "page.$$eval";
      return await this._mainFrame._evaluateAll(api, selector, pageCall(api, "query", pageFunction, arg));
    }
    waitForSelector(selector, options) {
      return this._mainFrame._waitForSelector("page.waitForSelector", selector, options, false);
    }
    addLocatorHandler(locator, handler, options) {
      return this._context._locatorHandlers.add("page.addLocatorHandler", this, locator, handler, options);
    }
    removeLocatorHandler(locator) {
      return this._context._locatorHandlers.remove("page.removeLocatorHandler", this, locator);
    }
    goto(url, options) {
      return this._mainFrame._goto("page.goto", url, options);
    }
    reload(options) {
      return this.#history("page.reload", options);
    }
    goBack(options) {
      return this.#history("page.goBack", options);
    }
    goForward(options) {
      return this.#history("page.goForward", options);
    }
    waitForLoadState(state, options) {
      const site = captureSite();
      return this._mainFrame._waitForLoadState("page.waitForLoadState", site, state, options);
    }
    waitForNavigation(options) {
      return this._waitForNavigation("page.waitForNavigation", this._mainFrame, options);
    }
    waitForURL(url, options) {
      const site = captureSite();
      return this._waitForURL("page.waitForURL", site, this._mainFrame, url, options);
    }
    async requestGC() {
      const site = captureSite();
      const api = "page.requestGC";
      await send["page.requestGC"](site, { api, timeoutMs: 0 }, { page: await this._brand(api) });
    }
    async title() {
      const site = captureSite();
      const api = "page.title";
      const title = await send["page.title"](site, { api, timeoutMs: 0 }, { page: await this._brand(api) });
      return title;
    }
    content(options = {}) {
      return this._mainFrame._content("page.content", options);
    }
    async consoleMessages(options = {}) {
      const site = captureSite();
      const api = "page.consoleMessages";
      const { messages } = await send["page.consoleMessages"](site, { api, timeoutMs: 0 }, { page: await this._brand(api), filter: options.filter });
      return messages.map((info) => new ConsoleMessage(this, info));
    }
    async pageErrors(options = {}) {
      const site = captureSite();
      const api = "page.pageErrors";
      const { errors } = await send["page.pageErrors"](site, { api, timeoutMs: 0 }, { page: await this._brand(api), filter: options.filter });
      return errors.map(pageError);
    }
    async emulateMedia(options = {}) {
      const site = captureSite();
      const api = "page.emulateMedia";
      const allowed = {
        media: ["screen", "print", "no-override"],
        colorScheme: ["dark", "light", "no-preference", "no-override"],
        reducedMotion: ["reduce", "no-preference", "no-override"],
        forcedColors: ["active", "none", "no-override"],
        contrast: ["no-preference", "more", "no-override"]
      };
      const input = {};
      for (const key of Object.keys(allowed)) {
        const value = options[key] === null ? "no-override" : options[key];
        if (value === undefined)
          continue;
        if (typeof value !== "string" || !allowed[key].some((candidate) => candidate === value))
          throw clientError(api, `${key}: expected one of (${allowed[key].join("|")})`);
        input[key] = value;
      }
      await send["page.emulateMedia"](site, this._mainFrame._call(api, 0), {
        page: await this._brand(api),
        media: allowed.media.find((value) => value === input.media),
        colorScheme: allowed.colorScheme.find((value) => value === input.colorScheme),
        reducedMotion: allowed.reducedMotion.find((value) => value === input.reducedMotion),
        forcedColors: allowed.forcedColors.find((value) => value === input.forcedColors),
        contrast: allowed.contrast.find((value) => value === input.contrast)
      });
    }
    addScriptTag(options = {}) {
      return this._mainFrame._addTag("page.addScriptTag", "page.addScriptTag", options);
    }
    addStyleTag(options = {}) {
      return this._mainFrame._addTag("page.addStyleTag", "page.addStyleTag", options);
    }
    setContent(html, options) {
      return this._mainFrame._setContent("page.setContent", html, options);
    }
    async evaluate(pageFunction, arg, options) {
      assertMaxArguments("page.evaluate", arguments.length, 3);
      return await this._mainFrame._evaluate("page.evaluate", pageFunction, arg, options);
    }
    addInitScript(script, arg, options) {
      const site = captureSite();
      const api = "page.addInitScript";
      return addInitScript(api, {
        register: async (source) => await send["page.addInitScript"](site, { api, timeoutMs: 0 }, { page: await this._brand(api), ...source }),
        expose: (name, callback) => exposeOnPage(this, site, api, name, callback, true)
      }, script, arg, options);
    }
    exposeBinding(name, callback) {
      const site = captureSite();
      return exposeOnPage(this, site, "page.exposeBinding", name, callback);
    }
    exposeFunction(name, callback) {
      const site = captureSite();
      return exposeOnPage(this, site, "page.exposeFunction", name, (_source, ...args) => Reflect.apply(callback, undefined, args));
    }
    async _evaluationScript(api, site, form, pageFunction, arg, options) {
      const callbacks = exposesFunctions(options) ? [] : undefined;
      const script = pageCall(api, form, pageFunction, arg, options, callbacks);
      if (!callbacks?.length || script.refused !== undefined)
        return script;
      const settled = await Promise.allSettled(callbacks.map(([name, callback]) => exposeOnPage(this, site, api, name, (_source, ...args) => Reflect.apply(callback, undefined, args), true)));
      const failed = settled.find((outcome) => outcome.status === "rejected");
      if (failed) {
        await Promise.all(settled.map((outcome) => outcome.status === "fulfilled" ? outcome.value.dispose().catch(() => {}) : undefined));
        throw failed.reason;
      }
      return script;
    }
    _knownBindingFrame(id) {
      return id === null ? this._mainFrame : this.#childFrames.get(id);
    }
    async _bindingFrame(id) {
      if (id === null)
        return this._mainFrame;
      const known = this.#childFrames.get(id);
      if (known)
        return known;
      await this._refreshFrames("page.exposeBinding").catch(() => {});
      return this.#childFrames.get(id) ?? this._mainFrame;
    }
    waitForFunction(pageFunction, arg, options) {
      return this._mainFrame._waitForFunction("page.waitForFunction", pageFunction, arg, options);
    }
    async waitForTimeout(timeout) {
      await sleep("page.waitForTimeout", timeout);
      await this._context._refreshUsedFrames("page.waitForTimeout");
    }
    ariaSnapshot(options) {
      return this._mainFrame._ariaSnapshot("page.ariaSnapshot", null, options);
    }
    ariaSnapshotJSON(options) {
      return this._mainFrame._ariaSnapshotJSON("page.ariaSnapshotJSON", null, options);
    }
    screenshot(options) {
      return this._mainFrame._screenshot("page.screenshot", null, options);
    }
    async pdf(options = {}) {
      const site = captureSite();
      const api = "page.pdf";
      if (options.path !== undefined)
        throw unsupportedError(api, "Neo returns the PDF instead of writing a file; omit path");
      const wire = normalizePdfOptions(options);
      return await send["page.pdf"](site, { api, timeoutMs: 0 }, {
        page: await this._brand(api),
        scale: wire.scale,
        displayHeaderFooter: wire.displayHeaderFooter,
        headerTemplate: wire.headerTemplate,
        footerTemplate: wire.footerTemplate,
        printBackground: wire.printBackground,
        landscape: wire.landscape,
        pageRanges: wire.pageRanges,
        format: wire.format,
        width: wire.width,
        height: wire.height,
        preferCSSPageSize: wire.preferCSSPageSize,
        margin: wire.margin,
        tagged: wire.tagged,
        outline: wire.outline
      });
    }
    async opener() {
      const site = captureSite();
      const api = "page.opener";
      const target = await this._brand(api);
      const { opener } = await send["page.opener"](site, { api, timeoutMs: 0 }, { page: target });
      const page = this._context._pageFromResult(opener);
      return page && !page.isClosed() ? page : null;
    }
    async close(options = {}) {
      const site = captureSite();
      const api = "page.close";
      if (this._closed || this._tab === null) {
        this.#close();
        return;
      }
      const page = await this._brand(api);
      try {
        const op = options.runBeforeUnload ? "page.runBeforeUnload" : "page.close";
        await send[op](site, { api, timeoutMs: 0 }, { page });
      } catch (error) {
        if (!["target_closed", "page_closed"].includes(String(Reflect.get(Object(error), "code"))) || options.runBeforeUnload)
          throw error;
      }
    }
    waitForEvent(event, optionsOrPredicate = {}) {
      const site = captureSite();
      const since = Date.now();
      return this._context._events.wait("page.waitForEvent", site, this, event, optionsOrPredicate, since, this._timeoutSettings);
    }
    _checkEvent(event) {
      checkReported("page.on", event, "page");
    }
    _listenersChanged(event, listening) {
      const site = captureSite();
      if (isReported(event, "page"))
        this._context._events.listen(site, this, event, listening);
    }
    async _brand(api, { working = true } = {}) {
      if (this._tab === null) {
        if (this._closed)
          throw clientError(api, "Target page, context or browser has been closed");
        return { $neo: "page", tab: null };
      }
      if (working)
        this._working = true;
      return { $neo: "page", tab: this._tab };
    }
    async _openedBrand(api, options = {}) {
      if (this._tab === null)
        await this._refreshFrames(api);
      const brand = await this._brand(api, options);
      if (brand.tab === null)
        throw new Error(`${api}: Neo opened no tab for the run's page`);
      return brand;
    }
    _handle(value) {
      if (value instanceof ElementHandle)
        return value;
      const brand = elementBrand(value);
      return brand ? new ElementHandle(this, brand) : null;
    }
    _navigating(work) {
      this._navigationsInFlight++;
      return this.#publications.track(async (ready, publication) => {
        let outcome;
        try {
          outcome = { value: await work(ready, publication) };
        } catch (error) {
          outcome = { error };
        } finally {
          this._navigationsInFlight--;
        }
        await this._context._settleFrames().catch(() => {});
        if ("error" in outcome)
          throw outcome.error;
        return outcome.value;
      });
    }
    async _publishCompleted() {
      await this.#publications.publishReady();
    }
    _evaluated(frames, at) {
      if (this.#payloadCurrent(at) && Array.isArray(frames))
        this._applyFrames(frames, at);
    }
    async _navigated(api, frame, result, at, ready, replied = this._navigationReplied(frame, result, at)) {
      if (replied === "read")
        await this._refreshFrames(api);
      else if (replied === "reread")
        await this._refreshFrames(api).catch(() => {
          return;
        });
      ready?.();
      if (!ready)
        await this._context._settleFrames().catch(() => {});
      return navigationResponse(frame, result);
    }
    _navigationReplied(frame, result, at) {
      if (this.#payloadCurrent(at)) {
        if (typeof result?.url === "string") {
          if (frame === this._mainFrame) {
            this._url = result.url;
            this.#urlKnown = true;
          } else
            frame._url = result.url;
        }
        if (Array.isArray(result?.frames))
          this._applyFrames(result.frames, at);
        else if (!result?.frameSnapshotAttempted)
          return "read";
        else
          this._framesUnknown();
        return "none";
      }
      return !this._closed && !result?.frameSnapshotAttempted ? "reread" : "none";
    }
    #payloadCurrent(at) {
      return !this._closed && at !== null && at.payloadCurrent === true && at.seq === this.#observedSeq;
    }
    _readInitialFrames(timeoutMs = 0) {
      if (this._tab === null || this._closed)
        return Promise.resolve();
      if (this.#firstRead)
        return this.#firstRead;
      const first = (async () => {
        if (await this._readFrames(timeoutMs))
          return;
        if (this.#framesIncomplete && !this._closed && (this._used() || !this.#leftUnanswered)) {
          await sleep("page.frames", FRAMES_RETRY_MS).catch(() => {});
          await this._readFrames(timeoutMs);
        }
      })().finally(() => {
        if (this.#firstRead === first)
          this.#firstRead = null;
      });
      this.#firstRead = first;
      return first;
    }
    async _settle(timeoutMs) {
      if (this.#firstRead)
        await this.#firstRead;
      if (!this._used() || !this._framesStale())
        return;
      await this._readFrames(timeoutMs);
      if (this.#superseded && this._used() && this._framesStale())
        await this._readFrames(timeoutMs);
    }
    _askIfChanged(timeoutMs) {
      if (this.#firstRead || this._framesChanged <= this.#framesAskedAt)
        return;
      this._readFrames(timeoutMs);
    }
    _readFrames(timeoutMs) {
      if (this.#framesRead)
        return this.#framesRead;
      const read = this._refreshFrames("page.frames", timeoutMs).catch(() => {
        this.#leftUnanswered = true;
        this.#superseded = false;
        this._framesUnknown();
        return false;
      }).finally(() => {
        if (this.#framesRead === read)
          this.#framesRead = null;
      });
      this.#framesRead = read;
      return read;
    }
    async _refreshFrames(api, timeoutMs = 0) {
      const site = INTERNAL_SITE;
      const version = this._framesChanged;
      this.#framesAskedAt = version;
      const { value: tree, observed } = await invokeObserved("page.frames", site, { api, timeoutMs }, { page: await this._brand(api, { working: false }) });
      if (this.#payloadCurrent(observed) && Array.isArray(tree?.frames)) {
        this._applyFrames(tree.frames, observed);
        this.#framesReadAt = version;
        this.#framesIncomplete = tree.incomplete === true;
        this.#superseded = false;
        return !this.#framesIncomplete;
      }
      if (tree === null || typeof tree !== "object" || observed === null || this._closed) {
        this.#superseded = false;
        return false;
      }
      const current = this.#payloadCurrent(observed);
      if (current)
        this.#leftUnanswered = true;
      this.#superseded = !current;
      this._framesUnknown();
      return false;
    }
    _framesUnknown() {
      this.#framesIncomplete = true;
    }
    _used() {
      return this._working || this._framesWatched || this._newInRun && !this.#leftUnanswered;
    }
    _frameVersion(version) {
      this._framesChanged = Math.max(this._framesChanged, version);
    }
    _framesStale() {
      if (this._tab === null || this._closed || this._navigationsInFlight > 0)
        return false;
      return this.#framesRead !== null || this.#firstRead !== null || this.#framesIncomplete || this._framesChanged > this.#framesReadAt;
    }
    _applyFrames(infos, at = null) {
      const current = (id) => !at || (this.#frameSequences.get(id) ?? 0) <= at.events;
      const remember = (id) => {
        if (at)
          this.#frameSequences.set(id, Math.max(at.events, this.#frameSequences.get(id) ?? 0));
      };
      const main = infos.find((info) => info.parentId === null);
      if (main && current(null)) {
        remember(null);
        this._url = main.url;
        this.#urlKnown = true;
        this._mainFrame._name = main.name;
      }
      const present = new Map;
      for (const info of infos) {
        if (info.parentId === null || !current(info.id))
          continue;
        present.set(info.id, info);
        remember(info.id);
        let frame = this.#knownFrames.get(info.id);
        if (!frame) {
          frame = new Frame(this, info.id, this._mainFrame);
          this.#knownFrames.set(info.id, frame);
        }
        frame._detached = false;
        this.#childFrames.set(info.id, frame);
        frame._update(info);
      }
      for (const [id, frame] of this.#childFrames) {
        if (!current(id))
          continue;
        const info = present.get(id);
        if (!info) {
          remember(id);
          frame._detached = true;
          this.#childFrames.delete(id);
          continue;
        }
        frame._parentFrame = info.parentId === main?.id ? this._mainFrame : this.#childFrames.get(info.parentId ?? "") ?? this._mainFrame;
      }
      this.#pruneFrames();
    }
    _eventFrame(seq, event, info) {
      const delivered = this.#frameEvents.get(seq);
      if (delivered)
        return delivered;
      const id = info.parentId === null ? null : info.id;
      const current = id === null ? this._mainFrame : this.#knownFrames.get(id);
      if (current && seq <= (this.#frameSequences.get(id) ?? 0)) {
        return this.#rememberFrameEvent(seq, current);
      }
      this.#frameSequences.set(id, seq);
      let frame;
      if (info.parentId === null) {
        frame = this._mainFrame;
        this._url = info.url;
        this.#urlKnown = true;
      } else {
        frame = this.#knownFrames.get(info.id) ?? new Frame(this, info.id, this._mainFrame);
        this.#knownFrames.set(info.id, frame);
        frame._parentFrame = this.#knownFrames.get(info.parentId) ?? this._mainFrame;
        if (event === "framedetached") {
          frame._detached = true;
          this.#childFrames.delete(info.id);
        } else {
          frame._detached = false;
          this.#childFrames.set(info.id, frame);
        }
      }
      if (event !== "frameattached" || frame.url() === "")
        frame._update(info);
      this.#pruneFrames();
      return this.#rememberFrameEvent(seq, frame);
    }
    #rememberFrameEvent(seq, frame) {
      this.#frameEvents.set(seq, frame);
      if (this.#frameEvents.size > 1024) {
        const oldest = this.#frameEvents.keys().next().value;
        if (oldest !== undefined)
          this.#frameEvents.delete(oldest);
      }
      return frame;
    }
    #pruneFrames() {
      let retained = this.#knownFrames.size - this.#childFrames.size;
      for (const [id, frame] of this.#knownFrames) {
        if (retained <= 1024)
          break;
        if (frame._detached) {
          this.#knownFrames.delete(id);
          this.#frameSequences.delete(id);
          retained--;
        }
      }
    }
    #detachFrame(frame) {
      const pending = [frame];
      for (const removed of pending) {
        pending.push(...removed.childFrames());
        if (removed._id === null)
          continue;
        removed._detached = true;
        this.#childFrames.delete(removed._id);
        this.#frameSequences.set(removed._id, Math.max(this.#observedHead, this.#frameSequences.get(removed._id) ?? 0));
      }
      this.#pruneFrames();
    }
    async#frameWaitFailed(api, frame, error) {
      if (frame._id === null || !(error instanceof Error) || Reflect.get(error, "code") !== "target_closed")
        return;
      if (this._closed || error.message.startsWith(`${api}: Navigating frame was detached!`)) {
        this.#detachFrame(frame);
        return;
      }
      if (!error.message.startsWith(`${api}: Frame was detached`))
        return;
      await this._refreshFrames(api, 1000).catch(() => {
        return;
      });
      if (this._closed)
        this.#detachFrame(frame);
    }
    #applyViewport(size) {
      if (this.#viewportSet || size === undefined)
        return;
      if (this.#viewportSize === null || size === null || this.#viewportSize.width !== size.width || this.#viewportSize.height !== size.height)
        this.#viewportSize = size;
    }
    _applyFact(fact, at, approved = null) {
      if (fact.tab !== undefined)
        this._tab = fact.tab;
      if (fact.taskId !== undefined)
        this.#taskId = fact.taskId;
      if (at === null) {
        this.#applyViewport(fact.viewportSize);
        if (fact.url !== undefined && !this.#urlKnown) {
          this._url = fact.url;
          this.#urlKnown = true;
        }
        return;
      }
      if (at.seq < this.#observedSeq)
        return;
      this.#observedSeq = at.seq;
      if (fact.workers) {
        this.#workerSnapshot = fact.workers;
        for (const worker of fact.workers)
          this._worker(worker);
        if (at.deferWorkers)
          this.#workerBatches.add(at.seq);
        else
          this._settleWorkerFacts(null);
      }
      this.#observedHead = Math.max(this.#observedHead, at.events);
      this.#applyViewport(fact.viewportSize);
      if (fact.url !== undefined) {
        this._url = fact.url;
        this.#urlKnown = true;
      }
      if (fact.title !== undefined)
        this._title = fact.title;
      if (fact.closed === true) {
        this.#approvedClose = approved === null ? null : { seq: approved, observed: at.seq };
        if (approved === null)
          this.#close();
        return;
      }
      if (fact.closed !== false) {
        if (!this._closed && fact.workers)
          this._context._events.observeWorkers(this);
        return;
      }
      this.#approvedClose = null;
      if (this._closed && at.events < this.#closeEvent)
        return;
      this.#liveHead = at.events;
      this._closed = false;
      if (fact.workers)
        this._context._events.observeWorkers(this);
    }
    _closeEvent(seq, at = null) {
      if (this.#approvedClose?.seq === seq) {
        this.#closeEvent = Math.max(this.#closeEvent, seq);
        this.#approvedClose = null;
        this.#close();
        return;
      }
      if (at !== null && at.seq < this.#observedSeq)
        return;
      if (this.#approvedClose !== null) {
        this.#closeEvent = Math.max(this.#closeEvent, seq);
        return;
      }
      if (seq <= this.#closeEvent)
        return;
      this.#closeEvent = seq;
      if (seq <= this.#liveHead)
        return;
      this.#close();
    }
    _settleClose(at) {
      if (at === null || this.#approvedClose?.observed !== at.seq)
        return;
      this.#closeEvent = Math.max(this.#closeEvent, this.#approvedClose.seq);
      this.#approvedClose = null;
      this.#close();
    }
    #close() {
      if (this._closed)
        return;
      this._closed = true;
      this._context._events.forgetWorkers(this);
      this.#workerSnapshot = [];
      this._settleWorkerFacts(null);
      this.emit("close", this);
    }
    async _waitForURL(api, site, frame, url, options = {}) {
      const waitUntil = knownLoadState(options.waitUntil ?? "load");
      if (waitUntil === null)
        throw clientError(api, loadStateError("waitUntil"));
      const timeout = frame._navigationTimeout(options);
      const signal = signalOf(api, options);
      await untilAborted(signal, () => abortedError(api, signal), () => this.#waitForURL(api, site, frame, url, waitUntil, timeout, signal));
    }
    async#waitForURL(api, site, frame, url, waitUntil, timeout, signal) {
      const args = await frame._frameArgs(api);
      const nativeWait = async (work) => {
        try {
          return await work();
        } catch (error) {
          await this.#frameWaitFailed(api, frame, error);
          throw error;
        }
      };
      const wait = (pattern, until, budget) => nativeWait(async () => {
        let replied;
        const reply = await invokeObserved("page.waitForURL", site, frame._call(api, budget), { ...args, url: pattern, waitUntil: until }, undefined, signal, (value, at) => {
          replied = this._navigationReplied(frame, value, at);
        });
        return { ...reply, replied };
      });
      if (typeof url !== "function") {
        const pattern = typeof url === "string" ? { glob: url } : url instanceof RegExp ? { regexSource: url.source, regexFlags: url.flags } : undefined;
        if (!pattern)
          throw clientError(api, "url: expected a string, a RegExp or a function");
        const {
          value: result,
          observed,
          replied
        } = await wait(pattern, waitUntil, timeout);
        await this._navigated(api, frame, result, observed, undefined, replied);
        return;
      }
      const started = Date.now();
      for (;; ) {
        const current = frame.url();
        let matched;
        try {
          matched = await url(URL.parse(current) ?? current);
        } catch (error) {
          throw prefixed(api, error);
        }
        const elapsed = Date.now() - started;
        const remaining = timeout === 0 ? 0 : Math.max(1, timeout - elapsed);
        if (matched) {
          await nativeWait(() => frame._waitForLoadState(api, site, waitUntil, {
            timeout: remaining,
            signal
          }));
          return;
        }
        const {
          value: result,
          observed,
          replied
        } = await wait({ regexSource: `^(?!${escapeRegExp(current)}$)`, regexFlags: "" }, "commit", remaining);
        await this._navigated(api, frame, result, observed, undefined, replied);
      }
    }
    async _waitForNavigation(api, frame, options = {}) {
      const signal = signalOf(api, options);
      return await untilAborted(signal, () => abortedError(api, signal), () => this.#waitForNavigation(api, frame, options, signal));
    }
    async#waitForNavigation(api, frame, options, signal) {
      const site = captureSite();
      const since = Date.now();
      let after = this.#liveHead;
      const waitUntil = loadState(api, "waitUntil", options.waitUntil ?? "load");
      const timeout = frame._navigationTimeout(options);
      const matcher = options.url;
      const predicate = typeof matcher === "function" ? matcher : undefined;
      const url = typeof matcher === "string" ? { glob: matcher } : matcher instanceof RegExp ? { regexSource: matcher.source, regexFlags: matcher.flags } : undefined;
      if (matcher !== undefined && !url && !predicate)
        throw clientError(api, "url: expected a string, a RegExp or a function");
      const args = await frame._frameArgs(api);
      const deadline = new EventDeadline(api, null, since, timeout);
      const rethrow = (error) => {
        throw deadline.named(error);
      };
      for (;; ) {
        let replied;
        const { value: result, observed } = await deadline.race(invokeObserved("page.waitForNavigation", site, frame._call(api, deadline.left()), {
          ...args,
          since,
          after,
          ...url ? { url } : {},
          waitUntil: predicate ? "commit" : waitUntil
        }, undefined, signal, (value, at) => {
          replied = this._navigationReplied(frame, value, at);
        })).catch(rethrow);
        const navigated = this._navigated(api, frame, result, observed, undefined, replied);
        const settled = await deadline.within(navigated);
        const response = settled ? settled.value : navigationResponse(frame, result);
        if (!predicate)
          return response;
        after = result.navigationSeq;
        let matched;
        try {
          matched = await deadline.race(predicate(URL.parse(result.url ?? "") ?? result.url));
        } catch (error) {
          throw prefixed(api, error);
        }
        if (matched) {
          await frame._waitForLoadState(api, site, waitUntil, { timeout: deadline.left(), signal }, deadline).catch(rethrow);
          return response;
        }
      }
    }
    async#history(api, options = {}) {
      const site = captureSite();
      const waitUntil = loadState(api, "waitUntil", options.waitUntil ?? "load");
      const signal = signalOf(api, options);
      return await this._navigating(async (ready, publication) => {
        let completion;
        const { value: result, observed } = await invokeObserved(api, site, this._mainFrame._call(api, this._mainFrame._navigationTimeout(options)), { page: await this._brand(api), waitUntil, publication }, (result, observed) => {
          completion = this._navigated(api, this._mainFrame, result, observed, ready);
        }, signal);
        return await (completion ?? this._navigated(api, this._mainFrame, result, observed, ready));
      });
    }
  }
  function navigationResponse(frame, result) {
    return typeof result?.response?.status === "number" ? new Response(frame, result.response) : null;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/context.ts
  var LISTED_FRAMES_TIMEOUT_MS = 1000;
  var LISTED_START_GRACE_MS = 300;
  function withinStartGrace(reads) {
    return new Promise((resolve) => {
      const cancel = startTimer(LISTED_START_GRACE_MS, resolve);
      const done = () => {
        cancel();
        resolve();
      };
      reads.then(done, done);
    });
  }
  function pageFact(value) {
    if (value instanceof Page)
      return value._tab === null ? null : { tab: value._tab };
    if (typeof value !== "object" || value === null)
      return null;
    const tab = Reflect.get(value, "tab");
    if (typeof tab !== "number")
      return null;
    const fact = { tab };
    const taskId = Reflect.get(value, "taskId");
    if (taskId === null || typeof taskId === "string")
      fact.taskId = taskId;
    return fact;
  }

  class BrowserContext extends EventEmitter {
    _timeoutSettings = new TimeoutSettings;
    _events;
    _exposed = new Map;
    _locatorHandlers = new LocatorHandlers;
    _browser = null;
    #byTab = new Map;
    #unopened = null;
    #handed = new WeakSet;
    #started = false;
    #replyVersions = null;
    constructor() {
      super();
      this._events = new EventHub(this);
      markHandle(this);
    }
    pages() {
      const pages = this._knownPages();
      for (const page of pages)
        this.#handed.add(page);
      return pages;
    }
    _knownPages() {
      return [...this.#byTab.values()].filter((page) => !page.isClosed());
    }
    browser() {
      return this._browser;
    }
    isClosed() {
      return false;
    }
    setDefaultTimeout(timeout) {
      this._timeoutSettings.setDefaultTimeout(timeout);
    }
    setDefaultNavigationTimeout(timeout) {
      this._timeoutSettings.setDefaultNavigationTimeout(timeout);
    }
    backgroundPages() {
      return [];
    }
    serviceWorkers() {
      return [];
    }
    addInitScript(script, arg, options) {
      const site = captureSite();
      const api = "browserContext.addInitScript";
      return addInitScript(api, {
        register: async (source) => await send["context.addInitScript"](site, { api, timeoutMs: 0 }, source),
        expose: (name, callback) => exposeOnContext(this, site, api, name, callback, true)
      }, script, arg, options);
    }
    exposeBinding(name, callback) {
      const site = captureSite();
      return exposeOnContext(this, site, "browserContext.exposeBinding", name, callback);
    }
    exposeFunction(name, callback) {
      const site = captureSite();
      return exposeOnContext(this, site, "browserContext.exposeFunction", name, (_source, ...args) => Reflect.apply(callback, undefined, args));
    }
    async newPage() {
      return await this.#openPage("browserContext.newPage");
    }
    waitForEvent(event, optionsOrPredicate = {}) {
      const site = captureSite();
      const since = Date.now();
      return this._events.wait("browserContext.waitForEvent", site, null, event, optionsOrPredicate, since, this._timeoutSettings);
    }
    toJSON() {
      return { pages: this._knownPages().length };
    }
    _checkEvent(event) {
      checkReported("browserContext.on", event, "context");
    }
    _listenersChanged(event, listening) {
      const site = captureSite();
      if (isReported(event, "context"))
        this._events.listen(site, null, event, listening);
    }
    _pageFor(fact, at = null, approved = null) {
      let page = this.#byTab.get(fact.tab);
      const fresh = !page;
      if (!page) {
        page = new Page(this, fact.tab, fact.url);
        page._newInRun = this.#started;
        this.#byTab.set(fact.tab, page);
        const version = this.#replyVersions?.get(fact.tab);
        if (version !== undefined)
          page._frameVersion(version);
      }
      page._applyFact(fact, at, approved);
      if (fresh && this.#started && !page.isClosed())
        page._readInitialFrames(LISTED_FRAMES_TIMEOUT_MS);
      return page;
    }
    _pageFromResult(value, url) {
      const fact = pageFact(value);
      if (!fact)
        return null;
      if (url !== undefined)
        fact.url = url;
      return this._handOut(this._pageFor(fact));
    }
    _handOut(page) {
      this.#handed.add(page);
      return page;
    }
    _runPage(init) {
      for (const fact of init.pages)
        this._pageFor(fact, init.observed);
      for (const { tab, version } of init.frames ?? [])
        this.#byTab.get(tab)?._frameVersion(version);
      const page = init.page ? this._pageFor(init.page, init.observed) : new Page(this, null);
      if (!init.page)
        this.#unopened = page;
      page._working = true;
      this.#started = true;
      return page;
    }
    async _readInitialFrames(runPage) {
      const held = [];
      const listed = [];
      for (const page of new Set([runPage, ...this._knownPages()])) {
        const read = page._readInitialFrames(page === runPage ? 0 : LISTED_FRAMES_TIMEOUT_MS);
        if (page._used())
          held.push(read);
        else
          listed.push(read);
      }
      if (listed.length > 0)
        held.push(withinStartGrace(Promise.all(listed)));
      await Promise.all(held);
    }
    async _settleFrames() {
      const held = [];
      for (const page of this._knownPages()) {
        if (!page._framesStale())
          continue;
        if (page._used())
          held.push(page._settle(LISTED_FRAMES_TIMEOUT_MS));
        else
          page._askIfChanged(LISTED_FRAMES_TIMEOUT_MS);
      }
      if (held.length > 0)
        await Promise.all(held);
    }
    async _refreshUsedFrames(api) {
      const used = this._knownPages().filter((page) => page._used() && page._tab !== null && page._navigationsInFlight === 0);
      await Promise.all(used.map((page) => page._refreshFrames(api, page._working ? 0 : LISTED_FRAMES_TIMEOUT_MS).catch(() => {
        return;
      })));
    }
    _settleWorkerFacts(at) {
      for (const page of this.#byTab.values())
        page._settleWorkerFacts(at);
    }
    _applyReply({
      pages,
      defaultPage,
      pickedPage,
      observed,
      frames
    }) {
      const versions = new Map;
      for (const { tab, version } of frames ?? [])
        versions.set(tab, version);
      for (const [tab, version] of versions)
        this.#byTab.get(tab)?._frameVersion(version);
      const page = this.#unopened;
      const held = pickedPage ? this.#byTab.get(pickedPage.tab) : undefined;
      const bind = defaultPage ?? (held && this.#handed.has(held) ? null : pickedPage);
      if (bind && page) {
        const known = this.#byTab.get(bind.tab);
        this.#unopened = null;
        page._tab = bind.tab;
        this.#byTab.set(bind.tab, page);
        const version = versions.get(bind.tab);
        if (version !== undefined)
          page._frameVersion(version);
        if (known || bind === pickedPage)
          page._readInitialFrames(LISTED_FRAMES_TIMEOUT_MS);
      }
      const approved = new Map;
      for (const close of observed?.closes ?? [])
        approved.set(close.tab, Math.max(approved.get(close.tab) ?? 0, close.seq));
      this.#replyVersions = versions;
      try {
        for (const fact of pages)
          this._pageFor(fact, observed, approved.get(fact.tab) ?? null);
      } finally {
        this.#replyVersions = null;
      }
    }
    async#openPage(api) {
      const site = captureSite();
      const opened = await send["context.newPage"](site, { api, timeoutMs: 0 }, {});
      const page = this._pageFromResult(opened.page, opened.url);
      if (!page)
        throw internalError(api, "context.newPage returned no page");
      return page;
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/expect-equality.ts
  function stringify(value, seen = new Set) {
    if (typeof value === "string")
      return `"${value.replace(/["\\]/g, "\\$&")}"`;
    if (typeof value === "number")
      return Object.is(value, -0) ? "-0" : String(value);
    if (typeof value === "bigint")
      return `${value}n`;
    if (typeof value === "function")
      return `[Function ${value.name || "anonymous"}]`;
    if (typeof value !== "object" || value === null)
      return String(value);
    if (value instanceof AsymmetricMatcher)
      return value.toString();
    if (value instanceof RegExp)
      return String(value);
    if (value instanceof Date)
      return Number.isNaN(+value) ? "Date { NaN }" : value.toISOString();
    if (value instanceof Error)
      return `[${value.name}: ${value.message}]`;
    if (value instanceof Locator)
      return `Locator ${value.toString()}`;
    if (seen.has(value))
      return "[Circular]";
    seen.add(value);
    try {
      if (Array.isArray(value))
        return `[${value.map((item) => stringify(item, seen)).join(", ")}]`;
      if (value instanceof Map)
        return `Map {${[...value].map(([key, item]) => `${stringify(key, seen)} => ${stringify(item, seen)}`).join(", ")}}`;
      if (value instanceof Set)
        return `Set {${[...value].map((item) => stringify(item, seen)).join(", ")}}`;
      const name = Object.getPrototypeOf(value)?.constructor?.name;
      const prefix = name && name !== "Object" ? `${name} ` : "";
      const entries = Object.entries(value).map(([key, item]) => `${JSON.stringify(key)}: ${stringify(item, seen)}`);
      return `${prefix}{${entries.join(", ")}}`;
    } finally {
      seen.delete(value);
    }
  }
  function typeName(value) {
    if (value === undefined)
      return "undefined";
    if (value === null)
      return "null";
    if (Array.isArray(value))
      return "array";
    if (typeof value !== "object")
      return typeof value;
    const made = Reflect.get(value, "constructor");
    if (made === RegExp)
      return "regexp";
    if (made === Map)
      return "map";
    if (made === Set)
      return "set";
    if (made === Date)
      return "date";
    return "object";
  }
  function printWithType(name, value) {
    const type = typeName(value);
    const hasType = type !== "null" && type !== "undefined" ? `${name} has type:  ${type}
` : "";
    return `${hasType}${name} has value: ${stringify(value)}`;
  }
  function receiverText(receiver) {
    if (typeof receiver === "object" && receiver !== null)
      return `${Object.getPrototypeOf(receiver)?.constructor?.name ?? "Object"} ${stringify(receiver)}`;
    return String(receiver);
  }

  class AsymmetricMatcher {
    inverse;
    constructor(inverse) {
      this.inverse = inverse;
    }
    toString() {
      return `${this.inverse ? "Not" : ""}${this.describe()}`;
    }
  }

  class Any extends AsymmetricMatcher {
    expected;
    constructor(expected) {
      super(false);
      this.expected = expected;
      if (expected === undefined)
        throw unprefixedClientError("expect.any", "any() expects to be passed a constructor function. Please pass one or use anything() to match any object.", "TypeError");
    }
    asymmetricMatch(other) {
      if (this.expected === String)
        return typeof other === "string" || other instanceof String;
      if (this.expected === Number)
        return typeof other === "number" || other instanceof Number;
      if (this.expected === Boolean)
        return typeof other === "boolean" || other instanceof Boolean;
      if (this.expected === Function)
        return typeof other === "function";
      if (this.expected === Symbol)
        return typeof other === "symbol";
      if (this.expected === BigInt)
        return typeof other === "bigint";
      if (this.expected === Object)
        return typeof other === "object" && other !== null;
      return typeof this.expected === "function" && other instanceof this.expected;
    }
    describe() {
      return `Any<${typeof this.expected === "function" ? this.expected.name : String(this.expected)}>`;
    }
  }

  class Anything extends AsymmetricMatcher {
    asymmetricMatch(other) {
      return other !== null && other !== undefined;
    }
    describe() {
      return "Anything";
    }
  }

  class ArrayContaining extends AsymmetricMatcher {
    expected;
    constructor(expected, inverse) {
      super(inverse);
      this.expected = expected;
    }
    asymmetricMatch(other) {
      const matches = Array.isArray(other) && this.expected.every((item) => other.some((candidate) => equals(candidate, item)));
      return this.inverse ? !matches : matches;
    }
    describe() {
      return `ArrayContaining ${stringify(this.expected)}`;
    }
  }

  class ArrayOf extends AsymmetricMatcher {
    expected;
    constructor(expected, inverse) {
      super(inverse);
      this.expected = expected;
    }
    asymmetricMatch(other) {
      const matches = Array.isArray(other) && other.every((item) => equals(item, this.expected));
      return this.inverse ? !matches : matches;
    }
    describe() {
      return `ArrayOf ${stringify(this.expected)}`;
    }
  }

  class ObjectContaining extends AsymmetricMatcher {
    expected;
    constructor(expected, inverse) {
      super(inverse);
      this.expected = expected;
    }
    asymmetricMatch(other) {
      const matches = typeof other === "object" && other !== null && Object.entries(this.expected).every(([key, item]) => (key in other) && equals(Reflect.get(other, key), item));
      return this.inverse ? !matches : matches;
    }
    describe() {
      return `ObjectContaining ${stringify(this.expected)}`;
    }
  }

  class StringContaining extends AsymmetricMatcher {
    expected;
    constructor(expected, inverse) {
      super(inverse);
      this.expected = expected;
    }
    asymmetricMatch(other) {
      const matches = typeof other === "string" && other.includes(this.expected);
      return this.inverse ? !matches : matches;
    }
    describe() {
      return `StringContaining ${stringify(this.expected)}`;
    }
  }

  class StringMatching extends AsymmetricMatcher {
    expected;
    constructor(expected, inverse) {
      super(inverse);
      this.expected = typeof expected === "string" ? new RegExp(expected) : expected;
    }
    asymmetricMatch(other) {
      const matches = typeof other === "string" && this.expected.test(other);
      return this.inverse ? !matches : matches;
    }
    describe() {
      return `StringMatching ${String(this.expected)}`;
    }
  }

  class CloseTo extends AsymmetricMatcher {
    expected;
    precision;
    constructor(expected, precision, inverse) {
      super(inverse);
      this.expected = expected;
      this.precision = precision;
    }
    asymmetricMatch(other) {
      const matches = typeof other === "number" && closeTo(other, this.expected, this.precision);
      return this.inverse ? !matches : matches;
    }
    describe() {
      return `NumberCloseTo ${this.expected} (${this.precision} digits)`;
    }
  }
  function closeTo(received, expected, precision) {
    if (received === Number.POSITIVE_INFINITY && expected === Number.POSITIVE_INFINITY)
      return true;
    if (received === Number.NEGATIVE_INFINITY && expected === Number.NEGATIVE_INFINITY)
      return true;
    return Math.abs(expected - received) < 10 ** -precision / 2;
  }
  function equals(a, b, strict = false, stack = []) {
    if (a instanceof AsymmetricMatcher)
      return a.asymmetricMatch(b);
    if (b instanceof AsymmetricMatcher)
      return b.asymmetricMatch(a);
    if (a instanceof Error && b instanceof Error)
      return a.message === b.message;
    if (Object.is(a, b))
      return true;
    if (typeof a !== "object" || typeof b !== "object" || !a || !b)
      return false;
    if (Object.prototype.toString.call(a) !== Object.prototype.toString.call(b))
      return false;
    if (a instanceof Date || a instanceof RegExp || isBoxed(a))
      return valueEquals(a, b);
    if (strict && Object.getPrototypeOf(a) !== Object.getPrototypeOf(b))
      return false;
    if (stack.includes(a))
      return true;
    return structureEquals(a, b, strict, [...stack, a]);
  }
  function isBoxed(value) {
    return value instanceof Number || value instanceof String || value instanceof Boolean;
  }
  function valueEquals(a, b) {
    if (a instanceof Date && b instanceof Date)
      return +a === +b || Number.isNaN(+a) && Number.isNaN(+b);
    if (a instanceof RegExp && b instanceof RegExp)
      return a.source === b.source && a.flags === b.flags;
    return Object.is(a.valueOf(), b.valueOf());
  }
  function structureEquals(a, b, strict, stack) {
    if (a instanceof Map && b instanceof Map)
      return a.size === b.size && [...a].every(([key, value]) => b.has(key) && equals(value, b.get(key), strict, stack));
    if (a instanceof Set && b instanceof Set)
      return a.size === b.size && [...a].every((value) => b.has(value) || [...b].some((other) => equals(value, other, strict, stack)));
    if (Array.isArray(a) && Array.isArray(b))
      return a.length === b.length && a.every((_, index) => (!strict || (index in a) === (index in b)) && equals(a[index], b[index], strict, stack));
    const keys = (value) => Object.keys(value).filter((key) => strict || Reflect.get(value, key) !== undefined);
    const aKeys = keys(a);
    return aKeys.length === keys(b).length && aKeys.every((key) => Object.hasOwn(b, key) && equals(Reflect.get(a, key), Reflect.get(b, key), strict, stack));
  }
  function matchesObject(received, expected) {
    if (expected instanceof AsymmetricMatcher)
      return expected.asymmetricMatch(received);
    if (typeof expected !== "object" || expected === null || expected instanceof Date || expected instanceof RegExp)
      return equals(received, expected);
    if (typeof received !== "object" || received === null)
      return false;
    if (Array.isArray(expected))
      return Array.isArray(received) && received.length === expected.length && expected.every((item, index) => matchesObject(received[index], item));
    return Object.entries(expected).every(([key, item]) => (key in received) && matchesObject(Reflect.get(received, key), item));
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/nodes/identity.js
  var ALIAS = Symbol.for("yaml.alias");
  var DOC = Symbol.for("yaml.document");
  var MAP = Symbol.for("yaml.map");
  var PAIR = Symbol.for("yaml.pair");
  var SCALAR = Symbol.for("yaml.scalar");
  var SEQ = Symbol.for("yaml.seq");
  var NODE_TYPE = Symbol.for("yaml.node.type");
  var isAlias = (node) => !!node && typeof node === "object" && node[NODE_TYPE] === ALIAS;
  var isDocument = (node) => !!node && typeof node === "object" && node[NODE_TYPE] === DOC;
  var isMap2 = (node) => !!node && typeof node === "object" && node[NODE_TYPE] === MAP;
  var isPair = (node) => !!node && typeof node === "object" && node[NODE_TYPE] === PAIR;
  var isScalar = (node) => !!node && typeof node === "object" && node[NODE_TYPE] === SCALAR;
  var isSeq = (node) => !!node && typeof node === "object" && node[NODE_TYPE] === SEQ;
  function isCollection(node) {
    if (node && typeof node === "object")
      switch (node[NODE_TYPE]) {
        case MAP:
        case SEQ:
          return true;
      }
    return false;
  }
  function isNode(node) {
    if (node && typeof node === "object")
      switch (node[NODE_TYPE]) {
        case ALIAS:
        case MAP:
        case SCALAR:
        case SEQ:
          return true;
      }
    return false;
  }
  var hasAnchor = (node) => (isScalar(node) || isCollection(node)) && !!node.anchor;

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/visit.js
  var BREAK = Symbol("break visit");
  var SKIP = Symbol("skip children");
  var REMOVE = Symbol("remove node");
  function visit(node, visitor) {
    const visitor_ = initVisitor(visitor);
    if (isDocument(node)) {
      const cd = visit_(null, node.contents, visitor_, Object.freeze([node]));
      if (cd === REMOVE)
        node.contents = null;
    } else
      visit_(null, node, visitor_, Object.freeze([]));
  }
  visit.BREAK = BREAK;
  visit.SKIP = SKIP;
  visit.REMOVE = REMOVE;
  function visit_(key, node, visitor, path) {
    const ctrl = callVisitor(key, node, visitor, path);
    if (isNode(ctrl) || isPair(ctrl)) {
      replaceNode(key, path, ctrl);
      return visit_(key, ctrl, visitor, path);
    }
    if (typeof ctrl !== "symbol") {
      if (isCollection(node)) {
        path = Object.freeze(path.concat(node));
        for (let i = 0;i < node.items.length; ++i) {
          const ci = visit_(i, node.items[i], visitor, path);
          if (typeof ci === "number")
            i = ci - 1;
          else if (ci === BREAK)
            return BREAK;
          else if (ci === REMOVE) {
            node.items.splice(i, 1);
            i -= 1;
          }
        }
      } else if (isPair(node)) {
        path = Object.freeze(path.concat(node));
        const ck = visit_("key", node.key, visitor, path);
        if (ck === BREAK)
          return BREAK;
        else if (ck === REMOVE)
          node.key = null;
        const cv = visit_("value", node.value, visitor, path);
        if (cv === BREAK)
          return BREAK;
        else if (cv === REMOVE)
          node.value = null;
      }
    }
    return ctrl;
  }
  async function visitAsync(node, visitor) {
    const visitor_ = initVisitor(visitor);
    if (isDocument(node)) {
      const cd = await visitAsync_(null, node.contents, visitor_, Object.freeze([node]));
      if (cd === REMOVE)
        node.contents = null;
    } else
      await visitAsync_(null, node, visitor_, Object.freeze([]));
  }
  visitAsync.BREAK = BREAK;
  visitAsync.SKIP = SKIP;
  visitAsync.REMOVE = REMOVE;
  async function visitAsync_(key, node, visitor, path) {
    const ctrl = await callVisitor(key, node, visitor, path);
    if (isNode(ctrl) || isPair(ctrl)) {
      replaceNode(key, path, ctrl);
      return visitAsync_(key, ctrl, visitor, path);
    }
    if (typeof ctrl !== "symbol") {
      if (isCollection(node)) {
        path = Object.freeze(path.concat(node));
        for (let i = 0;i < node.items.length; ++i) {
          const ci = await visitAsync_(i, node.items[i], visitor, path);
          if (typeof ci === "number")
            i = ci - 1;
          else if (ci === BREAK)
            return BREAK;
          else if (ci === REMOVE) {
            node.items.splice(i, 1);
            i -= 1;
          }
        }
      } else if (isPair(node)) {
        path = Object.freeze(path.concat(node));
        const ck = await visitAsync_("key", node.key, visitor, path);
        if (ck === BREAK)
          return BREAK;
        else if (ck === REMOVE)
          node.key = null;
        const cv = await visitAsync_("value", node.value, visitor, path);
        if (cv === BREAK)
          return BREAK;
        else if (cv === REMOVE)
          node.value = null;
      }
    }
    return ctrl;
  }
  function initVisitor(visitor) {
    if (typeof visitor === "object" && (visitor.Collection || visitor.Node || visitor.Value)) {
      return Object.assign({
        Alias: visitor.Node,
        Map: visitor.Node,
        Scalar: visitor.Node,
        Seq: visitor.Node
      }, visitor.Value && {
        Map: visitor.Value,
        Scalar: visitor.Value,
        Seq: visitor.Value
      }, visitor.Collection && {
        Map: visitor.Collection,
        Seq: visitor.Collection
      }, visitor);
    }
    return visitor;
  }
  function callVisitor(key, node, visitor, path) {
    if (typeof visitor === "function")
      return visitor(key, node, path);
    if (isMap2(node))
      return visitor.Map?.(key, node, path);
    if (isSeq(node))
      return visitor.Seq?.(key, node, path);
    if (isPair(node))
      return visitor.Pair?.(key, node, path);
    if (isScalar(node))
      return visitor.Scalar?.(key, node, path);
    if (isAlias(node))
      return visitor.Alias?.(key, node, path);
    return;
  }
  function replaceNode(key, path, node) {
    const parent = path[path.length - 1];
    if (isCollection(parent)) {
      parent.items[key] = node;
    } else if (isPair(parent)) {
      if (key === "key")
        parent.key = node;
      else
        parent.value = node;
    } else if (isDocument(parent)) {
      parent.contents = node;
    } else {
      const pt = isAlias(parent) ? "alias" : "scalar";
      throw new Error(`Cannot replace node with ${pt} parent`);
    }
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/doc/directives.js
  var escapeChars = {
    "!": "%21",
    ",": "%2C",
    "[": "%5B",
    "]": "%5D",
    "{": "%7B",
    "}": "%7D"
  };
  var escapeTagName = (tn) => tn.replace(/[!,[\]{}]/g, (ch) => escapeChars[ch]);

  class Directives {
    constructor(yaml, tags) {
      this.docStart = null;
      this.docEnd = false;
      this.yaml = Object.assign({}, Directives.defaultYaml, yaml);
      this.tags = Object.assign({}, Directives.defaultTags, tags);
    }
    clone() {
      const copy = new Directives(this.yaml, this.tags);
      copy.docStart = this.docStart;
      return copy;
    }
    atDocument() {
      const res = new Directives(this.yaml, this.tags);
      switch (this.yaml.version) {
        case "1.1":
          this.atNextDocument = true;
          break;
        case "1.2":
          this.atNextDocument = false;
          this.yaml = {
            explicit: Directives.defaultYaml.explicit,
            version: "1.2"
          };
          this.tags = Object.assign({}, Directives.defaultTags);
          break;
      }
      return res;
    }
    add(line, onError) {
      if (this.atNextDocument) {
        this.yaml = { explicit: Directives.defaultYaml.explicit, version: "1.1" };
        this.tags = Object.assign({}, Directives.defaultTags);
        this.atNextDocument = false;
      }
      const parts = line.trim().split(/[ \t]+/);
      const name = parts.shift();
      switch (name) {
        case "%TAG": {
          if (parts.length !== 2) {
            onError(0, "%TAG directive should contain exactly two parts");
            if (parts.length < 2)
              return false;
          }
          const [handle, prefix] = parts;
          this.tags[handle] = prefix;
          return true;
        }
        case "%YAML": {
          this.yaml.explicit = true;
          if (parts.length !== 1) {
            onError(0, "%YAML directive should contain exactly one part");
            return false;
          }
          const [version] = parts;
          if (version === "1.1" || version === "1.2") {
            this.yaml.version = version;
            return true;
          } else {
            const isValid = /^\d+\.\d+$/.test(version);
            onError(6, `Unsupported YAML version ${version}`, isValid);
            return false;
          }
        }
        default:
          onError(0, `Unknown directive ${name}`, true);
          return false;
      }
    }
    tagName(source, onError) {
      if (source === "!")
        return "!";
      if (source[0] !== "!") {
        onError(`Not a valid tag: ${source}`);
        return null;
      }
      if (source[1] === "<") {
        const verbatim = source.slice(2, -1);
        if (verbatim === "!" || verbatim === "!!") {
          onError(`Verbatim tags aren't resolved, so ${source} is invalid.`);
          return null;
        }
        if (source[source.length - 1] !== ">")
          onError("Verbatim tags must end with a >");
        return verbatim;
      }
      const [, handle, suffix] = source.match(/^(.*!)([^!]*)$/s);
      if (!suffix)
        onError(`The ${source} tag has no suffix`);
      const prefix = this.tags[handle];
      if (prefix) {
        try {
          return prefix + decodeURIComponent(suffix);
        } catch (error) {
          onError(String(error));
          return null;
        }
      }
      if (handle === "!")
        return source;
      onError(`Could not resolve tag: ${source}`);
      return null;
    }
    tagString(tag) {
      for (const [handle, prefix] of Object.entries(this.tags)) {
        if (tag.startsWith(prefix))
          return handle + escapeTagName(tag.substring(prefix.length));
      }
      return tag[0] === "!" ? tag : `!<${tag}>`;
    }
    toString(doc) {
      const lines = this.yaml.explicit ? [`%YAML ${this.yaml.version || "1.2"}`] : [];
      const tagEntries = Object.entries(this.tags);
      let tagNames;
      if (doc && tagEntries.length > 0 && isNode(doc.contents)) {
        const tags = {};
        visit(doc.contents, (_key, node) => {
          if (isNode(node) && node.tag)
            tags[node.tag] = true;
        });
        tagNames = Object.keys(tags);
      } else
        tagNames = [];
      for (const [handle, prefix] of tagEntries) {
        if (handle === "!!" && prefix === "tag:yaml.org,2002:")
          continue;
        if (!doc || tagNames.some((tn) => tn.startsWith(prefix)))
          lines.push(`%TAG ${handle} ${prefix}`);
      }
      return lines.join(`
`);
    }
  }
  Directives.defaultYaml = { explicit: false, version: "1.2" };
  Directives.defaultTags = { "!!": "tag:yaml.org,2002:" };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/doc/anchors.js
  function anchorIsValid(anchor) {
    if (/[\x00-\x19\s,[\]{}]/.test(anchor)) {
      const sa = JSON.stringify(anchor);
      const msg = `Anchor must not contain whitespace or control characters: ${sa}`;
      throw new Error(msg);
    }
    return true;
  }
  function anchorNames(root) {
    const anchors = new Set;
    visit(root, {
      Value(_key, node) {
        if (node.anchor)
          anchors.add(node.anchor);
      }
    });
    return anchors;
  }
  function findNewAnchor(prefix, exclude) {
    for (let i = 1;; ++i) {
      const name = `${prefix}${i}`;
      if (!exclude.has(name))
        return name;
    }
  }
  function createNodeAnchors(doc, prefix) {
    const aliasObjects = [];
    const sourceObjects = new Map;
    let prevAnchors = null;
    return {
      onAnchor: (source) => {
        aliasObjects.push(source);
        prevAnchors ?? (prevAnchors = anchorNames(doc));
        const anchor = findNewAnchor(prefix, prevAnchors);
        prevAnchors.add(anchor);
        return anchor;
      },
      setAnchors: () => {
        for (const source of aliasObjects) {
          const ref = sourceObjects.get(source);
          if (typeof ref === "object" && ref.anchor && (isScalar(ref.node) || isCollection(ref.node))) {
            ref.node.anchor = ref.anchor;
          } else {
            const error = new Error("Failed to resolve repeated object (this should not happen)");
            error.source = source;
            throw error;
          }
        }
      },
      sourceObjects
    };
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/doc/applyReviver.js
  function applyReviver(reviver, obj, key, val) {
    if (val && typeof val === "object") {
      if (Array.isArray(val)) {
        for (let i = 0, len = val.length;i < len; ++i) {
          const v0 = val[i];
          const v1 = applyReviver(reviver, val, String(i), v0);
          if (v1 === undefined)
            delete val[i];
          else if (v1 !== v0)
            val[i] = v1;
        }
      } else if (val instanceof Map) {
        for (const k of Array.from(val.keys())) {
          const v0 = val.get(k);
          const v1 = applyReviver(reviver, val, k, v0);
          if (v1 === undefined)
            val.delete(k);
          else if (v1 !== v0)
            val.set(k, v1);
        }
      } else if (val instanceof Set) {
        for (const v0 of Array.from(val)) {
          const v1 = applyReviver(reviver, val, v0, v0);
          if (v1 === undefined)
            val.delete(v0);
          else if (v1 !== v0) {
            val.delete(v0);
            val.add(v1);
          }
        }
      } else {
        for (const [k, v0] of Object.entries(val)) {
          const v1 = applyReviver(reviver, val, k, v0);
          if (v1 === undefined)
            delete val[k];
          else if (v1 !== v0)
            val[k] = v1;
        }
      }
    }
    return reviver.call(obj, key, val);
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/nodes/toJS.js
  function toJS(value, arg, ctx) {
    if (Array.isArray(value))
      return value.map((v, i) => toJS(v, String(i), ctx));
    if (value && typeof value.toJSON === "function") {
      if (!ctx || !hasAnchor(value))
        return value.toJSON(arg, ctx);
      const data = { aliasCount: 0, count: 1, res: undefined };
      ctx.anchors.set(value, data);
      ctx.onCreate = (res) => {
        data.res = res;
        delete ctx.onCreate;
      };
      const res = value.toJSON(arg, ctx);
      if (ctx.onCreate)
        ctx.onCreate(res);
      return res;
    }
    if (typeof value === "bigint" && !ctx?.keep)
      return Number(value);
    return value;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/nodes/Node.js
  class NodeBase {
    constructor(type) {
      Object.defineProperty(this, NODE_TYPE, { value: type });
    }
    clone() {
      const copy = Object.create(Object.getPrototypeOf(this), Object.getOwnPropertyDescriptors(this));
      if (this.range)
        copy.range = this.range.slice();
      return copy;
    }
    toJS(doc, { mapAsMap, maxAliasCount, onAnchor, reviver } = {}) {
      if (!isDocument(doc))
        throw new TypeError("A document argument is required");
      const ctx = {
        anchors: new Map,
        doc,
        keep: true,
        mapAsMap: mapAsMap === true,
        mapKeyWarned: false,
        maxAliasCount: typeof maxAliasCount === "number" ? maxAliasCount : 100
      };
      const res = toJS(this, "", ctx);
      if (typeof onAnchor === "function")
        for (const { count, res } of ctx.anchors.values())
          onAnchor(res, count);
      return typeof reviver === "function" ? applyReviver(reviver, { "": res }, "", res) : res;
    }
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/nodes/Alias.js
  class Alias extends NodeBase {
    constructor(source) {
      super(ALIAS);
      this.source = source;
      Object.defineProperty(this, "tag", {
        set() {
          throw new Error("Alias nodes cannot have tags");
        }
      });
    }
    resolve(doc, ctx) {
      if (ctx?.maxAliasCount === 0)
        throw new ReferenceError("Alias resolution is disabled");
      let nodes;
      if (ctx?.aliasResolveCache) {
        nodes = ctx.aliasResolveCache;
      } else {
        nodes = [];
        visit(doc, {
          Node: (_key, node) => {
            if (isAlias(node) || hasAnchor(node))
              nodes.push(node);
          }
        });
        if (ctx)
          ctx.aliasResolveCache = nodes;
      }
      let found = undefined;
      for (const node of nodes) {
        if (node === this)
          break;
        if (node.anchor === this.source)
          found = node;
      }
      return found;
    }
    toJSON(_arg, ctx) {
      if (!ctx)
        return { source: this.source };
      const { anchors, doc, maxAliasCount } = ctx;
      const source = this.resolve(doc, ctx);
      if (!source) {
        const msg = `Unresolved alias (the anchor must be set before the alias): ${this.source}`;
        throw new ReferenceError(msg);
      }
      let data = anchors.get(source);
      if (!data) {
        toJS(source, null, ctx);
        data = anchors.get(source);
      }
      if (data?.res === undefined) {
        const msg = "This should not happen: Alias anchor was not resolved?";
        throw new ReferenceError(msg);
      }
      if (maxAliasCount >= 0) {
        data.count += 1;
        if (data.aliasCount === 0)
          data.aliasCount = getAliasCount(doc, source, anchors);
        if (data.count * data.aliasCount > maxAliasCount) {
          const msg = "Excessive alias count indicates a resource exhaustion attack";
          throw new ReferenceError(msg);
        }
      }
      return data.res;
    }
    toString(ctx, _onComment, _onChompKeep) {
      const src = `*${this.source}`;
      if (ctx) {
        anchorIsValid(this.source);
        if (ctx.options.verifyAliasOrder && !ctx.anchors.has(this.source)) {
          const msg = `Unresolved alias (the anchor must be set before the alias): ${this.source}`;
          throw new Error(msg);
        }
        if (ctx.implicitKey)
          return `${src} `;
      }
      return src;
    }
  }
  function getAliasCount(doc, node, anchors) {
    if (isAlias(node)) {
      const source = node.resolve(doc);
      const anchor = anchors && source && anchors.get(source);
      return anchor ? anchor.count * anchor.aliasCount : 0;
    } else if (isCollection(node)) {
      let count = 0;
      for (const item of node.items) {
        const c = getAliasCount(doc, item, anchors);
        if (c > count)
          count = c;
      }
      return count;
    } else if (isPair(node)) {
      const kc = getAliasCount(doc, node.key, anchors);
      const vc = getAliasCount(doc, node.value, anchors);
      return Math.max(kc, vc);
    }
    return 1;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/nodes/Scalar.js
  var isScalarValue = (value) => !value || typeof value !== "function" && typeof value !== "object";

  class Scalar extends NodeBase {
    constructor(value) {
      super(SCALAR);
      this.value = value;
    }
    toJSON(arg, ctx) {
      return ctx?.keep ? this.value : toJS(this.value, arg, ctx);
    }
    toString() {
      return String(this.value);
    }
  }
  Scalar.BLOCK_FOLDED = "BLOCK_FOLDED";
  Scalar.BLOCK_LITERAL = "BLOCK_LITERAL";
  Scalar.PLAIN = "PLAIN";
  Scalar.QUOTE_DOUBLE = "QUOTE_DOUBLE";
  Scalar.QUOTE_SINGLE = "QUOTE_SINGLE";

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/doc/createNode.js
  var defaultTagPrefix = "tag:yaml.org,2002:";
  function findTagObject(value, tagName, tags) {
    if (tagName) {
      const match = tags.filter((t) => t.tag === tagName);
      const tagObj = match.find((t) => !t.format) ?? match[0];
      if (!tagObj)
        throw new Error(`Tag ${tagName} not found`);
      return tagObj;
    }
    return tags.find((t) => t.identify?.(value) && !t.format);
  }
  function createNode(value, tagName, ctx) {
    if (isDocument(value))
      value = value.contents;
    if (isNode(value))
      return value;
    if (isPair(value)) {
      const map = ctx.schema[MAP].createNode?.(ctx.schema, null, ctx);
      map.items.push(value);
      return map;
    }
    if (value instanceof String || value instanceof Number || value instanceof Boolean || typeof BigInt !== "undefined" && value instanceof BigInt) {
      value = value.valueOf();
    }
    const { aliasDuplicateObjects, onAnchor, onTagObj, schema, sourceObjects } = ctx;
    let ref = undefined;
    if (aliasDuplicateObjects && value && typeof value === "object") {
      ref = sourceObjects.get(value);
      if (ref) {
        ref.anchor ?? (ref.anchor = onAnchor(value));
        return new Alias(ref.anchor);
      } else {
        ref = { anchor: null, node: null };
        sourceObjects.set(value, ref);
      }
    }
    if (tagName?.startsWith("!!"))
      tagName = defaultTagPrefix + tagName.slice(2);
    let tagObj = findTagObject(value, tagName, schema.tags);
    if (!tagObj) {
      if (value && typeof value.toJSON === "function") {
        value = value.toJSON();
      }
      if (!value || typeof value !== "object") {
        const node = new Scalar(value);
        if (ref)
          ref.node = node;
        return node;
      }
      tagObj = value instanceof Map ? schema[MAP] : (Symbol.iterator in Object(value)) ? schema[SEQ] : schema[MAP];
    }
    if (onTagObj) {
      onTagObj(tagObj);
      delete ctx.onTagObj;
    }
    const node = tagObj?.createNode ? tagObj.createNode(ctx.schema, value, ctx) : typeof tagObj?.nodeClass?.from === "function" ? tagObj.nodeClass.from(ctx.schema, value, ctx) : new Scalar(value);
    if (tagName)
      node.tag = tagName;
    else if (!tagObj.default)
      node.tag = tagObj.tag;
    if (ref)
      ref.node = node;
    return node;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/nodes/Collection.js
  function collectionFromPath(schema, path, value) {
    let v = value;
    for (let i = path.length - 1;i >= 0; --i) {
      const k = path[i];
      if (typeof k === "number" && Number.isInteger(k) && k >= 0) {
        const a = [];
        a[k] = v;
        v = a;
      } else {
        v = new Map([[k, v]]);
      }
    }
    return createNode(v, undefined, {
      aliasDuplicateObjects: false,
      keepUndefined: false,
      onAnchor: () => {
        throw new Error("This should not happen, please report a bug.");
      },
      schema,
      sourceObjects: new Map
    });
  }
  var isEmptyPath = (path) => path == null || typeof path === "object" && !!path[Symbol.iterator]().next().done;

  class Collection extends NodeBase {
    constructor(type, schema) {
      super(type);
      Object.defineProperty(this, "schema", {
        value: schema,
        configurable: true,
        enumerable: false,
        writable: true
      });
    }
    clone(schema) {
      const copy = Object.create(Object.getPrototypeOf(this), Object.getOwnPropertyDescriptors(this));
      if (schema)
        copy.schema = schema;
      copy.items = copy.items.map((it) => isNode(it) || isPair(it) ? it.clone(schema) : it);
      if (this.range)
        copy.range = this.range.slice();
      return copy;
    }
    addIn(path, value) {
      if (isEmptyPath(path))
        this.add(value);
      else {
        const [key, ...rest] = path;
        const node = this.get(key, true);
        if (isCollection(node))
          node.addIn(rest, value);
        else if (node === undefined && this.schema)
          this.set(key, collectionFromPath(this.schema, rest, value));
        else
          throw new Error(`Expected YAML collection at ${key}. Remaining path: ${rest}`);
      }
    }
    deleteIn(path) {
      const [key, ...rest] = path;
      if (rest.length === 0)
        return this.delete(key);
      const node = this.get(key, true);
      if (isCollection(node))
        return node.deleteIn(rest);
      else
        throw new Error(`Expected YAML collection at ${key}. Remaining path: ${rest}`);
    }
    getIn(path, keepScalar) {
      const [key, ...rest] = path;
      const node = this.get(key, true);
      if (rest.length === 0)
        return !keepScalar && isScalar(node) ? node.value : node;
      else
        return isCollection(node) ? node.getIn(rest, keepScalar) : undefined;
    }
    hasAllNullValues(allowScalar) {
      return this.items.every((node) => {
        if (!isPair(node))
          return false;
        const n = node.value;
        return n == null || allowScalar && isScalar(n) && n.value == null && !n.commentBefore && !n.comment && !n.tag;
      });
    }
    hasIn(path) {
      const [key, ...rest] = path;
      if (rest.length === 0)
        return this.has(key);
      const node = this.get(key, true);
      return isCollection(node) ? node.hasIn(rest) : false;
    }
    setIn(path, value) {
      const [key, ...rest] = path;
      if (rest.length === 0) {
        this.set(key, value);
      } else {
        const node = this.get(key, true);
        if (isCollection(node))
          node.setIn(rest, value);
        else if (node === undefined && this.schema)
          this.set(key, collectionFromPath(this.schema, rest, value));
        else
          throw new Error(`Expected YAML collection at ${key}. Remaining path: ${rest}`);
      }
    }
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/stringify/stringifyComment.js
  var stringifyComment = (str) => str.replace(/^(?!$)(?: $)?/gm, "#");
  function indentComment(comment, indent) {
    if (/^\n+$/.test(comment))
      return comment.substring(1);
    return indent ? comment.replace(/^(?! *$)/gm, indent) : comment;
  }
  var lineComment = (str, indent, comment) => str.endsWith(`
`) ? indentComment(comment, indent) : comment.includes(`
`) ? `
` + indentComment(comment, indent) : (str.endsWith(" ") ? "" : " ") + comment;

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/stringify/foldFlowLines.js
  var FOLD_FLOW = "flow";
  var FOLD_BLOCK = "block";
  var FOLD_QUOTED = "quoted";
  function foldFlowLines(text, indent, mode = "flow", { indentAtStart, lineWidth = 80, minContentWidth = 20, onFold, onOverflow } = {}) {
    if (!lineWidth || lineWidth < 0)
      return text;
    if (lineWidth < minContentWidth)
      minContentWidth = 0;
    const endStep = Math.max(1 + minContentWidth, 1 + lineWidth - indent.length);
    if (text.length <= endStep)
      return text;
    const folds = [];
    const escapedFolds = {};
    let end = lineWidth - indent.length;
    if (typeof indentAtStart === "number") {
      if (indentAtStart > lineWidth - Math.max(2, minContentWidth))
        folds.push(0);
      else
        end = lineWidth - indentAtStart;
    }
    let split = undefined;
    let prev = undefined;
    let overflow = false;
    let i = -1;
    let escStart = -1;
    let escEnd = -1;
    if (mode === FOLD_BLOCK) {
      i = consumeMoreIndentedLines(text, i, indent.length);
      if (i !== -1)
        end = i + endStep;
    }
    for (let ch;ch = text[i += 1]; ) {
      if (mode === FOLD_QUOTED && ch === "\\") {
        escStart = i;
        switch (text[i + 1]) {
          case "x":
            i += 3;
            break;
          case "u":
            i += 5;
            break;
          case "U":
            i += 9;
            break;
          default:
            i += 1;
        }
        escEnd = i;
      }
      if (ch === `
`) {
        if (mode === FOLD_BLOCK)
          i = consumeMoreIndentedLines(text, i, indent.length);
        end = i + indent.length + endStep;
        split = undefined;
      } else {
        if (ch === " " && prev && prev !== " " && prev !== `
` && prev !== "\t") {
          const next = text[i + 1];
          if (next && next !== " " && next !== `
` && next !== "\t")
            split = i;
        }
        if (i >= end) {
          if (split) {
            folds.push(split);
            end = split + endStep;
            split = undefined;
          } else if (mode === FOLD_QUOTED) {
            while (prev === " " || prev === "\t") {
              prev = ch;
              ch = text[i += 1];
              overflow = true;
            }
            const j = i > escEnd + 1 ? i - 2 : escStart - 1;
            if (escapedFolds[j])
              return text;
            folds.push(j);
            escapedFolds[j] = true;
            end = j + endStep;
            split = undefined;
          } else {
            overflow = true;
          }
        }
      }
      prev = ch;
    }
    if (overflow && onOverflow)
      onOverflow();
    if (folds.length === 0)
      return text;
    if (onFold)
      onFold();
    let res = text.slice(0, folds[0]);
    for (let i = 0;i < folds.length; ++i) {
      const fold = folds[i];
      const end = folds[i + 1] || text.length;
      if (fold === 0)
        res = `
${indent}${text.slice(0, end)}`;
      else {
        if (mode === FOLD_QUOTED && escapedFolds[fold])
          res += `${text[fold]}\\`;
        res += `
${indent}${text.slice(fold + 1, end)}`;
      }
    }
    return res;
  }
  function consumeMoreIndentedLines(text, i, indent) {
    let end = i;
    let start = i + 1;
    let ch = text[start];
    while (ch === " " || ch === "\t") {
      if (i < start + indent) {
        ch = text[++i];
      } else {
        do {
          ch = text[++i];
        } while (ch && ch !== `
`);
        end = i;
        start = i + 1;
        ch = text[start];
      }
    }
    return end;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/stringify/stringifyString.js
  var getFoldOptions = (ctx, isBlock) => ({
    indentAtStart: isBlock ? ctx.indent.length : ctx.indentAtStart,
    lineWidth: ctx.options.lineWidth,
    minContentWidth: ctx.options.minContentWidth
  });
  var containsDocumentMarker = (str) => /^(%|---|\.\.\.)/m.test(str);
  function lineLengthOverLimit(str, lineWidth, indentLength) {
    if (!lineWidth || lineWidth < 0)
      return false;
    const limit = lineWidth - indentLength;
    const strLen = str.length;
    if (strLen <= limit)
      return false;
    for (let i = 0, start = 0;i < strLen; ++i) {
      if (str[i] === `
`) {
        if (i - start > limit)
          return true;
        start = i + 1;
        if (strLen - start <= limit)
          return false;
      }
    }
    return true;
  }
  function doubleQuotedString(value, ctx) {
    const json = JSON.stringify(value);
    if (ctx.options.doubleQuotedAsJSON)
      return json;
    const { implicitKey } = ctx;
    const minMultiLineLength = ctx.options.doubleQuotedMinMultiLineLength;
    const indent = ctx.indent || (containsDocumentMarker(value) ? "  " : "");
    let str = "";
    let start = 0;
    for (let i = 0, ch = json[i];ch; ch = json[++i]) {
      if (ch === " " && json[i + 1] === "\\" && json[i + 2] === "n") {
        str += json.slice(start, i) + "\\ ";
        i += 1;
        start = i;
        ch = "\\";
      }
      if (ch === "\\")
        switch (json[i + 1]) {
          case "u":
            {
              str += json.slice(start, i);
              const code = json.substr(i + 2, 4);
              switch (code) {
                case "0000":
                  str += "\\0";
                  break;
                case "0007":
                  str += "\\a";
                  break;
                case "000b":
                  str += "\\v";
                  break;
                case "001b":
                  str += "\\e";
                  break;
                case "0085":
                  str += "\\N";
                  break;
                case "00a0":
                  str += "\\_";
                  break;
                case "2028":
                  str += "\\L";
                  break;
                case "2029":
                  str += "\\P";
                  break;
                default:
                  if (code.substr(0, 2) === "00")
                    str += "\\x" + code.substr(2);
                  else
                    str += json.substr(i, 6);
              }
              i += 5;
              start = i + 1;
            }
            break;
          case "n":
            if (implicitKey || json[i + 2] === '"' || json.length < minMultiLineLength) {
              i += 1;
            } else {
              str += json.slice(start, i) + `

`;
              while (json[i + 2] === "\\" && json[i + 3] === "n" && json[i + 4] !== '"') {
                str += `
`;
                i += 2;
              }
              str += indent;
              if (json[i + 2] === " ")
                str += "\\";
              i += 1;
              start = i + 1;
            }
            break;
          default:
            i += 1;
        }
    }
    str = start ? str + json.slice(start) : json;
    return implicitKey ? str : foldFlowLines(str, indent, FOLD_QUOTED, getFoldOptions(ctx, false));
  }
  function singleQuotedString(value, ctx) {
    if (ctx.options.singleQuote === false || ctx.implicitKey && value.includes(`
`) || /[ \t]\n|\n[ \t]/.test(value))
      return doubleQuotedString(value, ctx);
    const indent = ctx.indent || (containsDocumentMarker(value) ? "  " : "");
    const res = "'" + value.replace(/'/g, "''").replace(/\n+/g, `$&
${indent}`) + "'";
    return ctx.implicitKey ? res : foldFlowLines(res, indent, FOLD_FLOW, getFoldOptions(ctx, false));
  }
  function quotedString(value, ctx) {
    const { singleQuote } = ctx.options;
    let qs;
    if (singleQuote === false)
      qs = doubleQuotedString;
    else {
      const hasDouble = value.includes('"');
      const hasSingle = value.includes("'");
      if (hasDouble && !hasSingle)
        qs = singleQuotedString;
      else if (hasSingle && !hasDouble)
        qs = doubleQuotedString;
      else
        qs = singleQuote ? singleQuotedString : doubleQuotedString;
    }
    return qs(value, ctx);
  }
  var blockEndNewlines;
  try {
    blockEndNewlines = new RegExp(`(^|(?<!
))
+(?!
|$)`, "g");
  } catch {
    blockEndNewlines = /\n+(?!\n|$)/g;
  }
  function blockString({ comment, type, value }, ctx, onComment, onChompKeep) {
    const { blockQuote, commentString, lineWidth } = ctx.options;
    if (!blockQuote || /\n[\t ]+$/.test(value)) {
      return quotedString(value, ctx);
    }
    const indent = ctx.indent || (ctx.forceBlockIndent || containsDocumentMarker(value) ? "  " : "");
    const literal = blockQuote === "literal" ? true : blockQuote === "folded" || type === Scalar.BLOCK_FOLDED ? false : type === Scalar.BLOCK_LITERAL ? true : !lineLengthOverLimit(value, lineWidth, indent.length);
    if (!value)
      return literal ? `|
` : `>
`;
    let chomp;
    let endStart;
    for (endStart = value.length;endStart > 0; --endStart) {
      const ch = value[endStart - 1];
      if (ch !== `
` && ch !== "\t" && ch !== " ")
        break;
    }
    let end = value.substring(endStart);
    const endNlPos = end.indexOf(`
`);
    if (endNlPos === -1) {
      chomp = "-";
    } else if (value === end || endNlPos !== end.length - 1) {
      chomp = "+";
      if (onChompKeep)
        onChompKeep();
    } else {
      chomp = "";
    }
    if (end) {
      value = value.slice(0, -end.length);
      if (end[end.length - 1] === `
`)
        end = end.slice(0, -1);
      end = end.replace(blockEndNewlines, `$&${indent}`);
    }
    let startWithSpace = false;
    let startEnd;
    let startNlPos = -1;
    for (startEnd = 0;startEnd < value.length; ++startEnd) {
      const ch = value[startEnd];
      if (ch === " ")
        startWithSpace = true;
      else if (ch === `
`)
        startNlPos = startEnd;
      else
        break;
    }
    let start = value.substring(0, startNlPos < startEnd ? startNlPos + 1 : startEnd);
    if (start) {
      value = value.substring(start.length);
      start = start.replace(/\n+/g, `$&${indent}`);
    }
    const indentSize = indent ? "2" : "1";
    let header = (startWithSpace ? indentSize : "") + chomp;
    if (comment) {
      header += " " + commentString(comment.replace(/ ?[\r\n]+/g, " "));
      if (onComment)
        onComment();
    }
    if (!literal) {
      const foldedValue = value.replace(/\n+/g, `
$&`).replace(/(?:^|\n)([\t ].*)(?:([\n\t ]*)\n(?![\n\t ]))?/g, "$1$2").replace(/\n+/g, `$&${indent}`);
      let literalFallback = false;
      const foldOptions = getFoldOptions(ctx, true);
      if (blockQuote !== "folded" && type !== Scalar.BLOCK_FOLDED) {
        foldOptions.onOverflow = () => {
          literalFallback = true;
        };
      }
      const body = foldFlowLines(`${start}${foldedValue}${end}`, indent, FOLD_BLOCK, foldOptions);
      if (!literalFallback)
        return `>${header}
${indent}${body}`;
    }
    value = value.replace(/\n+/g, `$&${indent}`);
    return `|${header}
${indent}${start}${value}${end}`;
  }
  function plainString(item, ctx, onComment, onChompKeep) {
    const { type, value } = item;
    const { actualString, implicitKey, indent, indentStep, inFlow } = ctx;
    if (implicitKey && value.includes(`
`) || inFlow && /[[\]{},]/.test(value)) {
      return quotedString(value, ctx);
    }
    if (/^[\n\t ,[\]{}#&*!|>'"%@`]|^[?-]$|^[?-][ \t]|[\n:][ \t]|[ \t]\n|[\n\t ]#|[\n\t :]$/.test(value)) {
      return implicitKey || inFlow || !value.includes(`
`) ? quotedString(value, ctx) : blockString(item, ctx, onComment, onChompKeep);
    }
    if (!implicitKey && !inFlow && type !== Scalar.PLAIN && value.includes(`
`)) {
      return blockString(item, ctx, onComment, onChompKeep);
    }
    if (containsDocumentMarker(value)) {
      if (indent === "") {
        ctx.forceBlockIndent = true;
        return blockString(item, ctx, onComment, onChompKeep);
      } else if (implicitKey && indent === indentStep) {
        return quotedString(value, ctx);
      }
    }
    const str = value.replace(/\n+/g, `$&
${indent}`);
    if (actualString) {
      const test = (tag) => tag.default && tag.tag !== "tag:yaml.org,2002:str" && tag.test?.test(str);
      const { compat, tags } = ctx.doc.schema;
      if (tags.some(test) || compat?.some(test))
        return quotedString(value, ctx);
    }
    return implicitKey ? str : foldFlowLines(str, indent, FOLD_FLOW, getFoldOptions(ctx, false));
  }
  function stringifyString(item, ctx, onComment, onChompKeep) {
    const { implicitKey, inFlow } = ctx;
    const ss = typeof item.value === "string" ? item : Object.assign({}, item, { value: String(item.value) });
    let { type } = item;
    if (type !== Scalar.QUOTE_DOUBLE) {
      if (/[\x00-\x08\x0b-\x1f\x7f-\x9f\u{D800}-\u{DFFF}]/u.test(ss.value))
        type = Scalar.QUOTE_DOUBLE;
    }
    const _stringify = (_type) => {
      switch (_type) {
        case Scalar.BLOCK_FOLDED:
        case Scalar.BLOCK_LITERAL:
          return implicitKey || inFlow ? quotedString(ss.value, ctx) : blockString(ss, ctx, onComment, onChompKeep);
        case Scalar.QUOTE_DOUBLE:
          return doubleQuotedString(ss.value, ctx);
        case Scalar.QUOTE_SINGLE:
          return singleQuotedString(ss.value, ctx);
        case Scalar.PLAIN:
          return plainString(ss, ctx, onComment, onChompKeep);
        default:
          return null;
      }
    };
    let res = _stringify(type);
    if (res === null) {
      const { defaultKeyType, defaultStringType } = ctx.options;
      const t = implicitKey && defaultKeyType || defaultStringType;
      res = _stringify(t);
      if (res === null)
        throw new Error(`Unsupported default string type ${t}`);
    }
    return res;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/stringify/stringify.js
  function createStringifyContext(doc, options) {
    const opt = Object.assign({
      blockQuote: true,
      commentString: stringifyComment,
      defaultKeyType: null,
      defaultStringType: "PLAIN",
      directives: null,
      doubleQuotedAsJSON: false,
      doubleQuotedMinMultiLineLength: 40,
      falseStr: "false",
      flowCollectionPadding: true,
      indentSeq: true,
      lineWidth: 80,
      minContentWidth: 20,
      nullStr: "null",
      simpleKeys: false,
      singleQuote: null,
      trailingComma: false,
      trueStr: "true",
      verifyAliasOrder: true
    }, doc.schema.toStringOptions, options);
    let inFlow;
    switch (opt.collectionStyle) {
      case "block":
        inFlow = false;
        break;
      case "flow":
        inFlow = true;
        break;
      default:
        inFlow = null;
    }
    return {
      anchors: new Set,
      doc,
      flowCollectionPadding: opt.flowCollectionPadding ? " " : "",
      indent: "",
      indentStep: typeof opt.indent === "number" ? " ".repeat(opt.indent) : "  ",
      inFlow,
      options: opt
    };
  }
  function getTagObject(tags, item) {
    if (item.tag) {
      const match = tags.filter((t) => t.tag === item.tag);
      if (match.length > 0)
        return match.find((t) => t.format === item.format) ?? match[0];
    }
    let tagObj = undefined;
    let obj;
    if (isScalar(item)) {
      obj = item.value;
      let match = tags.filter((t) => t.identify?.(obj));
      if (match.length > 1) {
        const testMatch = match.filter((t) => t.test);
        if (testMatch.length > 0)
          match = testMatch;
      }
      tagObj = match.find((t) => t.format === item.format) ?? match.find((t) => !t.format);
    } else {
      obj = item;
      tagObj = tags.find((t) => t.nodeClass && obj instanceof t.nodeClass);
    }
    if (!tagObj) {
      const name = obj?.constructor?.name ?? (obj === null ? "null" : typeof obj);
      throw new Error(`Tag not resolved for ${name} value`);
    }
    return tagObj;
  }
  function stringifyProps(node, tagObj, { anchors, doc }) {
    if (!doc.directives)
      return "";
    const props = [];
    const anchor = (isScalar(node) || isCollection(node)) && node.anchor;
    if (anchor && anchorIsValid(anchor)) {
      anchors.add(anchor);
      props.push(`&${anchor}`);
    }
    const tag = node.tag ?? (tagObj.default ? null : tagObj.tag);
    if (tag)
      props.push(doc.directives.tagString(tag));
    return props.join(" ");
  }
  function stringify2(item, ctx, onComment, onChompKeep) {
    if (isPair(item))
      return item.toString(ctx, onComment, onChompKeep);
    if (isAlias(item)) {
      if (ctx.doc.directives)
        return item.toString(ctx);
      if (ctx.resolvedAliases?.has(item)) {
        throw new TypeError(`Cannot stringify circular structure without alias nodes`);
      } else {
        if (ctx.resolvedAliases)
          ctx.resolvedAliases.add(item);
        else
          ctx.resolvedAliases = new Set([item]);
        item = item.resolve(ctx.doc);
      }
    }
    let tagObj = undefined;
    const node = isNode(item) ? item : ctx.doc.createNode(item, { onTagObj: (o) => tagObj = o });
    tagObj ?? (tagObj = getTagObject(ctx.doc.schema.tags, node));
    const props = stringifyProps(node, tagObj, ctx);
    if (props.length > 0)
      ctx.indentAtStart = (ctx.indentAtStart ?? 0) + props.length + 1;
    const str = typeof tagObj.stringify === "function" ? tagObj.stringify(node, ctx, onComment, onChompKeep) : isScalar(node) ? stringifyString(node, ctx, onComment, onChompKeep) : node.toString(ctx, onComment, onChompKeep);
    if (!props)
      return str;
    return isScalar(node) || str[0] === "{" || str[0] === "[" ? `${props} ${str}` : `${props}
${ctx.indent}${str}`;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/stringify/stringifyPair.js
  function stringifyPair({ key, value }, ctx, onComment, onChompKeep) {
    const { allNullValues, doc, indent, indentStep, options: { commentString, indentSeq, simpleKeys } } = ctx;
    let keyComment = isNode(key) && key.comment || null;
    if (simpleKeys) {
      if (keyComment) {
        throw new Error("With simple keys, key nodes cannot have comments");
      }
      if (isCollection(key) || !isNode(key) && typeof key === "object") {
        const msg = "With simple keys, collection cannot be used as a key value";
        throw new Error(msg);
      }
    }
    let explicitKey = !simpleKeys && (!key || keyComment && value == null && !ctx.inFlow || isCollection(key) || (isScalar(key) ? key.type === Scalar.BLOCK_FOLDED || key.type === Scalar.BLOCK_LITERAL : typeof key === "object"));
    ctx = Object.assign({}, ctx, {
      allNullValues: false,
      implicitKey: !explicitKey && (simpleKeys || !allNullValues),
      indent: indent + indentStep
    });
    let keyCommentDone = false;
    let chompKeep = false;
    let str = stringify2(key, ctx, () => keyCommentDone = true, () => chompKeep = true);
    if (!explicitKey && !ctx.inFlow && str.length > 1024) {
      if (simpleKeys)
        throw new Error("With simple keys, single line scalar must not span more than 1024 characters");
      explicitKey = true;
    }
    if (ctx.inFlow) {
      if (allNullValues || value == null) {
        if (keyCommentDone && onComment)
          onComment();
        return str === "" ? "?" : explicitKey ? `? ${str}` : str;
      }
    } else if (allNullValues && !simpleKeys || value == null && explicitKey) {
      str = `? ${str}`;
      if (keyComment && !keyCommentDone) {
        str += lineComment(str, ctx.indent, commentString(keyComment));
      } else if (chompKeep && onChompKeep)
        onChompKeep();
      return str;
    }
    if (keyCommentDone)
      keyComment = null;
    if (explicitKey) {
      if (keyComment)
        str += lineComment(str, ctx.indent, commentString(keyComment));
      str = `? ${str}
${indent}:`;
    } else {
      str = `${str}:`;
      if (keyComment)
        str += lineComment(str, ctx.indent, commentString(keyComment));
    }
    let vsb, vcb, valueComment;
    if (isNode(value)) {
      vsb = !!value.spaceBefore;
      vcb = value.commentBefore;
      valueComment = value.comment;
    } else {
      vsb = false;
      vcb = null;
      valueComment = null;
      if (value && typeof value === "object")
        value = doc.createNode(value);
    }
    ctx.implicitKey = false;
    if (!explicitKey && !keyComment && isScalar(value))
      ctx.indentAtStart = str.length + 1;
    chompKeep = false;
    if (!indentSeq && indentStep.length >= 2 && !ctx.inFlow && !explicitKey && isSeq(value) && !value.flow && !value.tag && !value.anchor) {
      ctx.indent = ctx.indent.substring(2);
    }
    let valueCommentDone = false;
    const valueStr = stringify2(value, ctx, () => valueCommentDone = true, () => chompKeep = true);
    let ws = " ";
    if (keyComment || vsb || vcb) {
      ws = vsb ? `
` : "";
      if (vcb) {
        const cs = commentString(vcb);
        ws += `
${indentComment(cs, ctx.indent)}`;
      }
      if (valueStr === "" && !ctx.inFlow) {
        if (ws === `
` && valueComment)
          ws = `

`;
      } else {
        ws += `
${ctx.indent}`;
      }
    } else if (!explicitKey && isCollection(value)) {
      const vs0 = valueStr[0];
      const nl0 = valueStr.indexOf(`
`);
      const hasNewline = nl0 !== -1;
      const flow = ctx.inFlow ?? value.flow ?? value.items.length === 0;
      if (hasNewline || !flow) {
        let hasPropsLine = false;
        if (hasNewline && (vs0 === "&" || vs0 === "!")) {
          let sp0 = valueStr.indexOf(" ");
          if (vs0 === "&" && sp0 !== -1 && sp0 < nl0 && valueStr[sp0 + 1] === "!") {
            sp0 = valueStr.indexOf(" ", sp0 + 1);
          }
          if (sp0 === -1 || nl0 < sp0)
            hasPropsLine = true;
        }
        if (!hasPropsLine)
          ws = `
${ctx.indent}`;
      }
    } else if (valueStr === "" || valueStr[0] === `
`) {
      ws = "";
    }
    str += ws + valueStr;
    if (ctx.inFlow) {
      if (valueCommentDone && onComment)
        onComment();
    } else if (valueComment && !valueCommentDone) {
      str += lineComment(str, ctx.indent, commentString(valueComment));
    } else if (chompKeep && onChompKeep) {
      onChompKeep();
    }
    return str;
  }

  // crates/neo-sdk/neo-playwright-js/src/stubs/yaml-log.ts
  function warn() {}

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/yaml-1.1/merge.js
  var MERGE_KEY = "<<";
  var merge = {
    identify: (value) => value === MERGE_KEY || typeof value === "symbol" && value.description === MERGE_KEY,
    default: "key",
    tag: "tag:yaml.org,2002:merge",
    test: /^<<$/,
    resolve: () => Object.assign(new Scalar(Symbol(MERGE_KEY)), {
      addToJSMap: addMergeToJSMap
    }),
    stringify: () => MERGE_KEY
  };
  var isMergeKey = (ctx, key) => (merge.identify(key) || isScalar(key) && (!key.type || key.type === Scalar.PLAIN) && merge.identify(key.value)) && ctx?.doc.schema.tags.some((tag) => tag.tag === merge.tag && tag.default);
  function addMergeToJSMap(ctx, map, value) {
    const source = resolveAliasValue(ctx, value);
    if (isSeq(source))
      for (const it of source.items)
        mergeValue(ctx, map, it);
    else if (Array.isArray(source))
      for (const it of source)
        mergeValue(ctx, map, it);
    else
      mergeValue(ctx, map, source);
  }
  function mergeValue(ctx, map, value) {
    const source = resolveAliasValue(ctx, value);
    if (!isMap2(source))
      throw new Error("Merge sources must be maps or map aliases");
    const srcMap = source.toJSON(null, ctx, Map);
    for (const [key, value] of srcMap) {
      if (map instanceof Map) {
        if (!map.has(key))
          map.set(key, value);
      } else if (map instanceof Set) {
        map.add(key);
      } else if (!Object.prototype.hasOwnProperty.call(map, key)) {
        Object.defineProperty(map, key, {
          value,
          writable: true,
          enumerable: true,
          configurable: true
        });
      }
    }
    return map;
  }
  function resolveAliasValue(ctx, value) {
    return ctx && isAlias(value) ? value.resolve(ctx.doc, ctx) : value;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/nodes/addPairToJSMap.js
  function addPairToJSMap(ctx, map, { key, value }) {
    if (isNode(key) && key.addToJSMap)
      key.addToJSMap(ctx, map, value);
    else if (isMergeKey(ctx, key))
      addMergeToJSMap(ctx, map, value);
    else {
      const jsKey = toJS(key, "", ctx);
      if (map instanceof Map) {
        map.set(jsKey, toJS(value, jsKey, ctx));
      } else if (map instanceof Set) {
        map.add(jsKey);
      } else {
        const stringKey = stringifyKey(key, jsKey, ctx);
        const jsValue = toJS(value, stringKey, ctx);
        if (stringKey in map)
          Object.defineProperty(map, stringKey, {
            value: jsValue,
            writable: true,
            enumerable: true,
            configurable: true
          });
        else
          map[stringKey] = jsValue;
      }
    }
    return map;
  }
  function stringifyKey(key, jsKey, ctx) {
    if (jsKey === null)
      return "";
    if (typeof jsKey !== "object")
      return String(jsKey);
    if (isNode(key) && ctx?.doc) {
      const strCtx = createStringifyContext(ctx.doc, {});
      strCtx.anchors = new Set;
      for (const node of ctx.anchors.keys())
        strCtx.anchors.add(node.anchor);
      strCtx.inFlow = true;
      strCtx.inStringifyKey = true;
      const strKey = key.toString(strCtx);
      if (!ctx.mapKeyWarned) {
        let jsonStr = JSON.stringify(strKey);
        if (jsonStr.length > 40)
          jsonStr = jsonStr.substring(0, 36) + '..."';
        warn(ctx.doc.options.logLevel, `Keys with collection values will be stringified due to JS Object restrictions: ${jsonStr}. Set mapAsMap: true to use object keys.`);
        ctx.mapKeyWarned = true;
      }
      return strKey;
    }
    return JSON.stringify(jsKey);
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/nodes/Pair.js
  function createPair(key, value, ctx) {
    const k = createNode(key, undefined, ctx);
    const v = createNode(value, undefined, ctx);
    return new Pair(k, v);
  }

  class Pair {
    constructor(key, value = null) {
      Object.defineProperty(this, NODE_TYPE, { value: PAIR });
      this.key = key;
      this.value = value;
    }
    clone(schema) {
      let { key, value } = this;
      if (isNode(key))
        key = key.clone(schema);
      if (isNode(value))
        value = value.clone(schema);
      return new Pair(key, value);
    }
    toJSON(_, ctx) {
      const pair = ctx?.mapAsMap ? new Map : {};
      return addPairToJSMap(ctx, pair, this);
    }
    toString(ctx, onComment, onChompKeep) {
      return ctx?.doc ? stringifyPair(this, ctx, onComment, onChompKeep) : JSON.stringify(this);
    }
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/stringify/stringifyCollection.js
  function stringifyCollection(collection, ctx, options) {
    const flow = ctx.inFlow ?? collection.flow;
    const stringify = flow ? stringifyFlowCollection : stringifyBlockCollection;
    return stringify(collection, ctx, options);
  }
  function stringifyBlockCollection({ comment, items }, ctx, { blockItemPrefix, flowChars, itemIndent, onChompKeep, onComment }) {
    const { indent, options: { commentString } } = ctx;
    const itemCtx = Object.assign({}, ctx, { indent: itemIndent, type: null });
    let chompKeep = false;
    const lines = [];
    for (let i = 0;i < items.length; ++i) {
      const item = items[i];
      let comment = null;
      if (isNode(item)) {
        if (!chompKeep && item.spaceBefore)
          lines.push("");
        addCommentBefore(ctx, lines, item.commentBefore, chompKeep);
        if (item.comment)
          comment = item.comment;
      } else if (isPair(item)) {
        const ik = isNode(item.key) ? item.key : null;
        if (ik) {
          if (!chompKeep && ik.spaceBefore)
            lines.push("");
          addCommentBefore(ctx, lines, ik.commentBefore, chompKeep);
        }
      }
      chompKeep = false;
      let str = stringify2(item, itemCtx, () => comment = null, () => chompKeep = true);
      if (comment)
        str += lineComment(str, itemIndent, commentString(comment));
      if (chompKeep && comment)
        chompKeep = false;
      lines.push(blockItemPrefix + str);
    }
    let str;
    if (lines.length === 0) {
      str = flowChars.start + flowChars.end;
    } else {
      str = lines[0];
      for (let i = 1;i < lines.length; ++i) {
        const line = lines[i];
        str += line ? `
${indent}${line}` : `
`;
      }
    }
    if (comment) {
      str += `
` + indentComment(commentString(comment), indent);
      if (onComment)
        onComment();
    } else if (chompKeep && onChompKeep)
      onChompKeep();
    return str;
  }
  function stringifyFlowCollection({ items }, ctx, { flowChars, itemIndent }) {
    const { indent, indentStep, flowCollectionPadding: fcPadding, options: { commentString } } = ctx;
    itemIndent += indentStep;
    const itemCtx = Object.assign({}, ctx, {
      indent: itemIndent,
      inFlow: true,
      type: null
    });
    let reqNewline = false;
    let linesAtValue = 0;
    const lines = [];
    for (let i = 0;i < items.length; ++i) {
      const item = items[i];
      let comment = null;
      if (isNode(item)) {
        if (item.spaceBefore)
          lines.push("");
        addCommentBefore(ctx, lines, item.commentBefore, false);
        if (item.comment)
          comment = item.comment;
      } else if (isPair(item)) {
        const ik = isNode(item.key) ? item.key : null;
        if (ik) {
          if (ik.spaceBefore)
            lines.push("");
          addCommentBefore(ctx, lines, ik.commentBefore, false);
          if (ik.comment)
            reqNewline = true;
        }
        const iv = isNode(item.value) ? item.value : null;
        if (iv) {
          if (iv.comment)
            comment = iv.comment;
          if (iv.commentBefore)
            reqNewline = true;
        } else if (item.value == null && ik?.comment) {
          comment = ik.comment;
        }
      }
      if (comment)
        reqNewline = true;
      let str = stringify2(item, itemCtx, () => comment = null);
      reqNewline || (reqNewline = lines.length > linesAtValue || str.includes(`
`));
      if (i < items.length - 1) {
        str += ",";
      } else if (ctx.options.trailingComma) {
        if (ctx.options.lineWidth > 0) {
          reqNewline || (reqNewline = lines.reduce((sum, line) => sum + line.length + 2, 2) + (str.length + 2) > ctx.options.lineWidth);
        }
        if (reqNewline) {
          str += ",";
        }
      }
      if (comment)
        str += lineComment(str, itemIndent, commentString(comment));
      lines.push(str);
      linesAtValue = lines.length;
    }
    const { start, end } = flowChars;
    if (lines.length === 0) {
      return start + end;
    } else {
      if (!reqNewline) {
        const len = lines.reduce((sum, line) => sum + line.length + 2, 2);
        reqNewline = ctx.options.lineWidth > 0 && len > ctx.options.lineWidth;
      }
      if (reqNewline) {
        let str = start;
        for (const line of lines)
          str += line ? `
${indentStep}${indent}${line}` : `
`;
        return `${str}
${indent}${end}`;
      } else {
        return `${start}${fcPadding}${lines.join(" ")}${fcPadding}${end}`;
      }
    }
  }
  function addCommentBefore({ indent, options: { commentString } }, lines, comment, chompKeep) {
    if (comment && chompKeep)
      comment = comment.replace(/^\n+/, "");
    if (comment) {
      const ic = indentComment(commentString(comment), indent);
      lines.push(ic.trimStart());
    }
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/nodes/YAMLMap.js
  function findPair(items, key) {
    const k = isScalar(key) ? key.value : key;
    for (const it of items) {
      if (isPair(it)) {
        if (it.key === key || it.key === k)
          return it;
        if (isScalar(it.key) && it.key.value === k)
          return it;
      }
    }
    return;
  }

  class YAMLMap extends Collection {
    static get tagName() {
      return "tag:yaml.org,2002:map";
    }
    constructor(schema) {
      super(MAP, schema);
      this.items = [];
    }
    static from(schema, obj, ctx) {
      const { keepUndefined, replacer } = ctx;
      const map = new this(schema);
      const add = (key, value) => {
        if (typeof replacer === "function")
          value = replacer.call(obj, key, value);
        else if (Array.isArray(replacer) && !replacer.includes(key))
          return;
        if (value !== undefined || keepUndefined)
          map.items.push(createPair(key, value, ctx));
      };
      if (obj instanceof Map) {
        for (const [key, value] of obj)
          add(key, value);
      } else if (obj && typeof obj === "object") {
        for (const key of Object.keys(obj))
          add(key, obj[key]);
      }
      if (typeof schema.sortMapEntries === "function") {
        map.items.sort(schema.sortMapEntries);
      }
      return map;
    }
    add(pair, overwrite) {
      let _pair;
      if (isPair(pair))
        _pair = pair;
      else if (!pair || typeof pair !== "object" || !("key" in pair)) {
        _pair = new Pair(pair, pair?.value);
      } else
        _pair = new Pair(pair.key, pair.value);
      const prev = findPair(this.items, _pair.key);
      const sortEntries = this.schema?.sortMapEntries;
      if (prev) {
        if (!overwrite)
          throw new Error(`Key ${_pair.key} already set`);
        if (isScalar(prev.value) && isScalarValue(_pair.value))
          prev.value.value = _pair.value;
        else
          prev.value = _pair.value;
      } else if (sortEntries) {
        const i = this.items.findIndex((item) => sortEntries(_pair, item) < 0);
        if (i === -1)
          this.items.push(_pair);
        else
          this.items.splice(i, 0, _pair);
      } else {
        this.items.push(_pair);
      }
    }
    delete(key) {
      const it = findPair(this.items, key);
      if (!it)
        return false;
      const del = this.items.splice(this.items.indexOf(it), 1);
      return del.length > 0;
    }
    get(key, keepScalar) {
      const it = findPair(this.items, key);
      const node = it?.value;
      return (!keepScalar && isScalar(node) ? node.value : node) ?? undefined;
    }
    has(key) {
      return !!findPair(this.items, key);
    }
    set(key, value) {
      this.add(new Pair(key, value), true);
    }
    toJSON(_, ctx, Type) {
      const map = Type ? new Type : ctx?.mapAsMap ? new Map : {};
      if (ctx?.onCreate)
        ctx.onCreate(map);
      for (const item of this.items)
        addPairToJSMap(ctx, map, item);
      return map;
    }
    toString(ctx, onComment, onChompKeep) {
      if (!ctx)
        return JSON.stringify(this);
      for (const item of this.items) {
        if (!isPair(item))
          throw new Error(`Map items must all be pairs; found ${JSON.stringify(item)} instead`);
      }
      if (!ctx.allNullValues && this.hasAllNullValues(false))
        ctx = Object.assign({}, ctx, { allNullValues: true });
      return stringifyCollection(this, ctx, {
        blockItemPrefix: "",
        flowChars: { start: "{", end: "}" },
        itemIndent: ctx.indent || "",
        onChompKeep,
        onComment
      });
    }
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/common/map.js
  var map = {
    collection: "map",
    default: true,
    nodeClass: YAMLMap,
    tag: "tag:yaml.org,2002:map",
    resolve(map, onError) {
      if (!isMap2(map))
        onError("Expected a mapping for this tag");
      return map;
    },
    createNode: (schema, obj, ctx) => YAMLMap.from(schema, obj, ctx)
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/nodes/YAMLSeq.js
  class YAMLSeq extends Collection {
    static get tagName() {
      return "tag:yaml.org,2002:seq";
    }
    constructor(schema) {
      super(SEQ, schema);
      this.items = [];
    }
    add(value) {
      this.items.push(value);
    }
    delete(key) {
      const idx = asItemIndex(key);
      if (typeof idx !== "number")
        return false;
      const del = this.items.splice(idx, 1);
      return del.length > 0;
    }
    get(key, keepScalar) {
      const idx = asItemIndex(key);
      if (typeof idx !== "number")
        return;
      const it = this.items[idx];
      return !keepScalar && isScalar(it) ? it.value : it;
    }
    has(key) {
      const idx = asItemIndex(key);
      return typeof idx === "number" && idx < this.items.length;
    }
    set(key, value) {
      const idx = asItemIndex(key);
      if (typeof idx !== "number")
        throw new Error(`Expected a valid index, not ${key}.`);
      const prev = this.items[idx];
      if (isScalar(prev) && isScalarValue(value))
        prev.value = value;
      else
        this.items[idx] = value;
    }
    toJSON(_, ctx) {
      const seq = [];
      if (ctx?.onCreate)
        ctx.onCreate(seq);
      let i = 0;
      for (const item of this.items)
        seq.push(toJS(item, String(i++), ctx));
      return seq;
    }
    toString(ctx, onComment, onChompKeep) {
      if (!ctx)
        return JSON.stringify(this);
      return stringifyCollection(this, ctx, {
        blockItemPrefix: "- ",
        flowChars: { start: "[", end: "]" },
        itemIndent: (ctx.indent || "") + "  ",
        onChompKeep,
        onComment
      });
    }
    static from(schema, obj, ctx) {
      const { replacer } = ctx;
      const seq = new this(schema);
      if (obj && Symbol.iterator in Object(obj)) {
        let i = 0;
        for (let it of obj) {
          if (typeof replacer === "function") {
            const key = obj instanceof Set ? it : String(i++);
            it = replacer.call(obj, key, it);
          }
          seq.items.push(createNode(it, undefined, ctx));
        }
      }
      return seq;
    }
  }
  function asItemIndex(key) {
    let idx = isScalar(key) ? key.value : key;
    if (idx && typeof idx === "string")
      idx = Number(idx);
    return typeof idx === "number" && Number.isInteger(idx) && idx >= 0 ? idx : null;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/common/seq.js
  var seq = {
    collection: "seq",
    default: true,
    nodeClass: YAMLSeq,
    tag: "tag:yaml.org,2002:seq",
    resolve(seq, onError) {
      if (!isSeq(seq))
        onError("Expected a sequence for this tag");
      return seq;
    },
    createNode: (schema, obj, ctx) => YAMLSeq.from(schema, obj, ctx)
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/common/string.js
  var string = {
    identify: (value) => typeof value === "string",
    default: true,
    tag: "tag:yaml.org,2002:str",
    resolve: (str) => str,
    stringify(item, ctx, onComment, onChompKeep) {
      ctx = Object.assign({ actualString: true }, ctx);
      return stringifyString(item, ctx, onComment, onChompKeep);
    }
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/common/null.js
  var nullTag = {
    identify: (value) => value == null,
    createNode: () => new Scalar(null),
    default: true,
    tag: "tag:yaml.org,2002:null",
    test: /^(?:~|[Nn]ull|NULL)?$/,
    resolve: () => new Scalar(null),
    stringify: ({ source }, ctx) => typeof source === "string" && nullTag.test.test(source) ? source : ctx.options.nullStr
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/core/bool.js
  var boolTag = {
    identify: (value) => typeof value === "boolean",
    default: true,
    tag: "tag:yaml.org,2002:bool",
    test: /^(?:[Tt]rue|TRUE|[Ff]alse|FALSE)$/,
    resolve: (str) => new Scalar(str[0] === "t" || str[0] === "T"),
    stringify({ source, value }, ctx) {
      if (source && boolTag.test.test(source)) {
        const sv = source[0] === "t" || source[0] === "T";
        if (value === sv)
          return source;
      }
      return value ? ctx.options.trueStr : ctx.options.falseStr;
    }
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/stringify/stringifyNumber.js
  function stringifyNumber({ format, minFractionDigits, tag, value }) {
    if (typeof value === "bigint")
      return String(value);
    const num = typeof value === "number" ? value : Number(value);
    if (!isFinite(num))
      return isNaN(num) ? ".nan" : num < 0 ? "-.inf" : ".inf";
    let n = Object.is(value, -0) ? "-0" : JSON.stringify(value);
    if (!format && minFractionDigits && (!tag || tag === "tag:yaml.org,2002:float") && /^-?\d/.test(n) && !n.includes("e")) {
      let i = n.indexOf(".");
      if (i < 0) {
        i = n.length;
        n += ".";
      }
      let d = minFractionDigits - (n.length - i - 1);
      while (d-- > 0)
        n += "0";
    }
    return n;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/core/float.js
  var floatNaN = {
    identify: (value) => typeof value === "number",
    default: true,
    tag: "tag:yaml.org,2002:float",
    test: /^(?:[-+]?\.(?:inf|Inf|INF)|\.nan|\.NaN|\.NAN)$/,
    resolve: (str) => str.slice(-3).toLowerCase() === "nan" ? NaN : str[0] === "-" ? Number.NEGATIVE_INFINITY : Number.POSITIVE_INFINITY,
    stringify: stringifyNumber
  };
  var floatExp = {
    identify: (value) => typeof value === "number",
    default: true,
    tag: "tag:yaml.org,2002:float",
    format: "EXP",
    test: /^[-+]?(?:\.[0-9]+|[0-9]+(?:\.[0-9]*)?)[eE][-+]?[0-9]+$/,
    resolve: (str) => parseFloat(str),
    stringify(node) {
      const num = Number(node.value);
      return isFinite(num) ? num.toExponential() : stringifyNumber(node);
    }
  };
  var float = {
    identify: (value) => typeof value === "number",
    default: true,
    tag: "tag:yaml.org,2002:float",
    test: /^[-+]?(?:\.[0-9]+|[0-9]+\.[0-9]*)$/,
    resolve(str) {
      const node = new Scalar(parseFloat(str));
      const dot = str.indexOf(".");
      if (dot !== -1 && str[str.length - 1] === "0")
        node.minFractionDigits = str.length - dot - 1;
      return node;
    },
    stringify: stringifyNumber
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/core/int.js
  var intIdentify = (value) => typeof value === "bigint" || Number.isInteger(value);
  var intResolve = (str, offset, radix, { intAsBigInt }) => intAsBigInt ? BigInt(str) : parseInt(str.substring(offset), radix);
  function intStringify(node, radix, prefix) {
    const { value } = node;
    if (intIdentify(value) && value >= 0)
      return prefix + value.toString(radix);
    return stringifyNumber(node);
  }
  var intOct = {
    identify: (value) => intIdentify(value) && value >= 0,
    default: true,
    tag: "tag:yaml.org,2002:int",
    format: "OCT",
    test: /^0o[0-7]+$/,
    resolve: (str, _onError, opt) => intResolve(str, 2, 8, opt),
    stringify: (node) => intStringify(node, 8, "0o")
  };
  var int = {
    identify: intIdentify,
    default: true,
    tag: "tag:yaml.org,2002:int",
    test: /^[-+]?[0-9]+$/,
    resolve: (str, _onError, opt) => intResolve(str, 0, 10, opt),
    stringify: stringifyNumber
  };
  var intHex = {
    identify: (value) => intIdentify(value) && value >= 0,
    default: true,
    tag: "tag:yaml.org,2002:int",
    format: "HEX",
    test: /^0x[0-9a-fA-F]+$/,
    resolve: (str, _onError, opt) => intResolve(str, 2, 16, opt),
    stringify: (node) => intStringify(node, 16, "0x")
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/core/schema.js
  var schema = [
    map,
    seq,
    string,
    nullTag,
    boolTag,
    intOct,
    int,
    intHex,
    floatNaN,
    floatExp,
    float
  ];

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/json/schema.js
  function intIdentify2(value) {
    return typeof value === "bigint" || Number.isInteger(value);
  }
  var stringifyJSON = ({ value }) => JSON.stringify(value);
  var jsonScalars = [
    {
      identify: (value) => typeof value === "string",
      default: true,
      tag: "tag:yaml.org,2002:str",
      resolve: (str) => str,
      stringify: stringifyJSON
    },
    {
      identify: (value) => value == null,
      createNode: () => new Scalar(null),
      default: true,
      tag: "tag:yaml.org,2002:null",
      test: /^null$/,
      resolve: () => null,
      stringify: stringifyJSON
    },
    {
      identify: (value) => typeof value === "boolean",
      default: true,
      tag: "tag:yaml.org,2002:bool",
      test: /^true$|^false$/,
      resolve: (str) => str === "true",
      stringify: stringifyJSON
    },
    {
      identify: intIdentify2,
      default: true,
      tag: "tag:yaml.org,2002:int",
      test: /^-?(?:0|[1-9][0-9]*)$/,
      resolve: (str, _onError, { intAsBigInt }) => intAsBigInt ? BigInt(str) : parseInt(str, 10),
      stringify: ({ value }) => intIdentify2(value) ? value.toString() : JSON.stringify(value)
    },
    {
      identify: (value) => typeof value === "number",
      default: true,
      tag: "tag:yaml.org,2002:float",
      test: /^-?(?:0|[1-9][0-9]*)(?:\.[0-9]*)?(?:[eE][-+]?[0-9]+)?$/,
      resolve: (str) => parseFloat(str),
      stringify: stringifyJSON
    }
  ];
  var jsonError = {
    default: true,
    tag: "",
    test: /^/,
    resolve(str, onError) {
      onError(`Unresolved plain scalar ${JSON.stringify(str)}`);
      return str;
    }
  };
  var schema2 = [map, seq].concat(jsonScalars, jsonError);

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/yaml-1.1/binary.js
  var binary = {
    identify: (value) => value instanceof Uint8Array,
    default: false,
    tag: "tag:yaml.org,2002:binary",
    resolve(src, onError) {
      if (typeof atob === "function") {
        const str = atob(src.replace(/[\n\r]/g, ""));
        const buffer = new Uint8Array(str.length);
        for (let i = 0;i < str.length; ++i)
          buffer[i] = str.charCodeAt(i);
        return buffer;
      } else {
        onError("This environment does not support reading binary tags; either Buffer or atob is required");
        return src;
      }
    },
    stringify({ comment, type, value }, ctx, onComment, onChompKeep) {
      if (!value)
        return "";
      const buf = value;
      let str;
      if (typeof btoa === "function") {
        let s = "";
        for (let i = 0;i < buf.length; ++i)
          s += String.fromCharCode(buf[i]);
        str = btoa(s);
      } else {
        throw new Error("This environment does not support writing binary tags; either Buffer or btoa is required");
      }
      type ?? (type = Scalar.BLOCK_LITERAL);
      if (type !== Scalar.QUOTE_DOUBLE) {
        const lineWidth = Math.max(ctx.options.lineWidth - ctx.indent.length, ctx.options.minContentWidth);
        const n = Math.ceil(str.length / lineWidth);
        const lines = new Array(n);
        for (let i = 0, o = 0;i < n; ++i, o += lineWidth) {
          lines[i] = str.substr(o, lineWidth);
        }
        str = lines.join(type === Scalar.BLOCK_LITERAL ? `
` : " ");
      }
      return stringifyString({ comment, type, value: str }, ctx, onComment, onChompKeep);
    }
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/yaml-1.1/pairs.js
  function resolvePairs(seq, onError) {
    if (isSeq(seq)) {
      for (let i = 0;i < seq.items.length; ++i) {
        let item = seq.items[i];
        if (isPair(item))
          continue;
        else if (isMap2(item)) {
          if (item.items.length > 1)
            onError("Each pair must have its own sequence indicator");
          const pair = item.items[0] || new Pair(new Scalar(null));
          if (item.commentBefore)
            pair.key.commentBefore = pair.key.commentBefore ? `${item.commentBefore}
${pair.key.commentBefore}` : item.commentBefore;
          if (item.comment) {
            const cn = pair.value ?? pair.key;
            cn.comment = cn.comment ? `${item.comment}
${cn.comment}` : item.comment;
          }
          item = pair;
        }
        seq.items[i] = isPair(item) ? item : new Pair(item);
      }
    } else
      onError("Expected a sequence for this tag");
    return seq;
  }
  function createPairs(schema, iterable, ctx) {
    const { replacer } = ctx;
    const pairs = new YAMLSeq(schema);
    pairs.tag = "tag:yaml.org,2002:pairs";
    let i = 0;
    if (iterable && Symbol.iterator in Object(iterable))
      for (let it of iterable) {
        if (typeof replacer === "function")
          it = replacer.call(iterable, String(i++), it);
        let key, value;
        if (Array.isArray(it)) {
          if (it.length === 2) {
            key = it[0];
            value = it[1];
          } else
            throw new TypeError(`Expected [key, value] tuple: ${it}`);
        } else if (it && it instanceof Object) {
          const keys = Object.keys(it);
          if (keys.length === 1) {
            key = keys[0];
            value = it[key];
          } else {
            throw new TypeError(`Expected tuple with one key, not ${keys.length} keys`);
          }
        } else {
          key = it;
        }
        pairs.items.push(createPair(key, value, ctx));
      }
    return pairs;
  }
  var pairs = {
    collection: "seq",
    default: false,
    tag: "tag:yaml.org,2002:pairs",
    resolve: resolvePairs,
    createNode: createPairs
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/yaml-1.1/omap.js
  class YAMLOMap extends YAMLSeq {
    constructor() {
      super();
      this.add = YAMLMap.prototype.add.bind(this);
      this.delete = YAMLMap.prototype.delete.bind(this);
      this.get = YAMLMap.prototype.get.bind(this);
      this.has = YAMLMap.prototype.has.bind(this);
      this.set = YAMLMap.prototype.set.bind(this);
      this.tag = YAMLOMap.tag;
    }
    toJSON(_, ctx) {
      if (!ctx)
        return super.toJSON(_);
      const map = new Map;
      if (ctx?.onCreate)
        ctx.onCreate(map);
      for (const pair of this.items) {
        let key, value;
        if (isPair(pair)) {
          key = toJS(pair.key, "", ctx);
          value = toJS(pair.value, key, ctx);
        } else {
          key = toJS(pair, "", ctx);
        }
        if (map.has(key))
          throw new Error("Ordered maps must not include duplicate keys");
        map.set(key, value);
      }
      return map;
    }
    static from(schema, iterable, ctx) {
      const pairs = createPairs(schema, iterable, ctx);
      const omap = new this;
      omap.items = pairs.items;
      return omap;
    }
  }
  YAMLOMap.tag = "tag:yaml.org,2002:omap";
  var omap = {
    collection: "seq",
    identify: (value) => value instanceof Map,
    nodeClass: YAMLOMap,
    default: false,
    tag: "tag:yaml.org,2002:omap",
    resolve(seq, onError) {
      const pairs = resolvePairs(seq, onError);
      const seenKeys = [];
      for (const { key } of pairs.items) {
        if (isScalar(key)) {
          if (seenKeys.includes(key.value)) {
            onError(`Ordered maps must not include duplicate keys: ${key.value}`);
          } else {
            seenKeys.push(key.value);
          }
        }
      }
      return Object.assign(new YAMLOMap, pairs);
    },
    createNode: (schema, iterable, ctx) => YAMLOMap.from(schema, iterable, ctx)
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/yaml-1.1/bool.js
  function boolStringify({ value, source }, ctx) {
    const boolObj = value ? trueTag : falseTag;
    if (source && boolObj.test.test(source))
      return source;
    return value ? ctx.options.trueStr : ctx.options.falseStr;
  }
  var trueTag = {
    identify: (value) => value === true,
    default: true,
    tag: "tag:yaml.org,2002:bool",
    test: /^(?:Y|y|[Yy]es|YES|[Tt]rue|TRUE|[Oo]n|ON)$/,
    resolve: () => new Scalar(true),
    stringify: boolStringify
  };
  var falseTag = {
    identify: (value) => value === false,
    default: true,
    tag: "tag:yaml.org,2002:bool",
    test: /^(?:N|n|[Nn]o|NO|[Ff]alse|FALSE|[Oo]ff|OFF)$/,
    resolve: () => new Scalar(false),
    stringify: boolStringify
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/yaml-1.1/float.js
  var floatNaN2 = {
    identify: (value) => typeof value === "number",
    default: true,
    tag: "tag:yaml.org,2002:float",
    test: /^(?:[-+]?\.(?:inf|Inf|INF)|\.nan|\.NaN|\.NAN)$/,
    resolve: (str) => str.slice(-3).toLowerCase() === "nan" ? NaN : str[0] === "-" ? Number.NEGATIVE_INFINITY : Number.POSITIVE_INFINITY,
    stringify: stringifyNumber
  };
  var floatExp2 = {
    identify: (value) => typeof value === "number",
    default: true,
    tag: "tag:yaml.org,2002:float",
    format: "EXP",
    test: /^[-+]?(?:[0-9][0-9_]*)?(?:\.[0-9_]*)?[eE][-+]?[0-9]+$/,
    resolve: (str) => parseFloat(str.replace(/_/g, "")),
    stringify(node) {
      const num = Number(node.value);
      return isFinite(num) ? num.toExponential() : stringifyNumber(node);
    }
  };
  var float2 = {
    identify: (value) => typeof value === "number",
    default: true,
    tag: "tag:yaml.org,2002:float",
    test: /^[-+]?(?:[0-9][0-9_]*)?\.[0-9_]*$/,
    resolve(str) {
      const node = new Scalar(parseFloat(str.replace(/_/g, "")));
      const dot = str.indexOf(".");
      if (dot !== -1) {
        const f = str.substring(dot + 1).replace(/_/g, "");
        if (f[f.length - 1] === "0")
          node.minFractionDigits = f.length;
      }
      return node;
    },
    stringify: stringifyNumber
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/yaml-1.1/int.js
  var intIdentify3 = (value) => typeof value === "bigint" || Number.isInteger(value);
  function intResolve2(str, offset, radix, { intAsBigInt }) {
    const sign = str[0];
    if (sign === "-" || sign === "+")
      offset += 1;
    str = str.substring(offset).replace(/_/g, "");
    if (intAsBigInt) {
      switch (radix) {
        case 2:
          str = `0b${str}`;
          break;
        case 8:
          str = `0o${str}`;
          break;
        case 16:
          str = `0x${str}`;
          break;
      }
      const n = BigInt(str);
      return sign === "-" ? BigInt(-1) * n : n;
    }
    const n = parseInt(str, radix);
    return sign === "-" ? -1 * n : n;
  }
  function intStringify2(node, radix, prefix) {
    const { value } = node;
    if (intIdentify3(value)) {
      const str = value.toString(radix);
      return value < 0 ? "-" + prefix + str.substr(1) : prefix + str;
    }
    return stringifyNumber(node);
  }
  var intBin = {
    identify: intIdentify3,
    default: true,
    tag: "tag:yaml.org,2002:int",
    format: "BIN",
    test: /^[-+]?0b[0-1_]+$/,
    resolve: (str, _onError, opt) => intResolve2(str, 2, 2, opt),
    stringify: (node) => intStringify2(node, 2, "0b")
  };
  var intOct2 = {
    identify: intIdentify3,
    default: true,
    tag: "tag:yaml.org,2002:int",
    format: "OCT",
    test: /^[-+]?0[0-7_]+$/,
    resolve: (str, _onError, opt) => intResolve2(str, 1, 8, opt),
    stringify: (node) => intStringify2(node, 8, "0")
  };
  var int2 = {
    identify: intIdentify3,
    default: true,
    tag: "tag:yaml.org,2002:int",
    test: /^[-+]?[0-9][0-9_]*$/,
    resolve: (str, _onError, opt) => intResolve2(str, 0, 10, opt),
    stringify: stringifyNumber
  };
  var intHex2 = {
    identify: intIdentify3,
    default: true,
    tag: "tag:yaml.org,2002:int",
    format: "HEX",
    test: /^[-+]?0x[0-9a-fA-F_]+$/,
    resolve: (str, _onError, opt) => intResolve2(str, 2, 16, opt),
    stringify: (node) => intStringify2(node, 16, "0x")
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/yaml-1.1/set.js
  class YAMLSet extends YAMLMap {
    constructor(schema) {
      super(schema);
      this.tag = YAMLSet.tag;
    }
    add(key) {
      let pair;
      if (isPair(key))
        pair = key;
      else if (key && typeof key === "object" && "key" in key && "value" in key && key.value === null)
        pair = new Pair(key.key, null);
      else
        pair = new Pair(key, null);
      const prev = findPair(this.items, pair.key);
      if (!prev)
        this.items.push(pair);
    }
    get(key, keepPair) {
      const pair = findPair(this.items, key);
      return !keepPair && isPair(pair) ? isScalar(pair.key) ? pair.key.value : pair.key : pair;
    }
    set(key, value) {
      if (typeof value !== "boolean")
        throw new Error(`Expected boolean value for set(key, value) in a YAML set, not ${typeof value}`);
      const prev = findPair(this.items, key);
      if (prev && !value) {
        this.items.splice(this.items.indexOf(prev), 1);
      } else if (!prev && value) {
        this.items.push(new Pair(key));
      }
    }
    toJSON(_, ctx) {
      return super.toJSON(_, ctx, Set);
    }
    toString(ctx, onComment, onChompKeep) {
      if (!ctx)
        return JSON.stringify(this);
      if (this.hasAllNullValues(true))
        return super.toString(Object.assign({}, ctx, { allNullValues: true }), onComment, onChompKeep);
      else
        throw new Error("Set items must all have null values");
    }
    static from(schema, iterable, ctx) {
      const { replacer } = ctx;
      const set = new this(schema);
      if (iterable && Symbol.iterator in Object(iterable))
        for (let value of iterable) {
          if (typeof replacer === "function")
            value = replacer.call(iterable, value, value);
          set.items.push(createPair(value, null, ctx));
        }
      return set;
    }
  }
  YAMLSet.tag = "tag:yaml.org,2002:set";
  var set = {
    collection: "map",
    identify: (value) => value instanceof Set,
    nodeClass: YAMLSet,
    default: false,
    tag: "tag:yaml.org,2002:set",
    createNode: (schema, iterable, ctx) => YAMLSet.from(schema, iterable, ctx),
    resolve(map, onError) {
      if (isMap2(map)) {
        if (map.hasAllNullValues(true))
          return Object.assign(new YAMLSet, map);
        else
          onError("Set items must all have null values");
      } else
        onError("Expected a mapping for this tag");
      return map;
    }
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/yaml-1.1/timestamp.js
  function parseSexagesimal(str, asBigInt) {
    const sign = str[0];
    const parts = sign === "-" || sign === "+" ? str.substring(1) : str;
    const num = (n) => asBigInt ? BigInt(n) : Number(n);
    const res = parts.replace(/_/g, "").split(":").reduce((res, p) => res * num(60) + num(p), num(0));
    return sign === "-" ? num(-1) * res : res;
  }
  function stringifySexagesimal(node) {
    let { value } = node;
    let num = (n) => n;
    if (typeof value === "bigint")
      num = (n) => BigInt(n);
    else if (isNaN(value) || !isFinite(value))
      return stringifyNumber(node);
    let sign = "";
    if (value < 0) {
      sign = "-";
      value *= num(-1);
    }
    const _60 = num(60);
    const parts = [value % _60];
    if (value < 60) {
      parts.unshift(0);
    } else {
      value = (value - parts[0]) / _60;
      parts.unshift(value % _60);
      if (value >= 60) {
        value = (value - parts[0]) / _60;
        parts.unshift(value);
      }
    }
    return sign + parts.map((n) => String(n).padStart(2, "0")).join(":").replace(/000000\d*$/, "");
  }
  var intTime = {
    identify: (value) => typeof value === "bigint" || Number.isInteger(value),
    default: true,
    tag: "tag:yaml.org,2002:int",
    format: "TIME",
    test: /^[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+$/,
    resolve: (str, _onError, { intAsBigInt }) => parseSexagesimal(str, intAsBigInt),
    stringify: stringifySexagesimal
  };
  var floatTime = {
    identify: (value) => typeof value === "number",
    default: true,
    tag: "tag:yaml.org,2002:float",
    format: "TIME",
    test: /^[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*$/,
    resolve: (str) => parseSexagesimal(str, false),
    stringify: stringifySexagesimal
  };
  var timestamp = {
    identify: (value) => value instanceof Date,
    default: true,
    tag: "tag:yaml.org,2002:timestamp",
    test: RegExp("^([0-9]{4})-([0-9]{1,2})-([0-9]{1,2})" + "(?:" + "(?:t|T|[ \\t]+)" + "([0-9]{1,2}):([0-9]{1,2}):([0-9]{1,2}(\\.[0-9]+)?)" + "(?:[ \\t]*(Z|[-+][012]?[0-9](?::[0-9]{2})?))?" + ")?$"),
    resolve(str) {
      const match = str.match(timestamp.test);
      if (!match)
        throw new Error("!!timestamp expects a date, starting with yyyy-mm-dd");
      const [, year, month, day, hour, minute, second] = match.map(Number);
      const millisec = match[7] ? Number((match[7] + "00").substr(1, 3)) : 0;
      let date = Date.UTC(year, month - 1, day, hour || 0, minute || 0, second || 0, millisec);
      const tz = match[8];
      if (tz && tz !== "Z") {
        let d = parseSexagesimal(tz, false);
        if (Math.abs(d) < 30)
          d *= 60;
        date -= 60000 * d;
      }
      return new Date(date);
    },
    stringify: ({ value }) => value?.toISOString().replace(/(T00:00:00)?\.000Z$/, "") ?? ""
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/yaml-1.1/schema.js
  var schema3 = [
    map,
    seq,
    string,
    nullTag,
    trueTag,
    falseTag,
    intBin,
    intOct2,
    int2,
    intHex2,
    floatNaN2,
    floatExp2,
    float2,
    binary,
    merge,
    omap,
    pairs,
    set,
    intTime,
    floatTime,
    timestamp
  ];

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/tags.js
  var schemas = new Map([
    ["core", schema],
    ["failsafe", [map, seq, string]],
    ["json", schema2],
    ["yaml11", schema3],
    ["yaml-1.1", schema3]
  ]);
  var tagsByName = {
    binary,
    bool: boolTag,
    float,
    floatExp,
    floatNaN,
    floatTime,
    int,
    intHex,
    intOct,
    intTime,
    map,
    merge,
    null: nullTag,
    omap,
    pairs,
    seq,
    set,
    timestamp
  };
  var coreKnownTags = {
    "tag:yaml.org,2002:binary": binary,
    "tag:yaml.org,2002:merge": merge,
    "tag:yaml.org,2002:omap": omap,
    "tag:yaml.org,2002:pairs": pairs,
    "tag:yaml.org,2002:set": set,
    "tag:yaml.org,2002:timestamp": timestamp
  };
  function getTags(customTags, schemaName, addMergeTag) {
    const schemaTags = schemas.get(schemaName);
    if (schemaTags && !customTags) {
      return addMergeTag && !schemaTags.includes(merge) ? schemaTags.concat(merge) : schemaTags.slice();
    }
    let tags = schemaTags;
    if (!tags) {
      if (Array.isArray(customTags))
        tags = [];
      else {
        const keys = Array.from(schemas.keys()).filter((key) => key !== "yaml11").map((key) => JSON.stringify(key)).join(", ");
        throw new Error(`Unknown schema "${schemaName}"; use one of ${keys} or define customTags array`);
      }
    }
    if (Array.isArray(customTags)) {
      for (const tag of customTags)
        tags = tags.concat(tag);
    } else if (typeof customTags === "function") {
      tags = customTags(tags.slice());
    }
    if (addMergeTag)
      tags = tags.concat(merge);
    return tags.reduce((tags, tag) => {
      const tagObj = typeof tag === "string" ? tagsByName[tag] : tag;
      if (!tagObj) {
        const tagName = JSON.stringify(tag);
        const keys = Object.keys(tagsByName).map((key) => JSON.stringify(key)).join(", ");
        throw new Error(`Unknown custom tag ${tagName}; use one of ${keys}`);
      }
      if (!tags.includes(tagObj))
        tags.push(tagObj);
      return tags;
    }, []);
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/schema/Schema.js
  var sortMapEntriesByKey = (a, b) => a.key < b.key ? -1 : a.key > b.key ? 1 : 0;

  class Schema {
    constructor({ compat, customTags, merge, resolveKnownTags, schema, sortMapEntries, toStringDefaults }) {
      this.compat = Array.isArray(compat) ? getTags(compat, "compat") : compat ? getTags(null, compat) : null;
      this.name = typeof schema === "string" && schema || "core";
      this.knownTags = resolveKnownTags ? coreKnownTags : {};
      this.tags = getTags(customTags, this.name, merge);
      this.toStringOptions = toStringDefaults ?? null;
      Object.defineProperty(this, MAP, { value: map });
      Object.defineProperty(this, SCALAR, { value: string });
      Object.defineProperty(this, SEQ, { value: seq });
      this.sortMapEntries = typeof sortMapEntries === "function" ? sortMapEntries : sortMapEntries === true ? sortMapEntriesByKey : null;
    }
    clone() {
      const copy = Object.create(Schema.prototype, Object.getOwnPropertyDescriptors(this));
      copy.tags = this.tags.slice();
      return copy;
    }
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/stringify/stringifyDocument.js
  function stringifyDocument(doc, options) {
    const lines = [];
    let hasDirectives = options.directives === true;
    if (options.directives !== false && doc.directives) {
      const dir = doc.directives.toString(doc);
      if (dir) {
        lines.push(dir);
        hasDirectives = true;
      } else if (doc.directives.docStart)
        hasDirectives = true;
    }
    if (hasDirectives)
      lines.push("---");
    const ctx = createStringifyContext(doc, options);
    const { commentString } = ctx.options;
    if (doc.commentBefore) {
      if (lines.length !== 1)
        lines.unshift("");
      const cs = commentString(doc.commentBefore);
      lines.unshift(indentComment(cs, ""));
    }
    let chompKeep = false;
    let contentComment = null;
    if (doc.contents) {
      if (isNode(doc.contents)) {
        if (doc.contents.spaceBefore && hasDirectives)
          lines.push("");
        if (doc.contents.commentBefore) {
          const cs = commentString(doc.contents.commentBefore);
          lines.push(indentComment(cs, ""));
        }
        ctx.forceBlockIndent = !!doc.comment;
        contentComment = doc.contents.comment;
      }
      const onChompKeep = contentComment ? undefined : () => chompKeep = true;
      let body = stringify2(doc.contents, ctx, () => contentComment = null, onChompKeep);
      if (contentComment)
        body += lineComment(body, "", commentString(contentComment));
      if ((body[0] === "|" || body[0] === ">") && lines[lines.length - 1] === "---") {
        lines[lines.length - 1] = `--- ${body}`;
      } else
        lines.push(body);
    } else {
      lines.push(stringify2(doc.contents, ctx));
    }
    if (doc.directives?.docEnd) {
      if (doc.comment) {
        const cs = commentString(doc.comment);
        if (cs.includes(`
`)) {
          lines.push("...");
          lines.push(indentComment(cs, ""));
        } else {
          lines.push(`... ${cs}`);
        }
      } else {
        lines.push("...");
      }
    } else {
      let dc = doc.comment;
      if (dc && chompKeep)
        dc = dc.replace(/^\n+/, "");
      if (dc) {
        if ((!chompKeep || contentComment) && lines[lines.length - 1] !== "")
          lines.push("");
        lines.push(indentComment(commentString(dc), ""));
      }
    }
    return lines.join(`
`) + `
`;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/doc/Document.js
  class Document {
    constructor(value, replacer, options) {
      this.commentBefore = null;
      this.comment = null;
      this.errors = [];
      this.warnings = [];
      Object.defineProperty(this, NODE_TYPE, { value: DOC });
      let _replacer = null;
      if (typeof replacer === "function" || Array.isArray(replacer)) {
        _replacer = replacer;
      } else if (options === undefined && replacer) {
        options = replacer;
        replacer = undefined;
      }
      const opt = Object.assign({
        intAsBigInt: false,
        keepSourceTokens: false,
        logLevel: "warn",
        prettyErrors: true,
        strict: true,
        stringKeys: false,
        uniqueKeys: true,
        version: "1.2"
      }, options);
      this.options = opt;
      let { version } = opt;
      if (options?._directives) {
        this.directives = options._directives.atDocument();
        if (this.directives.yaml.explicit)
          version = this.directives.yaml.version;
      } else
        this.directives = new Directives({ version });
      this.setSchema(version, options);
      this.contents = value === undefined ? null : this.createNode(value, _replacer, options);
    }
    clone() {
      const copy = Object.create(Document.prototype, {
        [NODE_TYPE]: { value: DOC }
      });
      copy.commentBefore = this.commentBefore;
      copy.comment = this.comment;
      copy.errors = this.errors.slice();
      copy.warnings = this.warnings.slice();
      copy.options = Object.assign({}, this.options);
      if (this.directives)
        copy.directives = this.directives.clone();
      copy.schema = this.schema.clone();
      copy.contents = isNode(this.contents) ? this.contents.clone(copy.schema) : this.contents;
      if (this.range)
        copy.range = this.range.slice();
      return copy;
    }
    add(value) {
      if (assertCollection(this.contents))
        this.contents.add(value);
    }
    addIn(path, value) {
      if (assertCollection(this.contents))
        this.contents.addIn(path, value);
    }
    createAlias(node, name) {
      if (!node.anchor) {
        const prev = anchorNames(this);
        node.anchor = !name || prev.has(name) ? findNewAnchor(name || "a", prev) : name;
      }
      return new Alias(node.anchor);
    }
    createNode(value, replacer, options) {
      let _replacer = undefined;
      if (typeof replacer === "function") {
        value = replacer.call({ "": value }, "", value);
        _replacer = replacer;
      } else if (Array.isArray(replacer)) {
        const keyToStr = (v) => typeof v === "number" || v instanceof String || v instanceof Number;
        const asStr = replacer.filter(keyToStr).map(String);
        if (asStr.length > 0)
          replacer = replacer.concat(asStr);
        _replacer = replacer;
      } else if (options === undefined && replacer) {
        options = replacer;
        replacer = undefined;
      }
      const { aliasDuplicateObjects, anchorPrefix, flow, keepUndefined, onTagObj, tag } = options ?? {};
      const { onAnchor, setAnchors, sourceObjects } = createNodeAnchors(this, anchorPrefix || "a");
      const ctx = {
        aliasDuplicateObjects: aliasDuplicateObjects ?? true,
        keepUndefined: keepUndefined ?? false,
        onAnchor,
        onTagObj,
        replacer: _replacer,
        schema: this.schema,
        sourceObjects
      };
      const node = createNode(value, tag, ctx);
      if (flow && isCollection(node))
        node.flow = true;
      setAnchors();
      return node;
    }
    createPair(key, value, options = {}) {
      const k = this.createNode(key, null, options);
      const v = this.createNode(value, null, options);
      return new Pair(k, v);
    }
    delete(key) {
      return assertCollection(this.contents) ? this.contents.delete(key) : false;
    }
    deleteIn(path) {
      if (isEmptyPath(path)) {
        if (this.contents == null)
          return false;
        this.contents = null;
        return true;
      }
      return assertCollection(this.contents) ? this.contents.deleteIn(path) : false;
    }
    get(key, keepScalar) {
      return isCollection(this.contents) ? this.contents.get(key, keepScalar) : undefined;
    }
    getIn(path, keepScalar) {
      if (isEmptyPath(path))
        return !keepScalar && isScalar(this.contents) ? this.contents.value : this.contents;
      return isCollection(this.contents) ? this.contents.getIn(path, keepScalar) : undefined;
    }
    has(key) {
      return isCollection(this.contents) ? this.contents.has(key) : false;
    }
    hasIn(path) {
      if (isEmptyPath(path))
        return this.contents !== undefined;
      return isCollection(this.contents) ? this.contents.hasIn(path) : false;
    }
    set(key, value) {
      if (this.contents == null) {
        this.contents = collectionFromPath(this.schema, [key], value);
      } else if (assertCollection(this.contents)) {
        this.contents.set(key, value);
      }
    }
    setIn(path, value) {
      if (isEmptyPath(path)) {
        this.contents = value;
      } else if (this.contents == null) {
        this.contents = collectionFromPath(this.schema, Array.from(path), value);
      } else if (assertCollection(this.contents)) {
        this.contents.setIn(path, value);
      }
    }
    setSchema(version, options = {}) {
      if (typeof version === "number")
        version = String(version);
      let opt;
      switch (version) {
        case "1.1":
          if (this.directives)
            this.directives.yaml.version = "1.1";
          else
            this.directives = new Directives({ version: "1.1" });
          opt = { resolveKnownTags: false, schema: "yaml-1.1" };
          break;
        case "1.2":
        case "next":
          if (this.directives)
            this.directives.yaml.version = version;
          else
            this.directives = new Directives({ version });
          opt = { resolveKnownTags: true, schema: "core" };
          break;
        case null:
          if (this.directives)
            delete this.directives;
          opt = null;
          break;
        default: {
          const sv = JSON.stringify(version);
          throw new Error(`Expected '1.1', '1.2' or null as first argument, but found: ${sv}`);
        }
      }
      if (options.schema instanceof Object)
        this.schema = options.schema;
      else if (opt)
        this.schema = new Schema(Object.assign(opt, options));
      else
        throw new Error(`With a null YAML version, the { schema: Schema } option is required`);
    }
    toJS({ json, jsonArg, mapAsMap, maxAliasCount, onAnchor, reviver } = {}) {
      const ctx = {
        anchors: new Map,
        doc: this,
        keep: !json,
        mapAsMap: mapAsMap === true,
        mapKeyWarned: false,
        maxAliasCount: typeof maxAliasCount === "number" ? maxAliasCount : 100
      };
      const res = toJS(this.contents, jsonArg ?? "", ctx);
      if (typeof onAnchor === "function")
        for (const { count, res } of ctx.anchors.values())
          onAnchor(res, count);
      return typeof reviver === "function" ? applyReviver(reviver, { "": res }, "", res) : res;
    }
    toJSON(jsonArg, onAnchor) {
      return this.toJS({ json: true, jsonArg, mapAsMap: false, onAnchor });
    }
    toString(options = {}) {
      if (this.errors.length > 0)
        throw new Error("Document with errors cannot be stringified");
      if ("indent" in options && (!Number.isInteger(options.indent) || Number(options.indent) <= 0)) {
        const s = JSON.stringify(options.indent);
        throw new Error(`"indent" option must be a positive integer, not ${s}`);
      }
      return stringifyDocument(this, options);
    }
  }
  function assertCollection(contents) {
    if (isCollection(contents))
      return true;
    throw new Error("Expected a YAML collection as document contents");
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/errors.js
  class YAMLError extends Error {
    constructor(name, pos, code, message) {
      super();
      this.name = name;
      this.code = code;
      this.message = message;
      this.pos = pos;
    }
  }

  class YAMLParseError extends YAMLError {
    constructor(pos, code, message) {
      super("YAMLParseError", pos, code, message);
    }
  }

  class YAMLWarning extends YAMLError {
    constructor(pos, code, message) {
      super("YAMLWarning", pos, code, message);
    }
  }
  var prettifyError = (src, lc) => (error) => {
    if (error.pos[0] === -1)
      return;
    error.linePos = error.pos.map((pos) => lc.linePos(pos));
    const { line, col } = error.linePos[0];
    error.message += ` at line ${line}, column ${col}`;
    let ci = col - 1;
    let lineStr = src.substring(lc.lineStarts[line - 1], lc.lineStarts[line]).replace(/[\n\r]+$/, "");
    if (ci >= 60 && lineStr.length > 80) {
      const trimStart = Math.min(ci - 39, lineStr.length - 79);
      lineStr = "…" + lineStr.substring(trimStart);
      ci -= trimStart - 1;
    }
    if (lineStr.length > 80)
      lineStr = lineStr.substring(0, 79) + "…";
    if (line > 1 && /^ *$/.test(lineStr.substring(0, ci))) {
      let prev = src.substring(lc.lineStarts[line - 2], lc.lineStarts[line - 1]);
      if (prev.length > 80)
        prev = prev.substring(0, 79) + `…
`;
      lineStr = prev + lineStr;
    }
    if (/[^ ]/.test(lineStr)) {
      let count = 1;
      const end = error.linePos[1];
      if (end?.line === line && end.col > col) {
        count = Math.max(1, Math.min(end.col - col, 80 - ci));
      }
      const pointer = " ".repeat(ci) + "^".repeat(count);
      error.message += `:

${lineStr}
${pointer}
`;
    }
  };

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/resolve-props.js
  function resolveProps(tokens, { flow, indicator, next, offset, onError, parentIndent, startOnNewline }) {
    let spaceBefore = false;
    let atNewline = startOnNewline;
    let hasSpace = startOnNewline;
    let comment = "";
    let commentSep = "";
    let hasNewline = false;
    let reqSpace = false;
    let tab = null;
    let anchor = null;
    let tag = null;
    let newlineAfterProp = null;
    let comma = null;
    let found = null;
    let start = null;
    for (const token of tokens) {
      if (reqSpace) {
        if (token.type !== "space" && token.type !== "newline" && token.type !== "comma")
          onError(token.offset, "MISSING_CHAR", "Tags and anchors must be separated from the next token by white space");
        reqSpace = false;
      }
      if (tab) {
        if (atNewline && token.type !== "comment" && token.type !== "newline") {
          onError(tab, "TAB_AS_INDENT", "Tabs are not allowed as indentation");
        }
        tab = null;
      }
      switch (token.type) {
        case "space":
          if (!flow && (indicator !== "doc-start" || next?.type !== "flow-collection") && token.source.includes("\t")) {
            tab = token;
          }
          hasSpace = true;
          break;
        case "comment": {
          if (!hasSpace)
            onError(token, "MISSING_CHAR", "Comments must be separated from other tokens by white space characters");
          const cb = token.source.substring(1) || " ";
          if (!comment)
            comment = cb;
          else
            comment += commentSep + cb;
          commentSep = "";
          atNewline = false;
          break;
        }
        case "newline":
          if (atNewline) {
            if (comment)
              comment += token.source;
            else if (!found || indicator !== "seq-item-ind")
              spaceBefore = true;
          } else
            commentSep += token.source;
          atNewline = true;
          hasNewline = true;
          if (anchor || tag)
            newlineAfterProp = token;
          hasSpace = true;
          break;
        case "anchor":
          if (anchor)
            onError(token, "MULTIPLE_ANCHORS", "A node can have at most one anchor");
          if (token.source.endsWith(":"))
            onError(token.offset + token.source.length - 1, "BAD_ALIAS", "Anchor ending in : is ambiguous", true);
          anchor = token;
          start ?? (start = token.offset);
          atNewline = false;
          hasSpace = false;
          reqSpace = true;
          break;
        case "tag": {
          if (tag)
            onError(token, "MULTIPLE_TAGS", "A node can have at most one tag");
          tag = token;
          start ?? (start = token.offset);
          atNewline = false;
          hasSpace = false;
          reqSpace = true;
          break;
        }
        case indicator:
          if (anchor || tag)
            onError(token, "BAD_PROP_ORDER", `Anchors and tags must be after the ${token.source} indicator`);
          if (found)
            onError(token, "UNEXPECTED_TOKEN", `Unexpected ${token.source} in ${flow ?? "collection"}`);
          found = token;
          atNewline = indicator === "seq-item-ind" || indicator === "explicit-key-ind";
          hasSpace = false;
          break;
        case "comma":
          if (flow) {
            if (comma)
              onError(token, "UNEXPECTED_TOKEN", `Unexpected , in ${flow}`);
            comma = token;
            atNewline = false;
            hasSpace = false;
            break;
          }
        default:
          onError(token, "UNEXPECTED_TOKEN", `Unexpected ${token.type} token`);
          atNewline = false;
          hasSpace = false;
      }
    }
    const last = tokens[tokens.length - 1];
    const end = last ? last.offset + last.source.length : offset;
    if (reqSpace && next && next.type !== "space" && next.type !== "newline" && next.type !== "comma" && (next.type !== "scalar" || next.source !== "")) {
      onError(next.offset, "MISSING_CHAR", "Tags and anchors must be separated from the next token by white space");
    }
    if (tab && (atNewline && tab.indent <= parentIndent || next?.type === "block-map" || next?.type === "block-seq"))
      onError(tab, "TAB_AS_INDENT", "Tabs are not allowed as indentation");
    return {
      comma,
      found,
      spaceBefore,
      comment,
      hasNewline,
      anchor,
      tag,
      newlineAfterProp,
      end,
      start: start ?? end
    };
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/util-contains-newline.js
  function containsNewline(key) {
    if (!key)
      return null;
    switch (key.type) {
      case "alias":
      case "scalar":
      case "double-quoted-scalar":
      case "single-quoted-scalar":
        if (key.source.includes(`
`))
          return true;
        if (key.end) {
          for (const st of key.end)
            if (st.type === "newline")
              return true;
        }
        return false;
      case "flow-collection":
        for (const it of key.items) {
          for (const st of it.start)
            if (st.type === "newline")
              return true;
          if (it.sep) {
            for (const st of it.sep)
              if (st.type === "newline")
                return true;
          }
          if (containsNewline(it.key) || containsNewline(it.value))
            return true;
        }
        return false;
      default:
        return true;
    }
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/util-flow-indent-check.js
  function flowIndentCheck(indent, fc, onError) {
    if (fc?.type === "flow-collection") {
      const end = fc.end[0];
      if (end.indent === indent && (end.source === "]" || end.source === "}") && containsNewline(fc)) {
        const msg = "Flow end indicator should be more indented than parent";
        onError(end, "BAD_INDENT", msg, true);
      }
    }
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/util-map-includes.js
  function mapIncludes(ctx, items, search) {
    const { uniqueKeys } = ctx.options;
    if (uniqueKeys === false)
      return false;
    const isEqual = typeof uniqueKeys === "function" ? uniqueKeys : (a, b) => a === b || isScalar(a) && isScalar(b) && a.value === b.value;
    return items.some((pair) => isEqual(pair.key, search));
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/resolve-block-map.js
  var startColMsg = "All mapping items must start at the same column";
  function resolveBlockMap({ composeNode, composeEmptyNode }, ctx, bm, onError, tag) {
    const NodeClass = tag?.nodeClass ?? YAMLMap;
    const map = new NodeClass(ctx.schema);
    if (ctx.atRoot)
      ctx.atRoot = false;
    let offset = bm.offset;
    let commentEnd = null;
    for (const collItem of bm.items) {
      const { start, key, sep, value } = collItem;
      const keyProps = resolveProps(start, {
        indicator: "explicit-key-ind",
        next: key ?? sep?.[0],
        offset,
        onError,
        parentIndent: bm.indent,
        startOnNewline: true
      });
      const implicitKey = !keyProps.found;
      if (implicitKey) {
        if (key) {
          if (key.type === "block-seq")
            onError(offset, "BLOCK_AS_IMPLICIT_KEY", "A block sequence may not be used as an implicit map key");
          else if ("indent" in key && key.indent !== bm.indent)
            onError(offset, "BAD_INDENT", startColMsg);
        }
        if (!keyProps.anchor && !keyProps.tag && !sep) {
          commentEnd = keyProps.end;
          if (keyProps.comment) {
            if (map.comment)
              map.comment += `
` + keyProps.comment;
            else
              map.comment = keyProps.comment;
          }
          continue;
        }
        if (keyProps.newlineAfterProp || containsNewline(key)) {
          onError(key ?? start[start.length - 1], "MULTILINE_IMPLICIT_KEY", "Implicit keys need to be on a single line");
        }
      } else if (keyProps.found?.indent !== bm.indent) {
        onError(offset, "BAD_INDENT", startColMsg);
      }
      ctx.atKey = true;
      const keyStart = keyProps.end;
      const keyNode = key ? composeNode(ctx, key, keyProps, onError) : composeEmptyNode(ctx, keyStart, start, null, keyProps, onError);
      if (ctx.schema.compat)
        flowIndentCheck(bm.indent, key, onError);
      ctx.atKey = false;
      if (mapIncludes(ctx, map.items, keyNode))
        onError(keyStart, "DUPLICATE_KEY", "Map keys must be unique");
      const valueProps = resolveProps(sep ?? [], {
        indicator: "map-value-ind",
        next: value,
        offset: keyNode.range[2],
        onError,
        parentIndent: bm.indent,
        startOnNewline: !key || key.type === "block-scalar"
      });
      offset = valueProps.end;
      if (valueProps.found) {
        if (implicitKey) {
          if (value?.type === "block-map" && !valueProps.hasNewline)
            onError(offset, "BLOCK_AS_IMPLICIT_KEY", "Nested mappings are not allowed in compact mappings");
          if (ctx.options.strict && keyProps.start < valueProps.found.offset - 1024)
            onError(keyNode.range, "KEY_OVER_1024_CHARS", "The : indicator must be at most 1024 chars after the start of an implicit block mapping key");
        }
        const valueNode = value ? composeNode(ctx, value, valueProps, onError) : composeEmptyNode(ctx, offset, sep, null, valueProps, onError);
        if (ctx.schema.compat)
          flowIndentCheck(bm.indent, value, onError);
        offset = valueNode.range[2];
        const pair = new Pair(keyNode, valueNode);
        if (ctx.options.keepSourceTokens)
          pair.srcToken = collItem;
        map.items.push(pair);
      } else {
        if (implicitKey)
          onError(keyNode.range, "MISSING_CHAR", "Implicit map keys need to be followed by map values");
        if (valueProps.comment) {
          if (keyNode.comment)
            keyNode.comment += `
` + valueProps.comment;
          else
            keyNode.comment = valueProps.comment;
        }
        const pair = new Pair(keyNode);
        if (ctx.options.keepSourceTokens)
          pair.srcToken = collItem;
        map.items.push(pair);
      }
    }
    if (commentEnd && commentEnd < offset)
      onError(commentEnd, "IMPOSSIBLE", "Map comment with trailing content");
    map.range = [bm.offset, offset, commentEnd ?? offset];
    return map;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/resolve-block-seq.js
  function resolveBlockSeq({ composeNode, composeEmptyNode }, ctx, bs, onError, tag) {
    const NodeClass = tag?.nodeClass ?? YAMLSeq;
    const seq = new NodeClass(ctx.schema);
    if (ctx.atRoot)
      ctx.atRoot = false;
    if (ctx.atKey)
      ctx.atKey = false;
    let offset = bs.offset;
    let commentEnd = null;
    for (const { start, value } of bs.items) {
      const props = resolveProps(start, {
        indicator: "seq-item-ind",
        next: value,
        offset,
        onError,
        parentIndent: bs.indent,
        startOnNewline: true
      });
      if (!props.found) {
        if (props.anchor || props.tag || value) {
          if (value?.type === "block-seq")
            onError(props.end, "BAD_INDENT", "All sequence items must start at the same column");
          else
            onError(offset, "MISSING_CHAR", "Sequence item without - indicator");
        } else {
          commentEnd = props.end;
          if (props.comment)
            seq.comment = props.comment;
          continue;
        }
      }
      const node = value ? composeNode(ctx, value, props, onError) : composeEmptyNode(ctx, props.end, start, null, props, onError);
      if (ctx.schema.compat)
        flowIndentCheck(bs.indent, value, onError);
      offset = node.range[2];
      seq.items.push(node);
    }
    seq.range = [bs.offset, offset, commentEnd ?? offset];
    return seq;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/resolve-end.js
  function resolveEnd(end, offset, reqSpace, onError) {
    let comment = "";
    if (end) {
      let hasSpace = false;
      let sep = "";
      for (const token of end) {
        const { source, type } = token;
        switch (type) {
          case "space":
            hasSpace = true;
            break;
          case "comment": {
            if (reqSpace && !hasSpace)
              onError(token, "MISSING_CHAR", "Comments must be separated from other tokens by white space characters");
            const cb = source.substring(1) || " ";
            if (!comment)
              comment = cb;
            else
              comment += sep + cb;
            sep = "";
            break;
          }
          case "newline":
            if (comment)
              sep += source;
            hasSpace = true;
            break;
          default:
            onError(token, "UNEXPECTED_TOKEN", `Unexpected ${type} at node end`);
        }
        offset += source.length;
      }
    }
    return { comment, offset };
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/resolve-flow-collection.js
  var blockMsg = "Block collections are not allowed within flow collections";
  var isBlock = (token) => token && (token.type === "block-map" || token.type === "block-seq");
  function resolveFlowCollection({ composeNode, composeEmptyNode }, ctx, fc, onError, tag) {
    const isMap = fc.start.source === "{";
    const fcName = isMap ? "flow map" : "flow sequence";
    const NodeClass = tag?.nodeClass ?? (isMap ? YAMLMap : YAMLSeq);
    const coll = new NodeClass(ctx.schema);
    coll.flow = true;
    const atRoot = ctx.atRoot;
    if (atRoot)
      ctx.atRoot = false;
    if (ctx.atKey)
      ctx.atKey = false;
    let offset = fc.offset + fc.start.source.length;
    for (let i = 0;i < fc.items.length; ++i) {
      const collItem = fc.items[i];
      const { start, key, sep, value } = collItem;
      const props = resolveProps(start, {
        flow: fcName,
        indicator: "explicit-key-ind",
        next: key ?? sep?.[0],
        offset,
        onError,
        parentIndent: fc.indent,
        startOnNewline: false
      });
      if (!props.found) {
        if (!props.anchor && !props.tag && !sep && !value) {
          if (i === 0 && props.comma)
            onError(props.comma, "UNEXPECTED_TOKEN", `Unexpected , in ${fcName}`);
          else if (i < fc.items.length - 1)
            onError(props.start, "UNEXPECTED_TOKEN", `Unexpected empty item in ${fcName}`);
          if (props.comment) {
            if (coll.comment)
              coll.comment += `
` + props.comment;
            else
              coll.comment = props.comment;
          }
          offset = props.end;
          continue;
        }
        if (!isMap && ctx.options.strict && containsNewline(key))
          onError(key, "MULTILINE_IMPLICIT_KEY", "Implicit keys of flow sequence pairs need to be on a single line");
      }
      if (i === 0) {
        if (props.comma)
          onError(props.comma, "UNEXPECTED_TOKEN", `Unexpected , in ${fcName}`);
      } else {
        if (!props.comma)
          onError(props.start, "MISSING_CHAR", `Missing , between ${fcName} items`);
        if (props.comment) {
          let prevItemComment = "";
          loop:
            for (const st of start) {
              switch (st.type) {
                case "comma":
                case "space":
                  break;
                case "comment":
                  prevItemComment = st.source.substring(1);
                  break loop;
                default:
                  break loop;
              }
            }
          if (prevItemComment) {
            let prev = coll.items[coll.items.length - 1];
            if (isPair(prev))
              prev = prev.value ?? prev.key;
            if (prev.comment)
              prev.comment += `
` + prevItemComment;
            else
              prev.comment = prevItemComment;
            props.comment = props.comment.substring(prevItemComment.length + 1);
          }
        }
      }
      if (!isMap && !sep && !props.found) {
        const valueNode = value ? composeNode(ctx, value, props, onError) : composeEmptyNode(ctx, props.end, sep, null, props, onError);
        coll.items.push(valueNode);
        offset = valueNode.range[2];
        if (isBlock(value))
          onError(valueNode.range, "BLOCK_IN_FLOW", blockMsg);
      } else {
        ctx.atKey = true;
        const keyStart = props.end;
        const keyNode = key ? composeNode(ctx, key, props, onError) : composeEmptyNode(ctx, keyStart, start, null, props, onError);
        if (isBlock(key))
          onError(keyNode.range, "BLOCK_IN_FLOW", blockMsg);
        ctx.atKey = false;
        const valueProps = resolveProps(sep ?? [], {
          flow: fcName,
          indicator: "map-value-ind",
          next: value,
          offset: keyNode.range[2],
          onError,
          parentIndent: fc.indent,
          startOnNewline: false
        });
        if (valueProps.found) {
          if (!isMap && !props.found && ctx.options.strict) {
            if (sep)
              for (const st of sep) {
                if (st === valueProps.found)
                  break;
                if (st.type === "newline") {
                  onError(st, "MULTILINE_IMPLICIT_KEY", "Implicit keys of flow sequence pairs need to be on a single line");
                  break;
                }
              }
            if (props.start < valueProps.found.offset - 1024)
              onError(valueProps.found, "KEY_OVER_1024_CHARS", "The : indicator must be at most 1024 chars after the start of an implicit flow sequence key");
          }
        } else if (value) {
          if ("source" in value && value.source?.[0] === ":")
            onError(value, "MISSING_CHAR", `Missing space after : in ${fcName}`);
          else
            onError(valueProps.start, "MISSING_CHAR", `Missing , or : between ${fcName} items`);
        }
        const valueNode = value ? composeNode(ctx, value, valueProps, onError) : valueProps.found ? composeEmptyNode(ctx, valueProps.end, sep, null, valueProps, onError) : null;
        if (valueNode) {
          if (isBlock(value))
            onError(valueNode.range, "BLOCK_IN_FLOW", blockMsg);
        } else if (valueProps.comment) {
          if (keyNode.comment)
            keyNode.comment += `
` + valueProps.comment;
          else
            keyNode.comment = valueProps.comment;
        }
        const pair = new Pair(keyNode, valueNode);
        if (ctx.options.keepSourceTokens)
          pair.srcToken = collItem;
        if (isMap) {
          const map = coll;
          if (mapIncludes(ctx, map.items, keyNode))
            onError(keyStart, "DUPLICATE_KEY", "Map keys must be unique");
          map.items.push(pair);
        } else {
          const map = new YAMLMap(ctx.schema);
          map.flow = true;
          map.items.push(pair);
          const endRange = (valueNode ?? keyNode).range;
          map.range = [keyNode.range[0], endRange[1], endRange[2]];
          coll.items.push(map);
        }
        offset = valueNode ? valueNode.range[2] : valueProps.end;
      }
    }
    const expectedEnd = isMap ? "}" : "]";
    const [ce, ...ee] = fc.end;
    let cePos = offset;
    if (ce?.source === expectedEnd)
      cePos = ce.offset + ce.source.length;
    else {
      const name = fcName[0].toUpperCase() + fcName.substring(1);
      const msg = atRoot ? `${name} must end with a ${expectedEnd}` : `${name} in block collection must be sufficiently indented and end with a ${expectedEnd}`;
      onError(offset, atRoot ? "MISSING_CHAR" : "BAD_INDENT", msg);
      if (ce && ce.source.length !== 1)
        ee.unshift(ce);
    }
    if (ee.length > 0) {
      const end = resolveEnd(ee, cePos, ctx.options.strict, onError);
      if (end.comment) {
        if (coll.comment)
          coll.comment += `
` + end.comment;
        else
          coll.comment = end.comment;
      }
      coll.range = [fc.offset, cePos, end.offset];
    } else {
      coll.range = [fc.offset, cePos, cePos];
    }
    return coll;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/compose-collection.js
  function resolveCollection(CN, ctx, token, onError, tagName, tag) {
    const coll = token.type === "block-map" ? resolveBlockMap(CN, ctx, token, onError, tag) : token.type === "block-seq" ? resolveBlockSeq(CN, ctx, token, onError, tag) : resolveFlowCollection(CN, ctx, token, onError, tag);
    const Coll = coll.constructor;
    if (tagName === "!" || tagName === Coll.tagName) {
      coll.tag = Coll.tagName;
      return coll;
    }
    if (tagName)
      coll.tag = tagName;
    return coll;
  }
  function composeCollection(CN, ctx, token, props, onError) {
    const tagToken = props.tag;
    const tagName = !tagToken ? null : ctx.directives.tagName(tagToken.source, (msg) => onError(tagToken, "TAG_RESOLVE_FAILED", msg));
    if (token.type === "block-seq") {
      const { anchor, newlineAfterProp: nl } = props;
      const lastProp = anchor && tagToken ? anchor.offset > tagToken.offset ? anchor : tagToken : anchor ?? tagToken;
      if (lastProp && (!nl || nl.offset < lastProp.offset)) {
        const message = "Missing newline after block sequence props";
        onError(lastProp, "MISSING_CHAR", message);
      }
    }
    const expType = token.type === "block-map" ? "map" : token.type === "block-seq" ? "seq" : token.start.source === "{" ? "map" : "seq";
    if (!tagToken || !tagName || tagName === "!" || tagName === YAMLMap.tagName && expType === "map" || tagName === YAMLSeq.tagName && expType === "seq") {
      return resolveCollection(CN, ctx, token, onError, tagName);
    }
    let tag = ctx.schema.tags.find((t) => t.tag === tagName && t.collection === expType);
    if (!tag) {
      const kt = ctx.schema.knownTags[tagName];
      if (kt?.collection === expType) {
        ctx.schema.tags.push(Object.assign({}, kt, { default: false }));
        tag = kt;
      } else {
        if (kt) {
          onError(tagToken, "BAD_COLLECTION_TYPE", `${kt.tag} used for ${expType} collection, but expects ${kt.collection ?? "scalar"}`, true);
        } else {
          onError(tagToken, "TAG_RESOLVE_FAILED", `Unresolved tag: ${tagName}`, true);
        }
        return resolveCollection(CN, ctx, token, onError, tagName);
      }
    }
    const coll = resolveCollection(CN, ctx, token, onError, tagName, tag);
    const res = tag.resolve?.(coll, (msg) => onError(tagToken, "TAG_RESOLVE_FAILED", msg), ctx.options) ?? coll;
    const node = isNode(res) ? res : new Scalar(res);
    node.range = coll.range;
    node.tag = tagName;
    if (tag?.format)
      node.format = tag.format;
    return node;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/resolve-block-scalar.js
  function resolveBlockScalar(ctx, scalar, onError) {
    const start = scalar.offset;
    const header = parseBlockScalarHeader(scalar, ctx.options.strict, onError);
    if (!header)
      return { value: "", type: null, comment: "", range: [start, start, start] };
    const type = header.mode === ">" ? Scalar.BLOCK_FOLDED : Scalar.BLOCK_LITERAL;
    const lines = scalar.source ? splitLines(scalar.source) : [];
    let chompStart = lines.length;
    for (let i = lines.length - 1;i >= 0; --i) {
      const content = lines[i][1];
      if (content === "" || content === "\r")
        chompStart = i;
      else
        break;
    }
    if (chompStart === 0) {
      const value = header.chomp === "+" && lines.length > 0 ? `
`.repeat(Math.max(1, lines.length - 1)) : "";
      let end = start + header.length;
      if (scalar.source)
        end += scalar.source.length;
      return { value, type, comment: header.comment, range: [start, end, end] };
    }
    let trimIndent = scalar.indent + header.indent;
    let offset = scalar.offset + header.length;
    let contentStart = 0;
    for (let i = 0;i < chompStart; ++i) {
      const [indent, content] = lines[i];
      if (content === "" || content === "\r") {
        if (header.indent === 0 && indent.length > trimIndent)
          trimIndent = indent.length;
      } else {
        if (indent.length < trimIndent) {
          const message = "Block scalars with more-indented leading empty lines must use an explicit indentation indicator";
          onError(offset + indent.length, "MISSING_CHAR", message);
        }
        if (header.indent === 0)
          trimIndent = indent.length;
        contentStart = i;
        if (trimIndent === 0 && !ctx.atRoot) {
          const message = "Block scalar values in collections must be indented";
          onError(offset, "BAD_INDENT", message);
        }
        break;
      }
      offset += indent.length + content.length + 1;
    }
    for (let i = lines.length - 1;i >= chompStart; --i) {
      if (lines[i][0].length > trimIndent)
        chompStart = i + 1;
    }
    let value = "";
    let sep = "";
    let prevMoreIndented = false;
    for (let i = 0;i < contentStart; ++i)
      value += lines[i][0].slice(trimIndent) + `
`;
    for (let i = contentStart;i < chompStart; ++i) {
      let [indent, content] = lines[i];
      offset += indent.length + content.length + 1;
      const crlf = content[content.length - 1] === "\r";
      if (crlf)
        content = content.slice(0, -1);
      if (content && indent.length < trimIndent) {
        const src = header.indent ? "explicit indentation indicator" : "first line";
        const message = `Block scalar lines must not be less indented than their ${src}`;
        onError(offset - content.length - (crlf ? 2 : 1), "BAD_INDENT", message);
        indent = "";
      }
      if (type === Scalar.BLOCK_LITERAL) {
        value += sep + indent.slice(trimIndent) + content;
        sep = `
`;
      } else if (indent.length > trimIndent || content[0] === "\t") {
        if (sep === " ")
          sep = `
`;
        else if (!prevMoreIndented && sep === `
`)
          sep = `

`;
        value += sep + indent.slice(trimIndent) + content;
        sep = `
`;
        prevMoreIndented = true;
      } else if (content === "") {
        if (sep === `
`)
          value += `
`;
        else
          sep = `
`;
      } else {
        value += sep + content;
        sep = " ";
        prevMoreIndented = false;
      }
    }
    switch (header.chomp) {
      case "-":
        break;
      case "+":
        for (let i = chompStart;i < lines.length; ++i)
          value += `
` + lines[i][0].slice(trimIndent);
        if (value[value.length - 1] !== `
`)
          value += `
`;
        break;
      default:
        value += `
`;
    }
    const end = start + header.length + scalar.source.length;
    return { value, type, comment: header.comment, range: [start, end, end] };
  }
  function parseBlockScalarHeader({ offset, props }, strict, onError) {
    if (props[0].type !== "block-scalar-header") {
      onError(props[0], "IMPOSSIBLE", "Block scalar header not found");
      return null;
    }
    const { source } = props[0];
    const mode = source[0];
    let indent = 0;
    let chomp = "";
    let error = -1;
    for (let i = 1;i < source.length; ++i) {
      const ch = source[i];
      if (!chomp && (ch === "-" || ch === "+"))
        chomp = ch;
      else {
        const n = Number(ch);
        if (!indent && n)
          indent = n;
        else if (error === -1)
          error = offset + i;
      }
    }
    if (error !== -1)
      onError(error, "UNEXPECTED_TOKEN", `Block scalar header includes extra characters: ${source}`);
    let hasSpace = false;
    let comment = "";
    let length = source.length;
    for (let i = 1;i < props.length; ++i) {
      const token = props[i];
      switch (token.type) {
        case "space":
          hasSpace = true;
        case "newline":
          length += token.source.length;
          break;
        case "comment":
          if (strict && !hasSpace) {
            const message = "Comments must be separated from other tokens by white space characters";
            onError(token, "MISSING_CHAR", message);
          }
          length += token.source.length;
          comment = token.source.substring(1);
          break;
        case "error":
          onError(token, "UNEXPECTED_TOKEN", token.message);
          length += token.source.length;
          break;
        default: {
          const message = `Unexpected token in block scalar header: ${token.type}`;
          onError(token, "UNEXPECTED_TOKEN", message);
          const ts = token.source;
          if (ts && typeof ts === "string")
            length += ts.length;
        }
      }
    }
    return { mode, indent, chomp, comment, length };
  }
  function splitLines(source) {
    const split = source.split(/\n( *)/);
    const first = split[0];
    const m = first.match(/^( *)/);
    const line0 = m?.[1] ? [m[1], first.slice(m[1].length)] : ["", first];
    const lines = [line0];
    for (let i = 1;i < split.length; i += 2)
      lines.push([split[i], split[i + 1]]);
    return lines;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/resolve-flow-scalar.js
  function resolveFlowScalar(scalar, strict, onError) {
    const { offset, type, source, end } = scalar;
    let _type;
    let value;
    const _onError = (rel, code, msg) => onError(offset + rel, code, msg);
    switch (type) {
      case "scalar":
        _type = Scalar.PLAIN;
        value = plainValue(source, _onError);
        break;
      case "single-quoted-scalar":
        _type = Scalar.QUOTE_SINGLE;
        value = singleQuotedValue(source, _onError);
        break;
      case "double-quoted-scalar":
        _type = Scalar.QUOTE_DOUBLE;
        value = doubleQuotedValue(source, _onError);
        break;
      default:
        onError(scalar, "UNEXPECTED_TOKEN", `Expected a flow scalar value, but found: ${type}`);
        return {
          value: "",
          type: null,
          comment: "",
          range: [offset, offset + source.length, offset + source.length]
        };
    }
    const valueEnd = offset + source.length;
    const re = resolveEnd(end, valueEnd, strict, onError);
    return {
      value,
      type: _type,
      comment: re.comment,
      range: [offset, valueEnd, re.offset]
    };
  }
  function plainValue(source, onError) {
    let badChar = "";
    switch (source[0]) {
      case "\t":
        badChar = "a tab character";
        break;
      case ",":
        badChar = "flow indicator character ,";
        break;
      case "%":
        badChar = "directive indicator character %";
        break;
      case "|":
      case ">": {
        badChar = `block scalar indicator ${source[0]}`;
        break;
      }
      case "@":
      case "`": {
        badChar = `reserved character ${source[0]}`;
        break;
      }
    }
    if (badChar)
      onError(0, "BAD_SCALAR_START", `Plain value cannot start with ${badChar}`);
    return foldLines(source);
  }
  function singleQuotedValue(source, onError) {
    if (source[source.length - 1] !== "'" || source.length === 1)
      onError(source.length, "MISSING_CHAR", "Missing closing 'quote");
    return foldLines(source.slice(1, -1)).replace(/''/g, "'");
  }
  function foldLines(source) {
    let first, line;
    try {
      first = new RegExp(`(.*?)(?<![ 	])[ 	]*\r?
`, "sy");
      line = new RegExp(`[ 	]*(.*?)(?:(?<![ 	])[ 	]*)?\r?
`, "sy");
    } catch {
      first = /(.*?)[ \t]*\r?\n/sy;
      line = /[ \t]*(.*?)[ \t]*\r?\n/sy;
    }
    let match = first.exec(source);
    if (!match)
      return source;
    let res = match[1];
    let sep = " ";
    let pos = first.lastIndex;
    line.lastIndex = pos;
    while (match = line.exec(source)) {
      if (match[1] === "") {
        if (sep === `
`)
          res += sep;
        else
          sep = `
`;
      } else {
        res += sep + match[1];
        sep = " ";
      }
      pos = line.lastIndex;
    }
    const last = /[ \t]*(.*)/sy;
    last.lastIndex = pos;
    match = last.exec(source);
    return res + sep + (match?.[1] ?? "");
  }
  function doubleQuotedValue(source, onError) {
    let res = "";
    for (let i = 1;i < source.length - 1; ++i) {
      const ch = source[i];
      if (ch === "\r" && source[i + 1] === `
`)
        continue;
      if (ch === `
`) {
        const { fold, offset } = foldNewline(source, i);
        res += fold;
        i = offset;
      } else if (ch === "\\") {
        let next = source[++i];
        const cc = escapeCodes[next];
        if (cc)
          res += cc;
        else if (next === `
`) {
          next = source[i + 1];
          while (next === " " || next === "\t")
            next = source[++i + 1];
        } else if (next === "\r" && source[i + 1] === `
`) {
          next = source[++i + 1];
          while (next === " " || next === "\t")
            next = source[++i + 1];
        } else if (next === "x" || next === "u" || next === "U") {
          const length = next === "x" ? 2 : next === "u" ? 4 : 8;
          res += parseCharCode(source, i + 1, length, onError);
          i += length;
        } else {
          const raw = source.substr(i - 1, 2);
          onError(i - 1, "BAD_DQ_ESCAPE", `Invalid escape sequence ${raw}`);
          res += raw;
        }
      } else if (ch === " " || ch === "\t") {
        const wsStart = i;
        let next = source[i + 1];
        while (next === " " || next === "\t")
          next = source[++i + 1];
        if (next !== `
` && !(next === "\r" && source[i + 2] === `
`))
          res += i > wsStart ? source.slice(wsStart, i + 1) : ch;
      } else {
        res += ch;
      }
    }
    if (source[source.length - 1] !== '"' || source.length === 1)
      onError(source.length, "MISSING_CHAR", 'Missing closing "quote');
    return res;
  }
  function foldNewline(source, offset) {
    let fold = "";
    let ch = source[offset + 1];
    while (ch === " " || ch === "\t" || ch === `
` || ch === "\r") {
      if (ch === "\r" && source[offset + 2] !== `
`)
        break;
      if (ch === `
`)
        fold += `
`;
      offset += 1;
      ch = source[offset + 1];
    }
    if (!fold)
      fold = " ";
    return { fold, offset };
  }
  var escapeCodes = {
    "0": "\x00",
    a: "\x07",
    b: "\b",
    e: "\x1B",
    f: "\f",
    n: `
`,
    r: "\r",
    t: "\t",
    v: "\v",
    N: "",
    _: " ",
    L: "\u2028",
    P: "\u2029",
    " ": " ",
    '"': '"',
    "/": "/",
    "\\": "\\",
    "\t": "\t"
  };
  function parseCharCode(source, offset, length, onError) {
    const cc = source.substr(offset, length);
    const ok = cc.length === length && /^[0-9a-fA-F]+$/.test(cc);
    const code = ok ? parseInt(cc, 16) : NaN;
    try {
      return String.fromCodePoint(code);
    } catch {
      const raw = source.substr(offset - 2, length + 2);
      onError(offset - 2, "BAD_DQ_ESCAPE", `Invalid escape sequence ${raw}`);
      return raw;
    }
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/compose-scalar.js
  function composeScalar(ctx, token, tagToken, onError) {
    const { value, type, comment, range } = token.type === "block-scalar" ? resolveBlockScalar(ctx, token, onError) : resolveFlowScalar(token, ctx.options.strict, onError);
    const tagName = tagToken ? ctx.directives.tagName(tagToken.source, (msg) => onError(tagToken, "TAG_RESOLVE_FAILED", msg)) : null;
    let tag;
    if (ctx.options.stringKeys && ctx.atKey) {
      tag = ctx.schema[SCALAR];
    } else if (tagName)
      tag = findScalarTagByName(ctx.schema, value, tagName, tagToken, onError);
    else if (token.type === "scalar")
      tag = findScalarTagByTest(ctx, value, token, onError);
    else
      tag = ctx.schema[SCALAR];
    let scalar;
    try {
      const res = tag.resolve(value, (msg) => onError(tagToken ?? token, "TAG_RESOLVE_FAILED", msg), ctx.options);
      scalar = isScalar(res) ? res : new Scalar(res);
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      onError(tagToken ?? token, "TAG_RESOLVE_FAILED", msg);
      scalar = new Scalar(value);
    }
    scalar.range = range;
    scalar.source = value;
    if (type)
      scalar.type = type;
    if (tagName)
      scalar.tag = tagName;
    if (tag.format)
      scalar.format = tag.format;
    if (comment)
      scalar.comment = comment;
    return scalar;
  }
  function findScalarTagByName(schema, value, tagName, tagToken, onError) {
    if (tagName === "!")
      return schema[SCALAR];
    const matchWithTest = [];
    for (const tag of schema.tags) {
      if (!tag.collection && tag.tag === tagName) {
        if (tag.default && tag.test)
          matchWithTest.push(tag);
        else
          return tag;
      }
    }
    for (const tag of matchWithTest)
      if (tag.test?.test(value))
        return tag;
    const kt = schema.knownTags[tagName];
    if (kt && !kt.collection) {
      schema.tags.push(Object.assign({}, kt, { default: false, test: undefined }));
      return kt;
    }
    onError(tagToken, "TAG_RESOLVE_FAILED", `Unresolved tag: ${tagName}`, tagName !== "tag:yaml.org,2002:str");
    return schema[SCALAR];
  }
  function findScalarTagByTest({ atKey, directives, schema }, value, token, onError) {
    const tag = schema.tags.find((tag) => (tag.default === true || atKey && tag.default === "key") && tag.test?.test(value)) || schema[SCALAR];
    if (schema.compat) {
      const compat = schema.compat.find((tag) => tag.default && tag.test?.test(value)) ?? schema[SCALAR];
      if (tag.tag !== compat.tag) {
        const ts = directives.tagString(tag.tag);
        const cs = directives.tagString(compat.tag);
        const msg = `Value may be parsed as either ${ts} or ${cs}`;
        onError(token, "TAG_RESOLVE_FAILED", msg, true);
      }
    }
    return tag;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/util-empty-scalar-position.js
  function emptyScalarPosition(offset, before, pos) {
    if (before) {
      pos ?? (pos = before.length);
      for (let i = pos - 1;i >= 0; --i) {
        let st = before[i];
        switch (st.type) {
          case "space":
          case "comment":
          case "newline":
            offset -= st.source.length;
            continue;
        }
        st = before[++i];
        while (st?.type === "space") {
          offset += st.source.length;
          st = before[++i];
        }
        break;
      }
    }
    return offset;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/compose-node.js
  var CN = { composeNode, composeEmptyNode };
  function composeNode(ctx, token, props, onError) {
    const atKey = ctx.atKey;
    const { spaceBefore, comment, anchor, tag } = props;
    let node;
    let isSrcToken = true;
    switch (token.type) {
      case "alias":
        node = composeAlias(ctx, token, onError);
        if (anchor || tag)
          onError(token, "ALIAS_PROPS", "An alias node must not specify any properties");
        break;
      case "scalar":
      case "single-quoted-scalar":
      case "double-quoted-scalar":
      case "block-scalar":
        node = composeScalar(ctx, token, tag, onError);
        if (anchor)
          node.anchor = anchor.source.substring(1);
        break;
      case "block-map":
      case "block-seq":
      case "flow-collection":
        try {
          node = composeCollection(CN, ctx, token, props, onError);
          if (anchor)
            node.anchor = anchor.source.substring(1);
        } catch (error) {
          const message = error instanceof Error ? error.message : String(error);
          onError(token, "RESOURCE_EXHAUSTION", message);
        }
        break;
      default: {
        const message = token.type === "error" ? token.message : `Unsupported token (type: ${token.type})`;
        onError(token, "UNEXPECTED_TOKEN", message);
        isSrcToken = false;
      }
    }
    node ?? (node = composeEmptyNode(ctx, token.offset, undefined, null, props, onError));
    if (anchor && node.anchor === "")
      onError(anchor, "BAD_ALIAS", "Anchor cannot be an empty string");
    if (atKey && ctx.options.stringKeys && (!isScalar(node) || typeof node.value !== "string" || node.tag && node.tag !== "tag:yaml.org,2002:str")) {
      const msg = "With stringKeys, all keys must be strings";
      onError(tag ?? token, "NON_STRING_KEY", msg);
    }
    if (spaceBefore)
      node.spaceBefore = true;
    if (comment) {
      if (token.type === "scalar" && token.source === "")
        node.comment = comment;
      else
        node.commentBefore = comment;
    }
    if (ctx.options.keepSourceTokens && isSrcToken)
      node.srcToken = token;
    return node;
  }
  function composeEmptyNode(ctx, offset, before, pos, { spaceBefore, comment, anchor, tag, end }, onError) {
    const token = {
      type: "scalar",
      offset: emptyScalarPosition(offset, before, pos),
      indent: -1,
      source: ""
    };
    const node = composeScalar(ctx, token, tag, onError);
    if (anchor) {
      node.anchor = anchor.source.substring(1);
      if (node.anchor === "")
        onError(anchor, "BAD_ALIAS", "Anchor cannot be an empty string");
    }
    if (spaceBefore)
      node.spaceBefore = true;
    if (comment) {
      node.comment = comment;
      node.range[2] = end;
    }
    return node;
  }
  function composeAlias({ options }, { offset, source, end }, onError) {
    const alias = new Alias(source.substring(1));
    if (alias.source === "")
      onError(offset, "BAD_ALIAS", "Alias cannot be an empty string");
    if (alias.source.endsWith(":"))
      onError(offset + source.length - 1, "BAD_ALIAS", "Alias ending in : is ambiguous", true);
    const valueEnd = offset + source.length;
    const re = resolveEnd(end, valueEnd, options.strict, onError);
    alias.range = [offset, valueEnd, re.offset];
    if (re.comment)
      alias.comment = re.comment;
    return alias;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/compose-doc.js
  function composeDoc(options, directives, { offset, start, value, end }, onError) {
    const opts = Object.assign({ _directives: directives }, options);
    const doc = new Document(undefined, opts);
    const ctx = {
      atKey: false,
      atRoot: true,
      directives: doc.directives,
      options: doc.options,
      schema: doc.schema
    };
    const props = resolveProps(start, {
      indicator: "doc-start",
      next: value ?? end?.[0],
      offset,
      onError,
      parentIndent: 0,
      startOnNewline: true
    });
    if (props.found) {
      doc.directives.docStart = true;
      if (value && (value.type === "block-map" || value.type === "block-seq") && !props.hasNewline)
        onError(props.end, "MISSING_CHAR", "Block collection cannot start on same line with directives-end marker");
    }
    doc.contents = value ? composeNode(ctx, value, props, onError) : composeEmptyNode(ctx, props.end, start, null, props, onError);
    const contentEnd = doc.contents.range[2];
    const re = resolveEnd(end, contentEnd, false, onError);
    if (re.comment)
      doc.comment = re.comment;
    doc.range = [offset, contentEnd, re.offset];
    return doc;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/compose/composer.js
  function getErrorPos(src) {
    if (typeof src === "number")
      return [src, src + 1];
    if (Array.isArray(src))
      return src.length === 2 ? src : [src[0], src[1]];
    const { offset, source } = src;
    return [offset, offset + (typeof source === "string" ? source.length : 1)];
  }
  function parsePrelude(prelude) {
    let comment = "";
    let atComment = false;
    let afterEmptyLine = false;
    for (let i = 0;i < prelude.length; ++i) {
      const source = prelude[i];
      switch (source[0]) {
        case "#":
          comment += (comment === "" ? "" : afterEmptyLine ? `

` : `
`) + (source.substring(1) || " ");
          atComment = true;
          afterEmptyLine = false;
          break;
        case "%":
          if (prelude[i + 1]?.[0] !== "#")
            i += 1;
          atComment = false;
          break;
        default:
          if (!atComment)
            afterEmptyLine = true;
          atComment = false;
      }
    }
    return { comment, afterEmptyLine };
  }

  class Composer {
    constructor(options = {}) {
      this.doc = null;
      this.atDirectives = false;
      this.prelude = [];
      this.errors = [];
      this.warnings = [];
      this.onError = (source, code, message, warning) => {
        const pos = getErrorPos(source);
        if (warning)
          this.warnings.push(new YAMLWarning(pos, code, message));
        else
          this.errors.push(new YAMLParseError(pos, code, message));
      };
      this.directives = new Directives({ version: options.version || "1.2" });
      this.options = options;
    }
    decorate(doc, afterDoc) {
      const { comment, afterEmptyLine } = parsePrelude(this.prelude);
      if (comment) {
        const dc = doc.contents;
        if (afterDoc) {
          doc.comment = doc.comment ? `${doc.comment}
${comment}` : comment;
        } else if (afterEmptyLine || doc.directives.docStart || !dc) {
          doc.commentBefore = comment;
        } else if (isCollection(dc) && !dc.flow && dc.items.length > 0) {
          let it = dc.items[0];
          if (isPair(it))
            it = it.key;
          const cb = it.commentBefore;
          it.commentBefore = cb ? `${comment}
${cb}` : comment;
        } else {
          const cb = dc.commentBefore;
          dc.commentBefore = cb ? `${comment}
${cb}` : comment;
        }
      }
      if (afterDoc) {
        for (let i = 0;i < this.errors.length; ++i)
          doc.errors.push(this.errors[i]);
        for (let i = 0;i < this.warnings.length; ++i)
          doc.warnings.push(this.warnings[i]);
      } else {
        doc.errors = this.errors;
        doc.warnings = this.warnings;
      }
      this.prelude = [];
      this.errors = [];
      this.warnings = [];
    }
    streamInfo() {
      return {
        comment: parsePrelude(this.prelude).comment,
        directives: this.directives,
        errors: this.errors,
        warnings: this.warnings
      };
    }
    *compose(tokens, forceDoc = false, endOffset = -1) {
      for (const token of tokens)
        yield* this.next(token);
      yield* this.end(forceDoc, endOffset);
    }
    *next(token) {
      switch (token.type) {
        case "directive":
          this.directives.add(token.source, (offset, message, warning) => {
            const pos = getErrorPos(token);
            pos[0] += offset;
            this.onError(pos, "BAD_DIRECTIVE", message, warning);
          });
          this.prelude.push(token.source);
          this.atDirectives = true;
          break;
        case "document": {
          const doc = composeDoc(this.options, this.directives, token, this.onError);
          if (this.atDirectives && !doc.directives.docStart)
            this.onError(token, "MISSING_CHAR", "Missing directives-end/doc-start indicator line");
          this.decorate(doc, false);
          if (this.doc)
            yield this.doc;
          this.doc = doc;
          this.atDirectives = false;
          break;
        }
        case "byte-order-mark":
        case "space":
          break;
        case "comment":
        case "newline":
          this.prelude.push(token.source);
          break;
        case "error": {
          const msg = token.source ? `${token.message}: ${JSON.stringify(token.source)}` : token.message;
          const error = new YAMLParseError(getErrorPos(token), "UNEXPECTED_TOKEN", msg);
          if (this.atDirectives || !this.doc)
            this.errors.push(error);
          else
            this.doc.errors.push(error);
          break;
        }
        case "doc-end": {
          if (!this.doc) {
            const msg = "Unexpected doc-end without preceding document";
            this.errors.push(new YAMLParseError(getErrorPos(token), "UNEXPECTED_TOKEN", msg));
            break;
          }
          this.doc.directives.docEnd = true;
          const end = resolveEnd(token.end, token.offset + token.source.length, this.doc.options.strict, this.onError);
          this.decorate(this.doc, true);
          if (end.comment) {
            const dc = this.doc.comment;
            this.doc.comment = dc ? `${dc}
${end.comment}` : end.comment;
          }
          this.doc.range[2] = end.offset;
          break;
        }
        default:
          this.errors.push(new YAMLParseError(getErrorPos(token), "UNEXPECTED_TOKEN", `Unsupported token ${token.type}`));
      }
    }
    *end(forceDoc = false, endOffset = -1) {
      if (this.doc) {
        this.decorate(this.doc, true);
        yield this.doc;
        this.doc = null;
      } else if (forceDoc) {
        const opts = Object.assign({ _directives: this.directives }, this.options);
        const doc = new Document(undefined, opts);
        if (this.atDirectives)
          this.onError(endOffset, "MISSING_CHAR", "Missing directives-end indicator line");
        doc.range = [0, endOffset, endOffset];
        this.decorate(doc, false);
        yield doc;
      }
    }
  }
  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/parse/cst-visit.js
  var BREAK2 = Symbol("break visit");
  var SKIP2 = Symbol("skip children");
  var REMOVE2 = Symbol("remove item");
  function visit2(cst, visitor) {
    if ("type" in cst && cst.type === "document")
      cst = { start: cst.start, value: cst.value };
    _visit(Object.freeze([]), cst, visitor);
  }
  visit2.BREAK = BREAK2;
  visit2.SKIP = SKIP2;
  visit2.REMOVE = REMOVE2;
  visit2.itemAtPath = (cst, path) => {
    let item = cst;
    for (const [field, index] of path) {
      const tok = item?.[field];
      if (tok && "items" in tok) {
        item = tok.items[index];
      } else
        return;
    }
    return item;
  };
  visit2.parentCollection = (cst, path) => {
    const parent = visit2.itemAtPath(cst, path.slice(0, -1));
    const field = path[path.length - 1][0];
    const coll = parent?.[field];
    if (coll && "items" in coll)
      return coll;
    throw new Error("Parent collection not found");
  };
  function _visit(path, item, visitor) {
    let ctrl = visitor(item, path);
    if (typeof ctrl === "symbol")
      return ctrl;
    for (const field of ["key", "value"]) {
      const token = item[field];
      if (token && "items" in token) {
        for (let i = 0;i < token.items.length; ++i) {
          const ci = _visit(Object.freeze(path.concat([[field, i]])), token.items[i], visitor);
          if (typeof ci === "number")
            i = ci - 1;
          else if (ci === BREAK2)
            return BREAK2;
          else if (ci === REMOVE2) {
            token.items.splice(i, 1);
            i -= 1;
          }
        }
        if (typeof ctrl === "function" && field === "key")
          ctrl = ctrl(item, path);
      }
    }
    return typeof ctrl === "function" ? ctrl(item, path) : ctrl;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/parse/cst.js
  var BOM = "\uFEFF";
  var DOCUMENT = "\x02";
  var FLOW_END = "\x18";
  var SCALAR2 = "\x1F";
  function tokenType(source) {
    switch (source) {
      case BOM:
        return "byte-order-mark";
      case DOCUMENT:
        return "doc-mode";
      case FLOW_END:
        return "flow-error-end";
      case SCALAR2:
        return "scalar";
      case "---":
        return "doc-start";
      case "...":
        return "doc-end";
      case "":
      case `
`:
      case `\r
`:
        return "newline";
      case "-":
        return "seq-item-ind";
      case "?":
        return "explicit-key-ind";
      case ":":
        return "map-value-ind";
      case "{":
        return "flow-map-start";
      case "}":
        return "flow-map-end";
      case "[":
        return "flow-seq-start";
      case "]":
        return "flow-seq-end";
      case ",":
        return "comma";
    }
    switch (source[0]) {
      case " ":
      case "\t":
        return "space";
      case "#":
        return "comment";
      case "%":
        return "directive-line";
      case "*":
        return "alias";
      case "&":
        return "anchor";
      case "!":
        return "tag";
      case "'":
        return "single-quoted-scalar";
      case '"':
        return "double-quoted-scalar";
      case "|":
      case ">":
        return "block-scalar-header";
    }
    return null;
  }

  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/parse/lexer.js
  function isEmpty(ch) {
    switch (ch) {
      case undefined:
      case " ":
      case `
`:
      case "\r":
      case "\t":
        return true;
      default:
        return false;
    }
  }
  var hexDigits = new Set("0123456789ABCDEFabcdef");
  var tagChars = new Set("0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz-#;/?:@&=+$_.!~*'()");
  var flowIndicatorChars = new Set(",[]{}");
  var invalidAnchorChars = new Set(` ,[]{}
\r	`);
  var isNotAnchorChar = (ch) => !ch || invalidAnchorChars.has(ch);

  class Lexer {
    constructor() {
      this.atEnd = false;
      this.blockScalarIndent = -1;
      this.blockScalarKeep = false;
      this.buffer = "";
      this.flowKey = false;
      this.flowLevel = 0;
      this.indentNext = 0;
      this.indentValue = 0;
      this.lineEndPos = null;
      this.next = null;
      this.pos = 0;
    }
    *lex(source, incomplete = false) {
      if (source) {
        if (typeof source !== "string")
          throw TypeError("source is not a string");
        this.buffer = this.buffer ? this.buffer + source : source;
        this.lineEndPos = null;
      }
      this.atEnd = !incomplete;
      let next = this.next ?? "stream";
      while (next && (incomplete || this.hasChars(1)))
        next = yield* this.parseNext(next);
    }
    atLineEnd() {
      let i = this.pos;
      let ch = this.buffer[i];
      while (ch === " " || ch === "\t")
        ch = this.buffer[++i];
      if (!ch || ch === "#" || ch === `
`)
        return true;
      if (ch === "\r")
        return this.buffer[i + 1] === `
`;
      return false;
    }
    charAt(n) {
      return this.buffer[this.pos + n];
    }
    continueScalar(offset) {
      let ch = this.buffer[offset];
      if (this.indentNext > 0) {
        let indent = 0;
        while (ch === " ")
          ch = this.buffer[++indent + offset];
        if (ch === "\r") {
          const next = this.buffer[indent + offset + 1];
          if (next === `
` || !next && !this.atEnd)
            return offset + indent + 1;
        }
        return ch === `
` || indent >= this.indentNext || !ch && !this.atEnd ? offset + indent : -1;
      }
      if (ch === "-" || ch === ".") {
        const dt = this.buffer.substr(offset, 3);
        if ((dt === "---" || dt === "...") && isEmpty(this.buffer[offset + 3]))
          return -1;
      }
      return offset;
    }
    getLine() {
      let end = this.lineEndPos;
      if (typeof end !== "number" || end !== -1 && end < this.pos) {
        end = this.buffer.indexOf(`
`, this.pos);
        this.lineEndPos = end;
      }
      if (end === -1)
        return this.atEnd ? this.buffer.substring(this.pos) : null;
      if (this.buffer[end - 1] === "\r")
        end -= 1;
      return this.buffer.substring(this.pos, end);
    }
    hasChars(n) {
      return this.pos + n <= this.buffer.length;
    }
    setNext(state) {
      this.buffer = this.buffer.substring(this.pos);
      this.pos = 0;
      this.lineEndPos = null;
      this.next = state;
      return null;
    }
    peek(n) {
      return this.buffer.substr(this.pos, n);
    }
    *parseNext(next) {
      switch (next) {
        case "stream":
          return yield* this.parseStream();
        case "line-start":
          return yield* this.parseLineStart();
        case "block-start":
          return yield* this.parseBlockStart();
        case "doc":
          return yield* this.parseDocument();
        case "flow":
          return yield* this.parseFlowCollection();
        case "quoted-scalar":
          return yield* this.parseQuotedScalar();
        case "block-scalar":
          return yield* this.parseBlockScalar();
        case "plain-scalar":
          return yield* this.parsePlainScalar();
      }
    }
    *parseStream() {
      let line = this.getLine();
      if (line === null)
        return this.setNext("stream");
      if (line[0] === BOM) {
        yield* this.pushCount(1);
        line = line.substring(1);
      }
      if (line[0] === "%") {
        let dirEnd = line.length;
        let cs = line.indexOf("#");
        while (cs !== -1) {
          const ch = line[cs - 1];
          if (ch === " " || ch === "\t") {
            dirEnd = cs - 1;
            break;
          } else {
            cs = line.indexOf("#", cs + 1);
          }
        }
        while (true) {
          const ch = line[dirEnd - 1];
          if (ch === " " || ch === "\t")
            dirEnd -= 1;
          else
            break;
        }
        const n = (yield* this.pushCount(dirEnd)) + (yield* this.pushSpaces(true));
        yield* this.pushCount(line.length - n);
        this.pushNewline();
        return "stream";
      }
      if (this.atLineEnd()) {
        const sp = yield* this.pushSpaces(true);
        yield* this.pushCount(line.length - sp);
        yield* this.pushNewline();
        return "stream";
      }
      yield DOCUMENT;
      return yield* this.parseLineStart();
    }
    *parseLineStart() {
      const ch = this.charAt(0);
      if (!ch && !this.atEnd)
        return this.setNext("line-start");
      if (ch === "-" || ch === ".") {
        if (!this.atEnd && !this.hasChars(4))
          return this.setNext("line-start");
        const s = this.peek(3);
        if ((s === "---" || s === "...") && isEmpty(this.charAt(3))) {
          yield* this.pushCount(3);
          this.indentValue = 0;
          this.indentNext = 0;
          return s === "---" ? "doc" : "stream";
        }
      }
      this.indentValue = yield* this.pushSpaces(false);
      if (this.indentNext > this.indentValue && !isEmpty(this.charAt(1)))
        this.indentNext = this.indentValue;
      return yield* this.parseBlockStart();
    }
    *parseBlockStart() {
      const [ch0, ch1] = this.peek(2);
      if (!ch1 && !this.atEnd)
        return this.setNext("block-start");
      if ((ch0 === "-" || ch0 === "?" || ch0 === ":") && isEmpty(ch1)) {
        const n = (yield* this.pushCount(1)) + (yield* this.pushSpaces(true));
        this.indentNext = this.indentValue + 1;
        this.indentValue += n;
        return "block-start";
      }
      return "doc";
    }
    *parseDocument() {
      yield* this.pushSpaces(true);
      const line = this.getLine();
      if (line === null)
        return this.setNext("doc");
      let n = yield* this.pushIndicators();
      switch (line[n]) {
        case "#":
          yield* this.pushCount(line.length - n);
        case undefined:
          yield* this.pushNewline();
          return yield* this.parseLineStart();
        case "{":
        case "[":
          yield* this.pushCount(1);
          this.flowKey = false;
          this.flowLevel = 1;
          return "flow";
        case "}":
        case "]":
          yield* this.pushCount(1);
          return "doc";
        case "*":
          yield* this.pushUntil(isNotAnchorChar);
          return "doc";
        case '"':
        case "'":
          return yield* this.parseQuotedScalar();
        case "|":
        case ">":
          n += yield* this.parseBlockScalarHeader();
          n += yield* this.pushSpaces(true);
          yield* this.pushCount(line.length - n);
          yield* this.pushNewline();
          return yield* this.parseBlockScalar();
        default:
          return yield* this.parsePlainScalar();
      }
    }
    *parseFlowCollection() {
      let nl, sp;
      let indent = -1;
      do {
        nl = yield* this.pushNewline();
        if (nl > 0) {
          sp = yield* this.pushSpaces(false);
          this.indentValue = indent = sp;
        } else {
          sp = 0;
        }
        sp += yield* this.pushSpaces(true);
      } while (nl + sp > 0);
      const line = this.getLine();
      if (line === null)
        return this.setNext("flow");
      if (indent !== -1 && indent < this.indentNext && line[0] !== "#" || indent === 0 && (line.startsWith("---") || line.startsWith("...")) && isEmpty(line[3])) {
        const atFlowEndMarker = indent === this.indentNext - 1 && this.flowLevel === 1 && (line[0] === "]" || line[0] === "}");
        if (!atFlowEndMarker) {
          this.flowLevel = 0;
          yield FLOW_END;
          return yield* this.parseLineStart();
        }
      }
      let n = 0;
      while (line[n] === ",") {
        n += yield* this.pushCount(1);
        n += yield* this.pushSpaces(true);
        this.flowKey = false;
      }
      n += yield* this.pushIndicators();
      switch (line[n]) {
        case undefined:
          return "flow";
        case "#":
          yield* this.pushCount(line.length - n);
          return "flow";
        case "{":
        case "[":
          yield* this.pushCount(1);
          this.flowKey = false;
          this.flowLevel += 1;
          return "flow";
        case "}":
        case "]":
          yield* this.pushCount(1);
          this.flowKey = true;
          this.flowLevel -= 1;
          return this.flowLevel ? "flow" : "doc";
        case "*":
          yield* this.pushUntil(isNotAnchorChar);
          return "flow";
        case '"':
        case "'":
          this.flowKey = true;
          return yield* this.parseQuotedScalar();
        case ":": {
          const next = this.charAt(1);
          if (this.flowKey || isEmpty(next) || next === ",") {
            this.flowKey = false;
            yield* this.pushCount(1);
            yield* this.pushSpaces(true);
            return "flow";
          }
        }
        default:
          this.flowKey = false;
          return yield* this.parsePlainScalar();
      }
    }
    *parseQuotedScalar() {
      const quote = this.charAt(0);
      let end = this.buffer.indexOf(quote, this.pos + 1);
      if (quote === "'") {
        while (end !== -1 && this.buffer[end + 1] === "'")
          end = this.buffer.indexOf("'", end + 2);
      } else {
        while (end !== -1) {
          let n = 0;
          while (this.buffer[end - 1 - n] === "\\")
            n += 1;
          if (n % 2 === 0)
            break;
          end = this.buffer.indexOf('"', end + 1);
        }
      }
      const qb = this.buffer.substring(0, end);
      let nl = qb.indexOf(`
`, this.pos);
      if (nl !== -1) {
        while (nl !== -1) {
          const cs = this.continueScalar(nl + 1);
          if (cs === -1)
            break;
          nl = qb.indexOf(`
`, cs);
        }
        if (nl !== -1) {
          end = nl - (qb[nl - 1] === "\r" ? 2 : 1);
        }
      }
      if (end === -1) {
        if (!this.atEnd)
          return this.setNext("quoted-scalar");
        end = this.buffer.length;
      }
      yield* this.pushToIndex(end + 1, false);
      return this.flowLevel ? "flow" : "doc";
    }
    *parseBlockScalarHeader() {
      this.blockScalarIndent = -1;
      this.blockScalarKeep = false;
      let i = this.pos;
      while (true) {
        const ch = this.buffer[++i];
        if (ch === "+")
          this.blockScalarKeep = true;
        else if (ch > "0" && ch <= "9")
          this.blockScalarIndent = Number(ch) - 1;
        else if (ch !== "-")
          break;
      }
      return yield* this.pushUntil((ch) => isEmpty(ch) || ch === "#");
    }
    *parseBlockScalar() {
      let nl = this.pos - 1;
      let indent = 0;
      let ch;
      loop:
        for (let i = this.pos;ch = this.buffer[i]; ++i) {
          switch (ch) {
            case " ":
              indent += 1;
              break;
            case `
`:
              nl = i;
              indent = 0;
              break;
            case "\r": {
              const next = this.buffer[i + 1];
              if (!next && !this.atEnd)
                return this.setNext("block-scalar");
              if (next === `
`)
                break;
            }
            default:
              break loop;
          }
        }
      if (!ch && !this.atEnd)
        return this.setNext("block-scalar");
      if (indent >= this.indentNext) {
        if (this.blockScalarIndent === -1)
          this.indentNext = indent;
        else {
          this.indentNext = this.blockScalarIndent + (this.indentNext === 0 ? 1 : this.indentNext);
        }
        do {
          const cs = this.continueScalar(nl + 1);
          if (cs === -1)
            break;
          nl = this.buffer.indexOf(`
`, cs);
        } while (nl !== -1);
        if (nl === -1) {
          if (!this.atEnd)
            return this.setNext("block-scalar");
          nl = this.buffer.length;
        }
      }
      let i = nl + 1;
      ch = this.buffer[i];
      while (ch === " ")
        ch = this.buffer[++i];
      if (ch === "\t") {
        while (ch === "\t" || ch === " " || ch === "\r" || ch === `
`)
          ch = this.buffer[++i];
        nl = i - 1;
      } else if (!this.blockScalarKeep) {
        do {
          let i = nl - 1;
          let ch = this.buffer[i];
          if (ch === "\r")
            ch = this.buffer[--i];
          const lastChar = i;
          while (ch === " ")
            ch = this.buffer[--i];
          if (ch === `
` && i >= this.pos && i + 1 + indent > lastChar)
            nl = i;
          else
            break;
        } while (true);
      }
      yield SCALAR2;
      yield* this.pushToIndex(nl + 1, true);
      return yield* this.parseLineStart();
    }
    *parsePlainScalar() {
      const inFlow = this.flowLevel > 0;
      let end = this.pos - 1;
      let i = this.pos - 1;
      let ch;
      while (ch = this.buffer[++i]) {
        if (ch === ":") {
          const next = this.buffer[i + 1];
          if (isEmpty(next) || inFlow && flowIndicatorChars.has(next))
            break;
          end = i;
        } else if (isEmpty(ch)) {
          let next = this.buffer[i + 1];
          if (ch === "\r") {
            if (next === `
`) {
              i += 1;
              ch = `
`;
              next = this.buffer[i + 1];
            } else
              end = i;
          }
          if (next === "#" || inFlow && flowIndicatorChars.has(next))
            break;
          if (ch === `
`) {
            const cs = this.continueScalar(i + 1);
            if (cs === -1)
              break;
            i = Math.max(i, cs - 2);
          }
        } else {
          if (inFlow && flowIndicatorChars.has(ch))
            break;
          end = i;
        }
      }
      if (!ch && !this.atEnd)
        return this.setNext("plain-scalar");
      yield SCALAR2;
      yield* this.pushToIndex(end + 1, true);
      return inFlow ? "flow" : "doc";
    }
    *pushCount(n) {
      if (n > 0) {
        yield this.buffer.substr(this.pos, n);
        this.pos += n;
        return n;
      }
      return 0;
    }
    *pushToIndex(i, allowEmpty) {
      const s = this.buffer.slice(this.pos, i);
      if (s) {
        yield s;
        this.pos += s.length;
        return s.length;
      } else if (allowEmpty)
        yield "";
      return 0;
    }
    *pushIndicators() {
      let n = 0;
      loop:
        while (true) {
          switch (this.charAt(0)) {
            case "!":
              n += yield* this.pushTag();
              n += yield* this.pushSpaces(true);
              continue loop;
            case "&":
              n += yield* this.pushUntil(isNotAnchorChar);
              n += yield* this.pushSpaces(true);
              continue loop;
            case "-":
            case "?":
            case ":": {
              const inFlow = this.flowLevel > 0;
              const ch1 = this.charAt(1);
              if (isEmpty(ch1) || inFlow && flowIndicatorChars.has(ch1)) {
                if (!inFlow)
                  this.indentNext = this.indentValue + 1;
                else if (this.flowKey)
                  this.flowKey = false;
                n += yield* this.pushCount(1);
                n += yield* this.pushSpaces(true);
                continue loop;
              }
            }
          }
          break loop;
        }
      return n;
    }
    *pushTag() {
      if (this.charAt(1) === "<") {
        let i = this.pos + 2;
        let ch = this.buffer[i];
        while (!isEmpty(ch) && ch !== ">")
          ch = this.buffer[++i];
        return yield* this.pushToIndex(ch === ">" ? i + 1 : i, false);
      } else {
        let i = this.pos + 1;
        let ch = this.buffer[i];
        while (ch) {
          if (tagChars.has(ch))
            ch = this.buffer[++i];
          else if (ch === "%" && hexDigits.has(this.buffer[i + 1]) && hexDigits.has(this.buffer[i + 2])) {
            ch = this.buffer[i += 3];
          } else
            break;
        }
        return yield* this.pushToIndex(i, false);
      }
    }
    *pushNewline() {
      const ch = this.buffer[this.pos];
      if (ch === `
`)
        return yield* this.pushCount(1);
      else if (ch === "\r" && this.charAt(1) === `
`)
        return yield* this.pushCount(2);
      else
        return 0;
    }
    *pushSpaces(allowTabs) {
      let i = this.pos - 1;
      let ch;
      do {
        ch = this.buffer[++i];
      } while (ch === " " || allowTabs && ch === "\t");
      const n = i - this.pos;
      if (n > 0) {
        yield this.buffer.substr(this.pos, n);
        this.pos = i;
      }
      return n;
    }
    *pushUntil(test) {
      let i = this.pos;
      let ch = this.buffer[i];
      while (!test(ch))
        ch = this.buffer[++i];
      return yield* this.pushToIndex(i, false);
    }
  }
  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/parse/line-counter.js
  class LineCounter {
    constructor() {
      this.lineStarts = [];
      this.addNewLine = (offset) => this.lineStarts.push(offset);
      this.linePos = (offset) => {
        let low = 0;
        let high = this.lineStarts.length;
        while (low < high) {
          const mid = low + high >> 1;
          if (this.lineStarts[mid] < offset)
            low = mid + 1;
          else
            high = mid;
        }
        if (this.lineStarts[low] === offset)
          return { line: low + 1, col: 1 };
        if (low === 0)
          return { line: 0, col: offset };
        const start = this.lineStarts[low - 1];
        return { line: low, col: offset - start + 1 };
      };
    }
  }
  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/parse/parser.js
  function includesToken(list, type) {
    for (let i = 0;i < list.length; ++i)
      if (list[i].type === type)
        return true;
    return false;
  }
  function findNonEmptyIndex(list) {
    for (let i = 0;i < list.length; ++i) {
      switch (list[i].type) {
        case "space":
        case "comment":
        case "newline":
          break;
        default:
          return i;
      }
    }
    return -1;
  }
  function isFlowToken(token) {
    switch (token?.type) {
      case "alias":
      case "scalar":
      case "single-quoted-scalar":
      case "double-quoted-scalar":
      case "flow-collection":
        return true;
      default:
        return false;
    }
  }
  function getPrevProps(parent) {
    switch (parent.type) {
      case "document":
        return parent.start;
      case "block-map": {
        const it = parent.items[parent.items.length - 1];
        return it.sep ?? it.start;
      }
      case "block-seq":
        return parent.items[parent.items.length - 1].start;
      default:
        return [];
    }
  }
  function getFirstKeyStartProps(prev) {
    if (prev.length === 0)
      return [];
    let i = prev.length;
    loop:
      while (--i >= 0) {
        switch (prev[i].type) {
          case "doc-start":
          case "explicit-key-ind":
          case "map-value-ind":
          case "seq-item-ind":
          case "newline":
            break loop;
        }
      }
    while (prev[++i]?.type === "space") {}
    return prev.splice(i, prev.length);
  }
  function arrayPushArray(target, source) {
    if (source.length < 1e5)
      Array.prototype.push.apply(target, source);
    else
      for (let i = 0;i < source.length; ++i)
        target.push(source[i]);
  }
  function fixFlowSeqItems(fc) {
    if (fc.start.type === "flow-seq-start") {
      for (const it of fc.items) {
        if (it.sep && !it.value && !includesToken(it.start, "explicit-key-ind") && !includesToken(it.sep, "map-value-ind")) {
          if (it.key)
            it.value = it.key;
          delete it.key;
          if (isFlowToken(it.value)) {
            if (it.value.end)
              arrayPushArray(it.value.end, it.sep);
            else
              it.value.end = it.sep;
          } else
            arrayPushArray(it.start, it.sep);
          delete it.sep;
        }
      }
    }
  }

  class Parser {
    constructor(onNewLine) {
      this.atNewLine = true;
      this.atScalar = false;
      this.indent = 0;
      this.offset = 0;
      this.onKeyLine = false;
      this.stack = [];
      this.source = "";
      this.type = "";
      this.lexer = new Lexer;
      this.onNewLine = onNewLine;
    }
    *parse(source, incomplete = false) {
      if (this.onNewLine && this.offset === 0)
        this.onNewLine(0);
      for (const lexeme of this.lexer.lex(source, incomplete))
        yield* this.next(lexeme);
      if (!incomplete)
        yield* this.end();
    }
    *next(source) {
      this.source = source;
      if (this.atScalar) {
        this.atScalar = false;
        yield* this.step();
        this.offset += source.length;
        return;
      }
      const type = tokenType(source);
      if (!type) {
        const message = `Not a YAML token: ${source}`;
        yield* this.pop({ type: "error", offset: this.offset, message, source });
        this.offset += source.length;
      } else if (type === "scalar") {
        this.atNewLine = false;
        this.atScalar = true;
        this.type = "scalar";
      } else {
        this.type = type;
        yield* this.step();
        switch (type) {
          case "newline":
            this.atNewLine = true;
            this.indent = 0;
            if (this.onNewLine)
              this.onNewLine(this.offset + source.length);
            break;
          case "space":
            if (this.atNewLine && source[0] === " ")
              this.indent += source.length;
            break;
          case "explicit-key-ind":
          case "map-value-ind":
          case "seq-item-ind":
            if (this.atNewLine)
              this.indent += source.length;
            break;
          case "doc-mode":
          case "flow-error-end":
            return;
          default:
            this.atNewLine = false;
        }
        this.offset += source.length;
      }
    }
    *end() {
      while (this.stack.length > 0)
        yield* this.pop();
    }
    get sourceToken() {
      const st = {
        type: this.type,
        offset: this.offset,
        indent: this.indent,
        source: this.source
      };
      return st;
    }
    *step() {
      const top = this.peek(1);
      if (this.type === "doc-end" && top?.type !== "doc-end") {
        while (this.stack.length > 0)
          yield* this.pop();
        this.stack.push({
          type: "doc-end",
          offset: this.offset,
          source: this.source
        });
        return;
      }
      if (!top)
        return yield* this.stream();
      switch (top.type) {
        case "document":
          return yield* this.document(top);
        case "alias":
        case "scalar":
        case "single-quoted-scalar":
        case "double-quoted-scalar":
          return yield* this.scalar(top);
        case "block-scalar":
          return yield* this.blockScalar(top);
        case "block-map":
          return yield* this.blockMap(top);
        case "block-seq":
          return yield* this.blockSequence(top);
        case "flow-collection":
          return yield* this.flowCollection(top);
        case "doc-end":
          return yield* this.documentEnd(top);
      }
      yield* this.pop();
    }
    peek(n) {
      return this.stack[this.stack.length - n];
    }
    *pop(error) {
      const token = error ?? this.stack.pop();
      if (!token) {
        const message = "Tried to pop an empty stack";
        yield { type: "error", offset: this.offset, source: "", message };
      } else if (this.stack.length === 0) {
        yield token;
      } else {
        const top = this.peek(1);
        if (token.type === "block-scalar") {
          token.indent = "indent" in top ? top.indent : 0;
        } else if (token.type === "flow-collection" && top.type === "document") {
          token.indent = 0;
        }
        if (token.type === "flow-collection")
          fixFlowSeqItems(token);
        switch (top.type) {
          case "document":
            top.value = token;
            break;
          case "block-scalar":
            top.props.push(token);
            break;
          case "block-map": {
            const it = top.items[top.items.length - 1];
            if (it.value) {
              top.items.push({ start: [], key: token, sep: [] });
              this.onKeyLine = true;
              return;
            } else if (it.sep) {
              it.value = token;
            } else {
              Object.assign(it, { key: token, sep: [] });
              this.onKeyLine = !it.explicitKey;
              return;
            }
            break;
          }
          case "block-seq": {
            const it = top.items[top.items.length - 1];
            if (it.value)
              top.items.push({ start: [], value: token });
            else
              it.value = token;
            break;
          }
          case "flow-collection": {
            const it = top.items[top.items.length - 1];
            if (!it || it.value)
              top.items.push({ start: [], key: token, sep: [] });
            else if (it.sep)
              it.value = token;
            else
              Object.assign(it, { key: token, sep: [] });
            return;
          }
          default:
            yield* this.pop();
            yield* this.pop(token);
        }
        if ((top.type === "document" || top.type === "block-map" || top.type === "block-seq") && (token.type === "block-map" || token.type === "block-seq")) {
          const last = token.items[token.items.length - 1];
          if (last && !last.sep && !last.value && last.start.length > 0 && findNonEmptyIndex(last.start) === -1 && (token.indent === 0 || last.start.every((st) => st.type !== "comment" || st.indent < token.indent))) {
            if (top.type === "document")
              top.end = last.start;
            else
              top.items.push({ start: last.start });
            token.items.splice(-1, 1);
          }
        }
      }
    }
    *stream() {
      switch (this.type) {
        case "directive-line":
          yield { type: "directive", offset: this.offset, source: this.source };
          return;
        case "byte-order-mark":
        case "space":
        case "comment":
        case "newline":
          yield this.sourceToken;
          return;
        case "doc-mode":
        case "doc-start": {
          const doc = {
            type: "document",
            offset: this.offset,
            start: []
          };
          if (this.type === "doc-start")
            doc.start.push(this.sourceToken);
          this.stack.push(doc);
          return;
        }
      }
      yield {
        type: "error",
        offset: this.offset,
        message: `Unexpected ${this.type} token in YAML stream`,
        source: this.source
      };
    }
    *document(doc) {
      if (doc.value)
        return yield* this.lineEnd(doc);
      switch (this.type) {
        case "doc-start": {
          if (findNonEmptyIndex(doc.start) !== -1) {
            yield* this.pop();
            yield* this.step();
          } else
            doc.start.push(this.sourceToken);
          return;
        }
        case "anchor":
        case "tag":
        case "space":
        case "comment":
        case "newline":
          doc.start.push(this.sourceToken);
          return;
      }
      const bv = this.startBlockValue(doc);
      if (bv)
        this.stack.push(bv);
      else {
        yield {
          type: "error",
          offset: this.offset,
          message: `Unexpected ${this.type} token in YAML document`,
          source: this.source
        };
      }
    }
    *scalar(scalar) {
      if (this.type === "map-value-ind") {
        const prev = getPrevProps(this.peek(2));
        const start = getFirstKeyStartProps(prev);
        let sep;
        if (scalar.end) {
          sep = scalar.end;
          sep.push(this.sourceToken);
          delete scalar.end;
        } else
          sep = [this.sourceToken];
        const map = {
          type: "block-map",
          offset: scalar.offset,
          indent: scalar.indent,
          items: [{ start, key: scalar, sep }]
        };
        this.onKeyLine = true;
        this.stack[this.stack.length - 1] = map;
      } else
        yield* this.lineEnd(scalar);
    }
    *blockScalar(scalar) {
      switch (this.type) {
        case "space":
        case "comment":
        case "newline":
          scalar.props.push(this.sourceToken);
          return;
        case "scalar":
          scalar.source = this.source;
          this.atNewLine = true;
          this.indent = 0;
          if (this.onNewLine) {
            let nl = this.source.indexOf(`
`) + 1;
            while (nl !== 0) {
              this.onNewLine(this.offset + nl);
              nl = this.source.indexOf(`
`, nl) + 1;
            }
          }
          yield* this.pop();
          break;
        default:
          yield* this.pop();
          yield* this.step();
      }
    }
    *blockMap(map) {
      const it = map.items[map.items.length - 1];
      switch (this.type) {
        case "newline":
          this.onKeyLine = false;
          if (it.value) {
            const end = "end" in it.value ? it.value.end : undefined;
            const last = Array.isArray(end) ? end[end.length - 1] : undefined;
            if (last?.type === "comment")
              end?.push(this.sourceToken);
            else
              map.items.push({ start: [this.sourceToken] });
          } else if (it.sep) {
            it.sep.push(this.sourceToken);
          } else {
            it.start.push(this.sourceToken);
          }
          return;
        case "space":
        case "comment":
          if (it.value) {
            map.items.push({ start: [this.sourceToken] });
          } else if (it.sep) {
            it.sep.push(this.sourceToken);
          } else {
            if (this.atIndentedComment(it.start, map.indent)) {
              const prev = map.items[map.items.length - 2];
              const end = prev?.value?.end;
              if (Array.isArray(end)) {
                arrayPushArray(end, it.start);
                end.push(this.sourceToken);
                map.items.pop();
                return;
              }
            }
            it.start.push(this.sourceToken);
          }
          return;
      }
      if (this.indent >= map.indent) {
        const atMapIndent = !this.onKeyLine && this.indent === map.indent;
        const atNextItem = atMapIndent && (it.sep || it.explicitKey) && this.type !== "seq-item-ind";
        let start = [];
        if (atNextItem && it.sep && !it.value) {
          const nl = [];
          for (let i = 0;i < it.sep.length; ++i) {
            const st = it.sep[i];
            switch (st.type) {
              case "newline":
                nl.push(i);
                break;
              case "space":
                break;
              case "comment":
                if (st.indent > map.indent)
                  nl.length = 0;
                break;
              default:
                nl.length = 0;
            }
          }
          if (nl.length >= 2)
            start = it.sep.splice(nl[1]);
        }
        switch (this.type) {
          case "anchor":
          case "tag":
            if (atNextItem || it.value) {
              start.push(this.sourceToken);
              map.items.push({ start });
              this.onKeyLine = true;
            } else if (it.sep) {
              it.sep.push(this.sourceToken);
            } else {
              it.start.push(this.sourceToken);
            }
            return;
          case "explicit-key-ind":
            if (!it.sep && !it.explicitKey) {
              it.start.push(this.sourceToken);
              it.explicitKey = true;
            } else if (atNextItem || it.value) {
              start.push(this.sourceToken);
              map.items.push({ start, explicitKey: true });
            } else {
              this.stack.push({
                type: "block-map",
                offset: this.offset,
                indent: this.indent,
                items: [{ start: [this.sourceToken], explicitKey: true }]
              });
            }
            this.onKeyLine = true;
            return;
          case "map-value-ind":
            if (it.explicitKey) {
              if (!it.sep) {
                if (includesToken(it.start, "newline")) {
                  Object.assign(it, { key: null, sep: [this.sourceToken] });
                } else {
                  const start = getFirstKeyStartProps(it.start);
                  this.stack.push({
                    type: "block-map",
                    offset: this.offset,
                    indent: this.indent,
                    items: [{ start, key: null, sep: [this.sourceToken] }]
                  });
                }
              } else if (it.value) {
                map.items.push({ start: [], key: null, sep: [this.sourceToken] });
              } else if (includesToken(it.sep, "map-value-ind")) {
                this.stack.push({
                  type: "block-map",
                  offset: this.offset,
                  indent: this.indent,
                  items: [{ start, key: null, sep: [this.sourceToken] }]
                });
              } else if (isFlowToken(it.key) && !includesToken(it.sep, "newline")) {
                const start = getFirstKeyStartProps(it.start);
                const key = it.key;
                const sep = it.sep;
                sep.push(this.sourceToken);
                delete it.key;
                delete it.sep;
                this.stack.push({
                  type: "block-map",
                  offset: this.offset,
                  indent: this.indent,
                  items: [{ start, key, sep }]
                });
              } else if (start.length > 0) {
                it.sep = it.sep.concat(start, this.sourceToken);
              } else {
                it.sep.push(this.sourceToken);
              }
            } else {
              if (!it.sep) {
                Object.assign(it, { key: null, sep: [this.sourceToken] });
              } else if (it.value || atNextItem) {
                map.items.push({ start, key: null, sep: [this.sourceToken] });
              } else if (includesToken(it.sep, "map-value-ind")) {
                this.stack.push({
                  type: "block-map",
                  offset: this.offset,
                  indent: this.indent,
                  items: [{ start: [], key: null, sep: [this.sourceToken] }]
                });
              } else {
                it.sep.push(this.sourceToken);
              }
            }
            this.onKeyLine = true;
            return;
          case "alias":
          case "scalar":
          case "single-quoted-scalar":
          case "double-quoted-scalar": {
            const fs = this.flowScalar(this.type);
            if (atNextItem || it.value) {
              map.items.push({ start, key: fs, sep: [] });
              this.onKeyLine = true;
            } else if (it.sep) {
              this.stack.push(fs);
            } else {
              Object.assign(it, { key: fs, sep: [] });
              this.onKeyLine = true;
            }
            return;
          }
          default: {
            const bv = this.startBlockValue(map);
            if (bv) {
              if (bv.type === "block-seq") {
                if (!it.explicitKey && it.sep && !includesToken(it.sep, "newline")) {
                  yield* this.pop({
                    type: "error",
                    offset: this.offset,
                    message: "Unexpected block-seq-ind on same line with key",
                    source: this.source
                  });
                  return;
                }
              } else if (atMapIndent) {
                map.items.push({ start });
              }
              this.stack.push(bv);
              return;
            }
          }
        }
      }
      yield* this.pop();
      yield* this.step();
    }
    *blockSequence(seq) {
      const it = seq.items[seq.items.length - 1];
      switch (this.type) {
        case "newline":
          if (it.value) {
            const end = "end" in it.value ? it.value.end : undefined;
            const last = Array.isArray(end) ? end[end.length - 1] : undefined;
            if (last?.type === "comment")
              end?.push(this.sourceToken);
            else
              seq.items.push({ start: [this.sourceToken] });
          } else
            it.start.push(this.sourceToken);
          return;
        case "space":
        case "comment":
          if (it.value)
            seq.items.push({ start: [this.sourceToken] });
          else {
            if (this.atIndentedComment(it.start, seq.indent)) {
              const prev = seq.items[seq.items.length - 2];
              const end = prev?.value?.end;
              if (Array.isArray(end)) {
                arrayPushArray(end, it.start);
                end.push(this.sourceToken);
                seq.items.pop();
                return;
              }
            }
            it.start.push(this.sourceToken);
          }
          return;
        case "anchor":
        case "tag":
          if (it.value || this.indent <= seq.indent)
            break;
          it.start.push(this.sourceToken);
          return;
        case "seq-item-ind":
          if (this.indent !== seq.indent)
            break;
          if (it.value || includesToken(it.start, "seq-item-ind"))
            seq.items.push({ start: [this.sourceToken] });
          else
            it.start.push(this.sourceToken);
          return;
      }
      if (this.indent > seq.indent) {
        const bv = this.startBlockValue(seq);
        if (bv) {
          this.stack.push(bv);
          return;
        }
      }
      yield* this.pop();
      yield* this.step();
    }
    *flowCollection(fc) {
      const it = fc.items[fc.items.length - 1];
      if (this.type === "flow-error-end") {
        let top;
        do {
          yield* this.pop();
          top = this.peek(1);
        } while (top?.type === "flow-collection");
      } else if (fc.end.length === 0) {
        switch (this.type) {
          case "comma":
          case "explicit-key-ind":
            if (!it || it.sep)
              fc.items.push({ start: [this.sourceToken] });
            else
              it.start.push(this.sourceToken);
            return;
          case "map-value-ind":
            if (!it || it.value)
              fc.items.push({ start: [], key: null, sep: [this.sourceToken] });
            else if (it.sep)
              it.sep.push(this.sourceToken);
            else
              Object.assign(it, { key: null, sep: [this.sourceToken] });
            return;
          case "space":
          case "comment":
          case "newline":
          case "anchor":
          case "tag":
            if (!it || it.value)
              fc.items.push({ start: [this.sourceToken] });
            else if (it.sep)
              it.sep.push(this.sourceToken);
            else
              it.start.push(this.sourceToken);
            return;
          case "alias":
          case "scalar":
          case "single-quoted-scalar":
          case "double-quoted-scalar": {
            const fs = this.flowScalar(this.type);
            if (!it || it.value)
              fc.items.push({ start: [], key: fs, sep: [] });
            else if (it.sep)
              this.stack.push(fs);
            else
              Object.assign(it, { key: fs, sep: [] });
            return;
          }
          case "flow-map-end":
          case "flow-seq-end":
            fc.end.push(this.sourceToken);
            return;
        }
        const bv = this.startBlockValue(fc);
        if (bv)
          this.stack.push(bv);
        else {
          yield* this.pop();
          yield* this.step();
        }
      } else {
        const parent = this.peek(2);
        if (parent.type === "block-map" && (this.type === "map-value-ind" && parent.indent === fc.indent || this.type === "newline" && !parent.items[parent.items.length - 1].sep)) {
          yield* this.pop();
          yield* this.step();
        } else if (this.type === "map-value-ind" && parent.type !== "flow-collection") {
          const prev = getPrevProps(parent);
          const start = getFirstKeyStartProps(prev);
          fixFlowSeqItems(fc);
          const sep = fc.end.splice(1, fc.end.length);
          sep.push(this.sourceToken);
          const map = {
            type: "block-map",
            offset: fc.offset,
            indent: fc.indent,
            items: [{ start, key: fc, sep }]
          };
          this.onKeyLine = true;
          this.stack[this.stack.length - 1] = map;
        } else {
          yield* this.lineEnd(fc);
        }
      }
    }
    flowScalar(type) {
      if (this.onNewLine) {
        let nl = this.source.indexOf(`
`) + 1;
        while (nl !== 0) {
          this.onNewLine(this.offset + nl);
          nl = this.source.indexOf(`
`, nl) + 1;
        }
      }
      return {
        type,
        offset: this.offset,
        indent: this.indent,
        source: this.source
      };
    }
    startBlockValue(parent) {
      switch (this.type) {
        case "alias":
        case "scalar":
        case "single-quoted-scalar":
        case "double-quoted-scalar":
          return this.flowScalar(this.type);
        case "block-scalar-header":
          return {
            type: "block-scalar",
            offset: this.offset,
            indent: this.indent,
            props: [this.sourceToken],
            source: ""
          };
        case "flow-map-start":
        case "flow-seq-start":
          return {
            type: "flow-collection",
            offset: this.offset,
            indent: this.indent,
            start: this.sourceToken,
            items: [],
            end: []
          };
        case "seq-item-ind":
          return {
            type: "block-seq",
            offset: this.offset,
            indent: this.indent,
            items: [{ start: [this.sourceToken] }]
          };
        case "explicit-key-ind": {
          this.onKeyLine = true;
          const prev = getPrevProps(parent);
          const start = getFirstKeyStartProps(prev);
          start.push(this.sourceToken);
          return {
            type: "block-map",
            offset: this.offset,
            indent: this.indent,
            items: [{ start, explicitKey: true }]
          };
        }
        case "map-value-ind": {
          this.onKeyLine = true;
          const prev = getPrevProps(parent);
          const start = getFirstKeyStartProps(prev);
          return {
            type: "block-map",
            offset: this.offset,
            indent: this.indent,
            items: [{ start, key: null, sep: [this.sourceToken] }]
          };
        }
      }
      return null;
    }
    atIndentedComment(start, indent) {
      if (this.type !== "comment")
        return false;
      if (this.indent <= indent)
        return false;
      return start.every((st) => st.type === "newline" || st.type === "space");
    }
    *documentEnd(docEnd) {
      if (this.type !== "doc-mode") {
        if (docEnd.end)
          docEnd.end.push(this.sourceToken);
        else
          docEnd.end = [this.sourceToken];
        if (this.type === "newline")
          yield* this.pop();
      }
    }
    *lineEnd(token) {
      switch (this.type) {
        case "comma":
        case "doc-start":
        case "doc-end":
        case "flow-seq-end":
        case "flow-map-end":
        case "map-value-ind":
          yield* this.pop();
          yield* this.step();
          break;
        case "newline":
          this.onKeyLine = false;
        case "space":
        case "comment":
        default:
          if (token.end)
            token.end.push(this.sourceToken);
          else
            token.end = [this.sourceToken];
          if (this.type === "newline")
            yield* this.pop();
      }
    }
  }
  // crates/neo-sdk/neo-playwright/third_party/yaml/browser/dist/public-api.js
  function parseOptions(options) {
    const prettyErrors = options.prettyErrors !== false;
    const lineCounter = options.lineCounter || prettyErrors && new LineCounter || null;
    return { lineCounter, prettyErrors };
  }
  function parseDocument(source, options = {}) {
    const { lineCounter, prettyErrors } = parseOptions(options);
    const parser = new Parser(lineCounter?.addNewLine);
    const composer = new Composer(options);
    let doc = null;
    for (const _doc of composer.compose(parser.parse(source), true, source.length)) {
      if (!doc)
        doc = _doc;
      else if (doc.options.logLevel !== "silent") {
        doc.errors.push(new YAMLParseError(_doc.range.slice(0, 2), "MULTIPLE_DOCS", "Source contains multiple documents; please use YAML.parseAllDocuments()"));
        break;
      }
    }
    if (prettyErrors && lineCounter) {
      doc.errors.forEach(prettifyError(source, lineCounter));
      doc.warnings.forEach(prettifyError(source, lineCounter));
    }
    return doc;
  }
  // crates/neo-sdk/neo-playwright/third_party/playwright/packages/isomorphic/ariaSnapshot.ts
  function parseAriaSnapshotUnsafe(yaml, text, options = {}) {
    const result = parseAriaSnapshot(yaml, text, options);
    if (result.errors.length)
      throw new Error(result.errors[0].message);
    return result.fragment;
  }
  function parseAriaSnapshot(yaml, text, options = {}) {
    const lineCounter = new yaml.LineCounter;
    const parseOptions = {
      keepSourceTokens: true,
      lineCounter,
      ...options
    };
    const yamlDoc = yaml.parseDocument(text, parseOptions);
    const errors = [];
    const convertRange = (range) => {
      return [lineCounter.linePos(range[0]), lineCounter.linePos(range[1])];
    };
    const addError = (error) => {
      errors.push({
        message: error.message,
        range: [lineCounter.linePos(error.pos[0]), lineCounter.linePos(error.pos[1])]
      });
    };
    const convertSeq = (container, seq) => {
      for (const item of seq.items) {
        const itemIsString = item instanceof yaml.Scalar && typeof item.value === "string";
        if (itemIsString) {
          const childNode = KeyParser.parse(item, parseOptions, errors);
          if (childNode) {
            container.children = container.children || [];
            container.children.push(childNode);
          }
          continue;
        }
        const itemIsMap = item instanceof yaml.YAMLMap;
        if (itemIsMap) {
          convertMap(container, item);
          continue;
        }
        errors.push({
          message: "Sequence items should be strings or maps",
          range: convertRange(item.range || seq.range)
        });
      }
    };
    const convertMap = (container, map) => {
      for (const entry of map.items) {
        container.children = container.children || [];
        const keyIsString = entry.key instanceof yaml.Scalar && typeof entry.key.value === "string";
        if (!keyIsString) {
          errors.push({
            message: "Only string keys are supported",
            range: convertRange(entry.key.range || map.range)
          });
          continue;
        }
        const key = entry.key;
        const value = entry.value;
        if (key.value === "text") {
          const valueIsString = value instanceof yaml.Scalar && typeof value.value === "string";
          if (!valueIsString) {
            errors.push({
              message: "Text value should be a string",
              range: convertRange(entry.value.range || map.range)
            });
            continue;
          }
          container.children.push({
            kind: "text",
            text: textValue(value.value)
          });
          continue;
        }
        if (key.value === "/children") {
          const valueIsString = value instanceof yaml.Scalar && typeof value.value === "string";
          if (!valueIsString || value.value !== "contain" && value.value !== "equal" && value.value !== "deep-equal") {
            errors.push({
              message: 'Strict value should be "contain", "equal" or "deep-equal"',
              range: convertRange(entry.value.range || map.range)
            });
            continue;
          }
          container.containerMode = value.value;
          continue;
        }
        if (key.value.startsWith("/")) {
          const valueIsString = value instanceof yaml.Scalar && typeof value.value === "string";
          if (!valueIsString) {
            errors.push({
              message: "Property value should be a string",
              range: convertRange(entry.value.range || map.range)
            });
            continue;
          }
          container.props = container.props ?? {};
          container.props[key.value.slice(1)] = textValue(value.value);
          continue;
        }
        const childNode = KeyParser.parse(key, parseOptions, errors);
        if (!childNode)
          continue;
        const valueIsScalar = value instanceof yaml.Scalar;
        if (valueIsScalar) {
          const type = typeof value.value;
          if (type !== "string" && type !== "number" && type !== "boolean") {
            errors.push({
              message: "Node value should be a string or a sequence",
              range: convertRange(entry.value.range || map.range)
            });
            continue;
          }
          container.children.push({
            ...childNode,
            children: [{
              kind: "text",
              text: textValue(String(value.value))
            }]
          });
          continue;
        }
        const valueIsSequence = value instanceof yaml.YAMLSeq;
        if (valueIsSequence) {
          container.children.push(childNode);
          convertSeq(childNode, value);
          continue;
        }
        errors.push({
          message: "Map values should be strings or sequences",
          range: convertRange(entry.value.range || map.range)
        });
      }
    };
    const fragment = { kind: "role", role: "fragment" };
    yamlDoc.errors.forEach(addError);
    if (errors.length)
      return { errors, fragment };
    if (!(yamlDoc.contents instanceof yaml.YAMLSeq)) {
      errors.push({
        message: 'Aria snapshot must be a YAML sequence, elements starting with " -"',
        range: yamlDoc.contents ? convertRange(yamlDoc.contents.range) : [{ line: 0, col: 0 }, { line: 0, col: 0 }]
      });
    }
    if (errors.length)
      return { errors, fragment };
    convertSeq(fragment, yamlDoc.contents);
    if (errors.length)
      return { errors, fragment: emptyFragment };
    if (fragment.children?.length === 1 && (!fragment.containerMode || fragment.containerMode === "contain"))
      return { fragment: fragment.children[0], errors: [] };
    return { fragment, errors: [] };
  }
  var emptyFragment = { kind: "role", role: "fragment" };
  function normalizeWhitespace(text) {
    return text.replace(/[\u200b\u00ad]/g, "").replace(/[\r\n\s\t]+/g, " ").trim();
  }
  function textValue(value) {
    return {
      raw: value,
      normalized: normalizeWhitespace(value)
    };
  }

  class KeyParser {
    _input;
    _pos;
    _length;
    static parse(text, options, errors) {
      try {
        return new KeyParser(text.value)._parse();
      } catch (e) {
        if (e instanceof ParserError) {
          const message = options.prettyErrors === false ? e.message : e.message + `:

` + text.value + `
` + " ".repeat(e.pos) + `^
`;
          errors.push({
            message,
            range: [options.lineCounter.linePos(text.range[0]), options.lineCounter.linePos(text.range[0] + e.pos)]
          });
          return null;
        }
        throw e;
      }
    }
    constructor(input) {
      this._input = input;
      this._pos = 0;
      this._length = input.length;
    }
    _peek() {
      return this._input[this._pos] || "";
    }
    _next() {
      if (this._pos < this._length)
        return this._input[this._pos++];
      return null;
    }
    _eof() {
      return this._pos >= this._length;
    }
    _isWhitespace() {
      return !this._eof() && /\s/.test(this._peek());
    }
    _skipWhitespace() {
      while (this._isWhitespace())
        this._pos++;
    }
    _readIdentifier(type) {
      if (this._eof())
        this._throwError(`Unexpected end of input when expecting ${type}`);
      const start = this._pos;
      while (!this._eof() && /[a-zA-Z]/.test(this._peek()))
        this._pos++;
      return this._input.slice(start, this._pos);
    }
    _readString() {
      let result = "";
      let escaped = false;
      while (!this._eof()) {
        const ch = this._next();
        if (escaped) {
          result += ch;
          escaped = false;
        } else if (ch === "\\") {
          escaped = true;
        } else if (ch === '"') {
          return result;
        } else {
          result += ch;
        }
      }
      this._throwError("Unterminated string");
    }
    _throwError(message, offset = 0) {
      throw new ParserError(message, offset || this._pos);
    }
    _readRegex() {
      let result = "";
      let escaped = false;
      let insideClass = false;
      while (!this._eof()) {
        const ch = this._next();
        if (escaped) {
          result += ch;
          escaped = false;
        } else if (ch === "\\") {
          escaped = true;
          result += ch;
        } else if (ch === "/" && !insideClass) {
          return { pattern: result };
        } else if (ch === "[") {
          insideClass = true;
          result += ch;
        } else if (ch === "]" && insideClass) {
          result += ch;
          insideClass = false;
        } else {
          result += ch;
        }
      }
      this._throwError("Unterminated regex");
    }
    _readStringOrRegex() {
      const ch = this._peek();
      if (ch === '"') {
        this._next();
        return normalizeWhitespace(this._readString());
      }
      if (ch === "/") {
        this._next();
        return this._readRegex();
      }
      return null;
    }
    _readAttributes(result) {
      let errorPos = this._pos;
      while (true) {
        this._skipWhitespace();
        if (this._peek() === "[") {
          this._next();
          this._skipWhitespace();
          errorPos = this._pos;
          const flagName = this._readIdentifier("attribute");
          this._skipWhitespace();
          let flagValue = "";
          if (this._peek() === "=") {
            this._next();
            this._skipWhitespace();
            errorPos = this._pos;
            while (this._peek() !== "]" && !this._isWhitespace() && !this._eof())
              flagValue += this._next();
          }
          this._skipWhitespace();
          if (this._peek() !== "]")
            this._throwError("Expected ]");
          this._next();
          this._applyAttribute(result, flagName, flagValue || "true", errorPos);
        } else {
          break;
        }
      }
    }
    _parse() {
      this._skipWhitespace();
      const role = this._readIdentifier("role");
      this._skipWhitespace();
      const name = this._readStringOrRegex() || "";
      const result = { kind: "role", role, name };
      this._readAttributes(result);
      this._skipWhitespace();
      if (!this._eof())
        this._throwError("Unexpected input");
      return result;
    }
    _applyAttribute(node, key, value, errorPos) {
      if (key === "checked") {
        this._assert(value === "true" || value === "false" || value === "mixed", 'Value of "checked" attribute must be a boolean or "mixed"', errorPos);
        node.checked = value === "true" ? true : value === "false" ? false : "mixed";
        return;
      }
      if (key === "disabled") {
        this._assert(value === "true" || value === "false", 'Value of "disabled" attribute must be a boolean', errorPos);
        node.disabled = value === "true";
        return;
      }
      if (key === "expanded") {
        this._assert(value === "true" || value === "false", 'Value of "expanded" attribute must be a boolean', errorPos);
        node.expanded = value === "true";
        return;
      }
      if (key === "active") {
        this._assert(value === "true" || value === "false", 'Value of "active" attribute must be a boolean', errorPos);
        node.active = value === "true";
        return;
      }
      if (key === "invalid") {
        this._assert(value === "true" || value === "false" || value === "grammar" || value === "spelling", 'Value of "invalid" attribute must be a boolean, "grammar" or "spelling"', errorPos);
        node.invalid = value === "true" ? true : value === "false" ? false : value;
        return;
      }
      if (key === "level") {
        this._assert(!isNaN(Number(value)), 'Value of "level" attribute must be a number', errorPos);
        node.level = Number(value);
        return;
      }
      if (key === "pressed") {
        this._assert(value === "true" || value === "false" || value === "mixed", 'Value of "pressed" attribute must be a boolean or "mixed"', errorPos);
        node.pressed = value === "true" ? true : value === "false" ? false : "mixed";
        return;
      }
      if (key === "selected") {
        this._assert(value === "true" || value === "false", 'Value of "selected" attribute must be a boolean', errorPos);
        node.selected = value === "true";
        return;
      }
      this._assert(false, `Unsupported attribute [${key}]`, errorPos);
    }
    _assert(value, message, valuePos) {
      if (!value)
        this._throwError(message || "Assertion error", valuePos);
    }
  }

  class ParserError extends Error {
    pos;
    constructor(message, pos) {
      super(message);
      this.pos = pos;
    }
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/aria-template.ts
  var YAML = { LineCounter, parseDocument, Scalar, YAMLMap, YAMLSeq };
  function parseTemplate(text) {
    try {
      return { template: parseAriaSnapshotUnsafe(YAML, text) };
    } catch (error) {
      return { error: error instanceof Error ? error.message : String(error) };
    }
  }
  function unshift(snapshot) {
    const lines = snapshot.split(`
`);
    let whitespacePrefixLength = 100;
    for (const line of lines) {
      if (!line.trim())
        continue;
      const match = line.match(/^(\s*)/);
      if (match?.[1] !== undefined && match[1].length < whitespacePrefixLength)
        whitespacePrefixLength = match[1].length;
    }
    return lines.filter((t) => t.trim()).map((line) => line.substring(whitespacePrefixLength)).join(`
`);
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/expect-values.ts
  function header(name, state, receiver = "received", args = "expected") {
    const modifier = state.promise ? `.${state.promise}` : "";
    return `expect(${receiver})${modifier}${state.isNot ? ".not" : ""}.${name}(${args})`;
  }
  function fail(state, message) {
    throw assertionError(state.message ? `${state.message}

${message}` : message);
  }
  function check(state, pass, message) {
    if (pass !== state.isNot)
      return;
    fail(state, message());
  }
  function expectedLine(state, value) {
    return `Expected: ${state.isNot ? "not " : ""}${stringify(value)}`;
  }
  function valueMatchers(actual, state) {
    const plain = (name, args = "expected") => header(name, state, "received", args);
    return {
      toBe: (expected) => check(state, Object.is(actual, expected), () => [
        `${plain("toBe")} // Object.is equality`,
        "",
        expectedLine(state, expected),
        ...state.isNot ? [] : [`Received: ${stringify(actual)}`]
      ].join(`
`)),
      toEqual: (expected) => check(state, equals(actual, expected), () => [
        `${plain("toEqual")} // deep equality`,
        "",
        expectedLine(state, expected),
        ...state.isNot ? [] : [`Received: ${stringify(actual)}`]
      ].join(`
`)),
      toStrictEqual: (expected) => check(state, equals(actual, expected, true), () => [
        `${plain("toStrictEqual")} // deep equality`,
        "",
        expectedLine(state, expected),
        ...state.isNot ? [] : [`Received: ${stringify(actual)}`]
      ].join(`
`)),
      toBeTruthy: () => check(state, Boolean(actual), () => `${plain("toBeTruthy", "")}

Received: ${stringify(actual)}`),
      toBeFalsy: () => check(state, !actual, () => `${plain("toBeFalsy", "")}

Received: ${stringify(actual)}`),
      toBeNull: () => check(state, actual === null, () => `${plain("toBeNull", "")}

Received: ${stringify(actual)}`),
      toBeUndefined: () => check(state, actual === undefined, () => `${plain("toBeUndefined", "")}

Received: ${stringify(actual)}`),
      toBeDefined: () => check(state, actual !== undefined, () => `${plain("toBeDefined", "")}

Received: ${stringify(actual)}`),
      toBeNaN: () => check(state, Number.isNaN(actual), () => `${plain("toBeNaN", "")}

Received: ${stringify(actual)}`),
      toBeGreaterThan: (expected) => compare(state, actual, expected, ">", "toBeGreaterThan"),
      toBeGreaterThanOrEqual: (expected) => compare(state, actual, expected, ">=", "toBeGreaterThanOrEqual"),
      toBeLessThan: (expected) => compare(state, actual, expected, "<", "toBeLessThan"),
      toBeLessThanOrEqual: (expected) => compare(state, actual, expected, "<=", "toBeLessThanOrEqual"),
      toBeCloseTo: (expected, precision = 2) => check(state, typeof actual === "number" && closeTo(actual, expected, precision), () => `${plain("toBeCloseTo", "expected, precision")}

Expected: ${state.isNot ? "not " : ""}${stringify(expected)}
Received: ${stringify(actual)}

Expected precision:    ${precision}`),
      toBeInstanceOf: (expected) => check(state, typeof expected === "function" && actual instanceof expected, () => `${plain("toBeInstanceOf")}

Expected constructor: ${state.isNot ? "not " : ""}${typeof expected === "function" ? expected.name : stringify(expected)}
Received value: ${stringify(actual)}`),
      toContain: (expected) => {
        const pass = typeof actual === "string" ? actual.includes(String(expected)) : actual !== null && actual !== undefined && typeof Reflect.get(Object(actual), Symbol.iterator) === "function" && [...actual].includes(expected);
        check(state, pass, () => `${plain("toContain")} // indexOf

Expected value: ${state.isNot ? "not " : ""}${stringify(expected)}
Received: ${stringify(actual)}`);
      },
      toContainEqual: (expected) => {
        const pass = actual !== null && actual !== undefined && typeof Reflect.get(Object(actual), Symbol.iterator) === "function" && [...actual].some((item) => equals(item, expected));
        check(state, pass, () => `${plain("toContainEqual")} // deep equality

Expected value: ${state.isNot ? "not " : ""}${stringify(expected)}
Received: ${stringify(actual)}`);
      },
      toHaveLength: (expected) => {
        const length = actual === null || actual === undefined ? undefined : Reflect.get(Object(actual), "length");
        check(state, length === expected, () => `${plain("toHaveLength")}

Expected length: ${state.isNot ? "not " : ""}${expected}
Received length: ${String(length)}
Received: ${stringify(actual)}`);
      },
      toHaveProperty: (path, ...value) => {
        const keys = Array.isArray(path) ? path : path.split(".");
        let current = actual;
        let found = true;
        for (const key of keys) {
          if (current === null || current === undefined || !(String(key) in Object(current))) {
            found = false;
            break;
          }
          current = Reflect.get(Object(current), key);
        }
        const pass = found && (value.length === 0 || equals(current, value[0]));
        check(state, pass, () => `${plain("toHaveProperty", value.length ? "path, value" : "path")}

Expected path: ${stringify(path)}${value.length ? `
Expected value: ${state.isNot ? "not " : ""}${stringify(value[0])}` : ""}
Received: ${found ? stringify(current) : stringify(actual)}`);
      },
      toMatch: (expected) => {
        if (typeof actual !== "string")
          fail(state, `${plain("toMatch")}

received value must be a string
Received: ${stringify(actual)}`);
        const pass = typeof expected === "string" ? actual.includes(expected) : new RegExp(expected).test(actual);
        check(state, pass, () => `${plain("toMatch")}

Expected ${typeof expected === "string" ? "substring" : "pattern"}: ${state.isNot ? "not " : ""}${stringify(expected)}
Received string: ${stringify(actual)}`);
      },
      toMatchObject: (expected) => check(state, matchesObject(actual, expected), () => `${plain("toMatchObject")}

${expectedLine(state, expected)}
Received: ${stringify(actual)}`),
      toThrow: (expected) => thrown(actual, expected, state, "toThrow"),
      toThrowError: (expected) => thrown(actual, expected, state, "toThrowError")
    };
  }
  function compare(state, actual, expected, operator, name) {
    const pass = typeof actual === "number" || typeof actual === "bigint" ? operator === ">" ? actual > expected : operator === ">=" ? actual >= expected : operator === "<" ? actual < expected : actual <= expected : false;
    check(state, pass, () => `${header(name, state)}

Expected: ${state.isNot ? "not " : ""}${operator} ${stringify(expected)}
Received:${" ".repeat(operator.length + 1)}${stringify(actual)}`);
  }
  function thrown(actual, expected, state, name) {
    let error;
    let didThrow = false;
    if (state.promise === "rejects") {
      error = actual;
      didThrow = true;
    } else {
      if (typeof actual !== "function")
        fail(state, `${header(name, state)}

Received value must be a function
Received: ${stringify(actual)}`);
      try {
        Reflect.apply(actual, undefined, []);
      } catch (caught) {
        error = caught;
        didThrow = true;
      }
    }
    const message = error instanceof Error ? error.message : typeof error === "string" ? error : stringify(error);
    let pass = didThrow;
    if (didThrow && expected !== undefined) {
      if (typeof expected === "string")
        pass = message.includes(expected);
      else if (expected instanceof RegExp)
        pass = expected.test(message);
      else if (typeof expected === "function")
        pass = error instanceof expected;
      else if (expected instanceof AsymmetricMatcher)
        pass = expected.asymmetricMatch(error);
      else if (expected instanceof Error)
        pass = message === expected.message;
    }
    check(state, pass, () => `${header(name, state)}

${expected === undefined ? "" : `Expected: ${state.isNot ? "not " : ""}${stringify(expected)}
`}${didThrow ? `Received message: ${stringify(message)}` : "Received function did not throw"}`);
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/expect-retrying.ts
  function textValues(items, options = {}) {
    return items.map((item) => {
      const value = {};
      if (typeof item === "string")
        value.string = item;
      else if (item instanceof RegExp) {
        value.regexSource = item.source;
        value.regexFlags = item.flags;
      }
      if (options.matchSubstring !== undefined)
        value.matchSubstring = options.matchSubstring;
      if (options.ignoreCase !== undefined)
        value.ignoreCase = options.ignoreCase;
      if (options.normalizeWhiteSpace !== undefined)
        value.normalizeWhiteSpace = options.normalizeWhiteSpace;
      return value;
    });
  }
  function truthy(expression, word, arg, options, extra = {}) {
    return {
      receiver: "Locator",
      expectation: arg,
      expected: (isNot) => `Expected: ${isNot ? "not " : ""}${word}`,
      value: word,
      params: { expression, ...extra },
      options
    };
  }
  function argumentError(matcher, message) {
    return plainError(`expect.${matcher}`, message);
  }
  function text2(receiver, expression, expected, values, options, extra = {}) {
    if (typeof expected !== "string" && !(expected instanceof RegExp))
      return {
        receiver,
        expectation: "expected",
        expected: () => "",
        value: expected,
        params: { expression, ...extra },
        options,
        invalidExpected: true
      };
    const substring = values[0]?.matchSubstring === true;
    const suffix = typeof expected === "string" ? substring ? " substring" : "" : " pattern";
    const params = {
      expression,
      expectedText: values,
      ...extra
    };
    if (options?.useInnerText !== undefined)
      params.useInnerText = options.useInnerText;
    return {
      receiver,
      expectation: "expected",
      expected: (isNot) => `Expected${suffix}: ${isNot ? "not " : ""}${stringify(expected)}`,
      value: expected,
      params,
      options
    };
  }
  function equal(expression, expected, options, extra = {}) {
    const params = { expression, ...extra };
    if (options?.useInnerText !== undefined)
      params.useInnerText = options.useInnerText;
    return {
      receiver: "Locator",
      expectation: "expected",
      expected: (isNot) => `Expected: ${isNot ? "not " : ""}${stringify(expected)}`,
      value: expected,
      params,
      options
    };
  }
  var RETRYING = {
    toBeAttached: (options) => {
      const attached = options?.attached !== false;
      return truthy(attached ? "to.be.attached" : "to.be.detached", attached ? "attached" : "detached", attached ? "" : "{ attached: false }", options);
    },
    toBeChecked: (options) => {
      const expectedValue = {};
      if (options?.checked !== undefined)
        expectedValue.checked = options.checked;
      if (options?.indeterminate !== undefined)
        expectedValue.indeterminate = options.indeterminate;
      const word = options?.indeterminate ? "indeterminate" : options?.checked === false ? "unchecked" : "checked";
      const arg = options?.indeterminate ? "{ indeterminate: true }" : options?.checked === false ? "{ checked: false }" : "";
      return truthy("to.be.checked", word, arg, options, { expectedValue });
    },
    toBeDisabled: (options) => truthy("to.be.disabled", "disabled", "", options),
    toBeEditable: (options) => {
      const editable = options?.editable !== false;
      return truthy(editable ? "to.be.editable" : "to.be.readonly", editable ? "editable" : "readOnly", editable ? "" : "{ editable: false }", options);
    },
    toBeEmpty: (options) => truthy("to.be.empty", "empty", "", options),
    toBeEnabled: (options) => {
      const enabled = options?.enabled !== false;
      return truthy(enabled ? "to.be.enabled" : "to.be.disabled", enabled ? "enabled" : "disabled", enabled ? "" : "{ enabled: false }", options);
    },
    toBeFocused: (options) => truthy("to.be.focused", "focused", "", options),
    toBeHidden: (options) => truthy("to.be.hidden", "hidden", "", options),
    toBeVisible: (options) => {
      const visible = options?.visible !== false;
      return truthy(visible ? "to.be.visible" : "to.be.hidden", visible ? "visible" : "hidden", visible ? "" : "{ visible: false }", options);
    },
    toBeInViewport: (options) => truthy("to.be.in.viewport", "in viewport", "", options, options?.ratio === undefined ? {} : { expectedNumber: options.ratio }),
    toContainText: (expected, options) => Array.isArray(expected) ? equal("to.contain.text.array", expected, options, {
      expectedText: textValues(expected, {
        matchSubstring: true,
        normalizeWhiteSpace: true,
        ignoreCase: options?.ignoreCase
      })
    }) : text2("Locator", "to.have.text", expected, textValues([expected], {
      matchSubstring: true,
      normalizeWhiteSpace: true,
      ignoreCase: options?.ignoreCase
    }), options),
    toHaveAccessibleDescription: (expected, options) => text2("Locator", "to.have.accessible.description", expected, textValues([expected], {
      ignoreCase: options?.ignoreCase,
      normalizeWhiteSpace: true
    }), options),
    toHaveAccessibleName: (expected, options) => text2("Locator", "to.have.accessible.name", expected, textValues([expected], {
      ignoreCase: options?.ignoreCase,
      normalizeWhiteSpace: true
    }), options),
    toHaveAccessibleErrorMessage: (expected, options) => text2("Locator", "to.have.accessible.error.message", expected, textValues([expected], {
      ignoreCase: options?.ignoreCase,
      normalizeWhiteSpace: true
    }), options),
    toHaveAttribute: (name, expected, options) => {
      if (!options && typeof expected === "object" && expected !== null && !(expected instanceof RegExp))
        return truthy("to.have.attribute", "have attribute", "", expected, {
          expressionArg: name
        });
      if (expected === undefined)
        return truthy("to.have.attribute", "have attribute", "", options, {
          expressionArg: name
        });
      const value = expected;
      return text2("Locator", "to.have.attribute.value", value, textValues([value], { ignoreCase: options?.ignoreCase }), options, { expressionArg: name });
    },
    toHaveClass: (expected, options) => Array.isArray(expected) ? equal("to.have.class.array", expected, options, {
      expectedText: textValues(expected)
    }) : text2("Locator", "to.have.class", expected, textValues([expected]), options),
    toContainClass: (expected, options) => {
      if (Array.isArray(expected)) {
        if (expected.some((item) => item instanceof RegExp))
          throw argumentError("toContainClass", '"expected" argument in toContainClass cannot contain RegExp values');
        return equal("to.contain.class.array", expected, options, {
          expectedText: textValues(expected)
        });
      }
      if (expected instanceof RegExp)
        throw argumentError("toContainClass", '"expected" argument in toContainClass cannot be a RegExp value');
      return text2("Locator", "to.contain.class", expected, textValues([expected]), options);
    },
    toHaveCount: (expected, options) => equal("to.have.count", expected, options, { expectedNumber: expected }),
    toHaveCSS: (name, expected, options) => text2("Locator", "to.have.css", expected, textValues([expected]), options, {
      expressionArg: name,
      ...options?.pseudo ? { pseudo: options.pseudo } : {}
    }),
    toHaveId: (expected, options) => text2("Locator", "to.have.id", expected, textValues([expected]), options),
    toHaveJSProperty: (name, expected, options) => equal("to.have.property", expected, options, {
      expressionArg: name,
      expectedValue: expected
    }),
    toHaveRole: (expected, options) => {
      if (typeof expected !== "string")
        throw argumentError("toHaveRole", '"role" argument in toHaveRole must be a string');
      return text2("Locator", "to.have.role", expected, textValues([expected]), options);
    },
    toHaveText: (expected, options) => Array.isArray(expected) ? equal("to.have.text.array", expected, options, {
      expectedText: textValues(expected, {
        normalizeWhiteSpace: true,
        ignoreCase: options?.ignoreCase
      })
    }) : text2("Locator", "to.have.text", expected, textValues([expected], {
      normalizeWhiteSpace: true,
      ignoreCase: options?.ignoreCase
    }), options),
    toHaveValue: (expected, options) => text2("Locator", "to.have.value", expected, textValues([expected]), options),
    toHaveValues: (expected, options) => equal("to.have.values", expected, options, {
      expectedText: textValues(expected)
    }),
    toHaveTitle: (expected, options) => text2("Page", "to.have.title", expected, textValues([expected], { normalizeWhiteSpace: true }), options),
    toMatchAriaSnapshot: (expected, options) => {
      if (typeof expected !== "string")
        throw argumentError("toMatchAriaSnapshot", "snapshot files are not available in Neo; pass the expected snapshot as a YAML string");
      const template = unshift(expected);
      if (!template)
        throw argumentError("toMatchAriaSnapshot", "the expected snapshot is empty, and Neo writes no baselines; read the current one with await locator.ariaSnapshot({ mode: 'default' })");
      const parsed = parseTemplate(template);
      return {
        receiver: "Page or Locator",
        expectation: "expected",
        expected: (isNot) => `Expected: ${isNot ? "not " : ""}${stringify(template)}`,
        value: template,
        params: "template" in parsed ? { expression: "to.match.aria", expectedValue: parsed.template } : { expression: "to.match.aria" },
        templateError: "error" in parsed ? parsed.error : undefined,
        options
      };
    },
    toHaveURL: (expected, options) => {
      const value = typeof expected === "string" ? normalizeUrl(expected) : expected;
      return text2("Page", "to.have.url", value, textValues([value], { ignoreCase: options?.ignoreCase }), options);
    }
  };
  async function retry(name, site, actual, state, matcher) {
    const api = `expect.${name}`;
    const isPage = actual instanceof Page;
    const isLocator = actual instanceof Locator;
    const accepted = matcher.receiver === "Page" ? isPage : matcher.receiver === "Locator" ? isLocator : isPage || isLocator;
    if (!accepted)
      throw argumentError(name, `${name} can be only used with ${matcher.receiver} object${matcher.receiver.includes(" or ") ? "s" : ""}, was called with ${receiverText(actual)}`);
    if (matcher.invalidExpected)
      throw argumentError(name, `${failedHead(name, state, actual, matcher.expectation)}Error: expected value must be a string or regular expression
${printWithType("Expected", matcher.value)}
`);
    const signal = readSignal(api, matcher.options);
    if (signal?.aborted)
      abortedAssertion(name, state, matcher.value, `${failedHead(name, state, actual, matcher.expectation)}${matcher.expected(state.isNot)}
`, signal);
    const timeout = matcher.options?.timeout ?? state.config.timeout;
    const call = { api, timeoutMs: timeoutMs(api, timeout) };
    const expectation = matcher.expectation;
    const expected = matcher.expected(state.isNot);
    const params = { ...matcher.params, isNot: state.isNot };
    const templateError = matcher.templateError;
    try {
      if (actual instanceof Page)
        await send["expect.page"](site, call, {
          page: await actual._brand(api),
          ...params,
          matcher: name,
          expectation,
          expected,
          templateError
        });
      else if (actual instanceof Locator)
        await send["expect.locator"](site, call, {
          target: await actual._frame._locatorBrand(api, actual._selector),
          ...params,
          matcher: name,
          expectation,
          expected,
          templateError
        });
    } catch (error) {
      if (error instanceof Error)
        completeMatcherResult(error, name, state, matcher, timeout);
      if (state.message && error instanceof Error)
        error.message = `${state.message}

${error.message}`;
      throw error;
    }
  }
  function failedHead(name, state, actual, expectation) {
    const locator = actual instanceof Locator ? `Locator: ${actual}
` : "";
    return `${header(name, state, actual instanceof Locator ? "locator" : "page", expectation)} failed

${locator}`;
  }
  function abortedAssertion(name, state, expected, printed, signal) {
    const message = `${printed}Error: ${assertionAbortedMessage(signal.reason)}
`;
    const error = assertionError(state.message ? `${state.message}

${message}` : message);
    Reflect.set(error, "matcherResult", {
      message,
      pass: state.isNot,
      actual: undefined,
      name,
      expected,
      log: undefined,
      timeout: undefined,
      ariaSnapshot: undefined
    });
    throw error;
  }
  function isMatcherFacts(value) {
    return typeof value === "object" && value !== null && Array.isArray(Reflect.get(value, "log")) && typeof Reflect.get(value, "timedOut") === "boolean";
  }
  function completeMatcherResult(error, name, state, matcher, timeout) {
    const facts = Reflect.get(error, "matcherResult");
    if (!isMatcherFacts(facts))
      return;
    Reflect.set(error, "matcherResult", {
      message: error.message,
      pass: state.isNot,
      actual: facts.actual,
      name,
      expected: matcher.value,
      log: facts.log,
      timeout: facts.timedOut ? timeout : undefined,
      ariaSnapshot: facts.ariaSnapshot
    });
  }
  async function urlPredicate(page, site, predicate, state, options) {
    const signal = readSignal("expect.toHaveURL", options);
    if (signal?.aborted)
      abortedAssertion("toHaveURL", state, undefined, `${header("toHaveURL", state, "page")} failed

Expected: predicate to ${state.isNot ? "fail" : "succeed"}
`, signal);
    const timeout = options?.timeout ?? state.config.timeout;
    const deadline = Date.now() + timeout;
    let candidate = URL.parse(page.url()) ?? page.url();
    for (;; ) {
      let passed;
      try {
        passed = Boolean(await predicate(candidate));
      } catch (error) {
        throw prefixed("expect.toHaveURL", error);
      }
      if (passed !== state.isNot)
        return;
      const remaining = deadline - Date.now();
      if (timeout !== 0 && remaining <= 0)
        fail(state, `${header("toHaveURL", state, "page")} failed

Expected: predicate to ${state.isNot ? "fail" : "succeed"}
Received: ${stringify(page.url())}
Timeout: ${timeout}ms`);
      const tested = hrefOf(candidate);
      let committed;
      try {
        await page._waitForURL("expect.toHaveURL", site, page._mainFrame, (url) => {
          if (hrefOf(url) === tested)
            return false;
          committed = url;
          return true;
        }, { timeout: timeout === 0 ? 0 : remaining, waitUntil: "commit" });
      } catch (error) {
        if (Reflect.get(Object(error), "timeout") !== true && !(error instanceof Error && error.name === "TimeoutError"))
          throw error;
      }
      candidate = committed ?? URL.parse(page.url()) ?? page.url();
    }
  }
  function hrefOf(url) {
    return typeof url === "object" && url !== null ? String(Reflect.get(url, "href")) : String(url);
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/unsupported.ts
  var NETWORK = "network interception is not available in Neo";
  var NO_HANDLES = "Neo returns values as JSON, without handles; use evaluate()";
  var NO_INSPECTOR = "there is no inspector in Neo";
  var NO_TOUCH = "Neo has no touch input; use click()";
  var PROFILE = "cookies and storage stay with the owner's signed-in profile";
  var OWNED = "Neo owns the browser and its profile; close a tab with page.close()";
  var TRACE = "Neo records its own trace of every run";
  var ROOTED = "element handles cannot root a selector in Neo; use locator.locator(selector) instead";
  var UNSUPPORTED2 = {
    Selectors: {
      register: "custom selector engines are not available in Neo; locate with CSS, text, role or test-id selectors"
    },
    Browser: {
      bind: "Neo does not share its browser",
      browserType: {
        hint: "Neo drives its own BrowserOS; there is no browser type to launch",
        kind: "sync"
      },
      close: OWNED,
      newBrowserCDPSession: "raw CDP sessions are not available in Neo",
      newContext: "Neo has one browser profile; open a tab with context.newPage()",
      newPage: "Neo has one browser profile; open a tab with context.newPage()",
      startTracing: TRACE,
      stopTracing: TRACE,
      unbind: "Neo does not share its browser"
    },
    BrowserContext: {
      addCookies: PROFILE,
      clearCookies: PROFILE,
      clearPermissions: "permissions are the owner's profile settings",
      close: OWNED,
      cookies: PROFILE,
      grantPermissions: "permissions are the owner's profile settings",
      newCDPSession: "raw CDP sessions are not available in Neo",
      route: NETWORK,
      routeFromHAR: NETWORK,
      routeWebSocket: NETWORK,
      setExtraHTTPHeaders: "network settings are not available in Neo",
      setGeolocation: "geolocation is the owner's profile setting",
      setHTTPCredentials: "network settings are not available in Neo",
      setOffline: "network settings are not available in Neo",
      setStorageState: PROFILE,
      storageState: PROFILE,
      unroute: NETWORK,
      unrouteAll: NETWORK,
      clock: {
        hint: "clock emulation is not available in Neo",
        kind: "property"
      },
      credentials: {
        hint: "credentials stay with the owner's profile",
        kind: "property"
      },
      debugger: {
        hint: "the debugger is not available in Neo",
        kind: "property"
      },
      request: {
        hint: "API requests are not available in Neo; fetch from the page with page.evaluate()",
        kind: "property"
      },
      tracing: { hint: TRACE, kind: "property" }
    },
    Page: {
      bringToFront: "Neo keeps agent tabs in the background; act on the page directly",
      cancelPickLocator: NO_INSPECTOR,
      clearConsoleMessages: "Neo reads the browser's own console history and cannot clear it; keep the messages after a message's timestamp() instead",
      clearPageErrors: "Neo reads the browser's own error history and cannot clear it; compare with an earlier page.pageErrors() instead",
      evaluateHandle: NO_HANDLES,
      hideHighlight: NO_INSPECTOR,
      pause: NO_INSPECTOR,
      pickLocator: NO_INSPECTOR,
      requests: "Neo does not record network requests",
      route: NETWORK,
      routeFromHAR: NETWORK,
      routeWebSocket: NETWORK,
      setExtraHTTPHeaders: "network settings are not available in Neo",
      tap: NO_TOUCH,
      unroute: NETWORK,
      unrouteAll: NETWORK,
      waitForRequest: "Neo does not report network events; wait for what the page shows instead",
      waitForResponse: "Neo does not report network events; wait for what the page shows instead",
      clock: {
        hint: "clock emulation is not available in Neo",
        kind: "property"
      },
      coverage: { hint: "coverage is not available in Neo", kind: "property" },
      request: {
        hint: "API requests are not available in Neo; fetch from the page with page.evaluate()",
        kind: "property"
      },
      screencast: {
        hint: "Neo records its own screencast of every tab",
        kind: "property"
      },
      touchscreen: {
        hint: "Neo has no touch input; use page.mouse",
        kind: "property"
      },
      webmcp: { hint: "WebMCP is not available in Neo", kind: "property" }
    },
    Frame: {
      evaluateHandle: NO_HANDLES,
      frameElement: "locate the iframe from its parent instead: page.locator('iframe')",
      tap: NO_TOUCH,
      webmcp: { hint: "WebMCP is not available in Neo", kind: "property" }
    },
    Locator: {
      evaluateHandle: NO_HANDLES,
      hideHighlight: NO_INSPECTOR,
      highlight: NO_INSPECTOR,
      tap: NO_TOUCH
    },
    FrameLocator: {},
    Keyboard: {},
    Mouse: {},
    ElementHandle: {
      contentFrame: "use page.frameLocator() or locator.contentFrame() to enter a frame",
      evaluateHandle: NO_HANDLES,
      getProperties: "Neo returns values as JSON; read them with elementHandle.evaluate(el => el.prop)",
      getProperty: "Neo returns values as JSON; read them with elementHandle.evaluate(el => el.prop)",
      jsonValue: "Neo returns values as JSON; read them with elementHandle.evaluate(el => el.prop)",
      ownerFrame: "use page.frames() to find a frame",
      tap: NO_TOUCH,
      waitForSelector: ROOTED
    },
    Download: {
      cancel: "Neo keeps the run's downloads; it cannot cancel one",
      createReadStream: "Neo gives a script the saved file, not its bytes: await download.path() and upload it with setInputFiles; the host reads the bytes from the run",
      delete: "Neo keeps the run's downloads; it cannot delete one"
    },
    Response: {
      body: "Neo does not read response bodies; read the page with page.content() or page.evaluate()",
      json: "Neo does not read response bodies; read the page with page.content() or page.evaluate()",
      request: { hint: "Neo does not report requests", kind: "sync" },
      securityDetails: "Neo does not report TLS details",
      serverAddr: "Neo does not report server addresses",
      text: "Neo does not read response bodies; read the page with page.content() or page.evaluate()"
    },
    expect: {
      extend: { hint: "custom matchers are not available in Neo", kind: "sync" },
      getState: {
        hint: "expect's test state is not available in Neo",
        kind: "sync"
      },
      soft: {
        hint: "soft assertions are not available in Neo; catch the error to continue",
        kind: "sync"
      },
      toBeOK: "use expect(response.ok()).toBe(true)",
      toHaveScreenshot: "visual comparisons are not available in Neo",
      toMatchSnapshot: "snapshot files are not available in Neo"
    }
  };
  function hintOf(entry) {
    return typeof entry === "string" ? entry : entry.hint;
  }
  function apiName(className, member) {
    return `${className.charAt(0).toLowerCase()}${className.slice(1)}.${member}`;
  }
  function define(target, className, member, entry) {
    const api = apiName(className, member);
    const error = () => unsupportedError(api, hintOf(entry));
    if (typeof entry !== "string" && entry.kind === "property") {
      Object.defineProperty(target, member, {
        configurable: true,
        get: () => {
          throw error();
        }
      });
      return;
    }
    const method = typeof entry !== "string" && entry.kind === "sync" ? () => {
      throw error();
    } : () => Promise.reject(error());
    Object.defineProperty(target, member, {
      configurable: true,
      writable: true,
      value: method
    });
  }
  function installUnsupported(classes) {
    for (const [className, members] of Object.entries(UNSUPPORTED2)) {
      if (className === "expect")
        continue;
      const prototype = classes[className].prototype;
      for (const [member, entry] of Object.entries(members))
        define(prototype, className, member, entry);
    }
  }
  function installUnsupportedExpect(target, part) {
    for (const [member, entry] of Object.entries(UNSUPPORTED2.expect))
      if (member.startsWith("to") === (part === "matchers"))
        define(target, "expect", member, entry);
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/expect.ts
  function isURLPattern(value) {
    return typeof value === "object" && value !== null && typeof Reflect.get(value, "test") === "function" && Object.prototype.toString.call(value) === "[object URLPattern]";
  }
  function retrying(name, site, actual, state, args) {
    const expected = args[0];
    if (name === "toHaveURL" && (typeof expected === "function" || isURLPattern(expected))) {
      if (!(actual instanceof Page))
        throw plainError("expect.toHaveURL", `toHaveURL can be only used with Page object, was called with ${receiverText(actual)}`);
      const predicate = isURLPattern(expected) ? (url) => expected.test(hrefOf(url)) : expected;
      return urlPredicate(actual, site, predicate, state, args[1]);
    }
    const build = RETRYING[name];
    return retry(name, site, actual, state, Reflect.apply(build, undefined, args));
  }
  function matchers(actual, state) {
    const built = {};
    for (const name of Object.keys(valueMatchers(actual, state)))
      built[name] = (...args) => {
        const run = (value) => Reflect.apply(valueMatchers(value, state)[name], undefined, args);
        return state.promise ? settle2(actual, state, run, name) : run(actual);
      };
    for (const name of Object.keys(RETRYING))
      built[name] = (...args) => {
        const site = captureSite();
        return state.promise ? settle2(actual, state, (value) => retrying(name, site, value, state, args), name) : retrying(name, site, actual, state, args);
      };
    built.toPass = (options) => toPass(actual, state, options);
    installUnsupportedExpect(built, "matchers");
    Object.defineProperty(built, "not", {
      get: () => matchers(actual, { ...state, isNot: !state.isNot })
    });
    Object.defineProperty(built, "resolves", {
      get: () => matchers(actual, { ...state, promise: "resolves" })
    });
    Object.defineProperty(built, "rejects", {
      get: () => matchers(actual, { ...state, promise: "rejects" })
    });
    return built;
  }
  async function settle2(actual, state, match, name) {
    const subject = typeof actual === "function" ? Reflect.apply(actual, undefined, []) : actual;
    if (!(subject instanceof Promise) && typeof Reflect.get(Object(subject), "then") !== "function")
      fail(state, `${header(name, state)}

received value must be a promise or a function returning a promise
Received: ${stringify(actual)}`);
    let value;
    try {
      value = await subject;
    } catch (reason) {
      if (state.promise === "resolves")
        fail(state, `${header(name, state)}

Received promise rejected instead of resolved
Rejected to value: ${stringify(reason)}`);
      await match(reason);
      return;
    }
    if (state.promise === "rejects")
      fail(state, `${header(name, state)}

Received promise resolved instead of rejected
Resolved to value: ${stringify(value)}`);
    await match(value);
  }
  var INTERVALS = [100, 250, 500, 1000];
  async function toPass(callback, state, options = {}) {
    if (typeof callback !== "function")
      throw plainError("expect.toPass", "toPass: expected a function");
    const timeout = options.timeout ?? 0;
    const intervals = options.intervals ?? INTERVALS;
    const deadline = timeout ? Date.now() + timeout : Number.POSITIVE_INFINITY;
    for (let attempt = 0;; attempt++) {
      let error;
      try {
        await Reflect.apply(callback, undefined, []);
      } catch (caught) {
        error = caught;
      }
      const passed = error === undefined;
      if (passed !== state.isNot)
        return;
      const wait = intervals[Math.min(attempt, intervals.length - 1)] ?? 1000;
      if (Date.now() + wait > deadline) {
        const last = error instanceof Error ? `${error.message}

` : "";
        fail(state, `${last}Call Log:
- Timeout ${timeout}ms exceeded while waiting on the predicate`);
      }
      await sleep("expect.toPass", wait);
    }
  }
  function poll(generator, state, options = {}) {
    if (typeof generator !== "function")
      throw plainError("expect.poll", "expect.poll: expected a function");
    const timeout = options.timeout ?? state.config.timeout;
    const intervals = options.intervals ?? INTERVALS;
    const polled = (isNot) => {
      const result = {};
      for (const name of Object.keys(valueMatchers(undefined, state)))
        result[name] = (...args) => (async () => {
          const deadline = Date.now() + timeout;
          for (let attempt = 0;; attempt++) {
            const value = await Reflect.apply(generator, undefined, []);
            try {
              Reflect.apply(valueMatchers(value, { ...state, isNot })[name], undefined, args);
              return;
            } catch (error) {
              const wait = intervals[Math.min(attempt, intervals.length - 1)] ?? 1000;
              if (timeout !== 0 && Date.now() + wait > deadline) {
                const message = error instanceof Error ? error.message : String(error);
                throw assertionError(`${message}

Call Log:
- Timeout ${timeout}ms exceeded while waiting on the predicate`);
              }
              await sleep("expect.poll", wait);
            }
          }
        })();
      const built = result;
      Object.defineProperty(built, "not", { get: () => polled(!isNot) });
      return built;
    };
    return polled(state.isNot);
  }
  function createExpect(config = { timeout: DEFAULT_EXPECT_TIMEOUT }) {
    const expect = (actual, messageOrOptions) => {
      const message = typeof messageOrOptions === "string" ? messageOrOptions : messageOrOptions?.message;
      return matchers(actual, { isNot: false, promise: "", config, message });
    };
    expect.any = (expected) => new Any(expected);
    expect.anything = () => new Anything(false);
    expect.arrayContaining = (expected) => new ArrayContaining(expected, false);
    expect.arrayOf = (expected) => new ArrayOf(expected, false);
    expect.objectContaining = (expected) => new ObjectContaining(expected, false);
    expect.stringContaining = (expected) => new StringContaining(expected, false);
    expect.stringMatching = (expected) => new StringMatching(expected, false);
    expect.closeTo = (expected, precision = 2) => new CloseTo(expected, precision, false);
    expect.not = {
      arrayContaining: (expected) => new ArrayContaining(expected, true),
      arrayOf: (expected) => new ArrayOf(expected, true),
      objectContaining: (expected) => new ObjectContaining(expected, true),
      stringContaining: (expected) => new StringContaining(expected, true),
      stringMatching: (expected) => new StringMatching(expected, true),
      closeTo: (expected, precision = 2) => new CloseTo(expected, precision, true)
    };
    expect.configure = (options = {}) => {
      if (options.soft)
        throw unsupportedError("expect.configure", "soft assertions are not available in Neo; catch the error to continue");
      return createExpect({ timeout: options.timeout ?? config.timeout });
    };
    expect.poll = (generator, options) => poll(generator, { isNot: false, promise: "", config, message: options?.message }, options);
    installUnsupportedExpect(expect, "statics");
    return expect;
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/playwright.ts
  class Selectors {
    setTestIdAttribute(attributeName) {
      setTestIdAttribute(attributeName);
    }
  }
  function createPlaywright() {
    const sample = localTimeout("");
    if (sample === null)
      throw internalError("playwright", "claw-sdk's bootstrap has no TimeoutError");
    return {
      selectors: new Selectors,
      errors: { TimeoutError: sample.constructor }
    };
  }

  // crates/neo-sdk/neo-playwright-js/src/prelude/index.ts
  installUnsupported({
    Selectors,
    Browser,
    BrowserContext,
    Page,
    Frame,
    Locator,
    FrameLocator,
    Keyboard,
    Mouse,
    ElementHandle,
    Download,
    Response
  });
  var context2 = new BrowserContext;
  var browser = new Browser(context2);
  var expect2 = createExpect();
  registerBrand("page", (json) => context2._pageFromResult(json));
  registerBrand("element", (json) => {
    const brand = elementBrand(json);
    return brand ? new ElementHandle(context2._handOut(context2._pageFor(brand.page)), brand) : json;
  });
  registerBrand("bytes", (json) => Buffer.from(String(Reflect.get(json, "base64") ?? ""), "base64"));
  onReply((reply) => context2._applyReply(reply));
  onSettle(() => context2._settleFrames());
  provide("page", awaitsProviders() ? async (init) => {
    const page = context2._runPage(init);
    await context2._readInitialFrames(page);
    return page;
  } : (init) => context2._runPage(init));
  provide("context", () => context2);
  provide("browser", () => browser);
  provide("expect", () => expect2);
  provide("playwright", () => createPlaywright());
  provide("Buffer", () => Buffer);
})();
