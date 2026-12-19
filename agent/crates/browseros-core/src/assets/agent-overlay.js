// biome-ignore-all lint: Injected through Runtime.evaluate; Rust fills the __BROWSEROS_OVERLAY_*__ placeholders.
// biome-ignore format: Keep the injected expression byte-oriented.
// Icons: Phosphor (MIT License, Copyright (c) 2020 Phosphor Icons), path data inlined.
((cmd) => {
  try {
    if (window.top !== window) return { status: 'skipped', reason: 'not-top' };
    if (!document.documentElement || typeof document.createElement !== 'function') {
      return { status: 'skipped', reason: 'unsupported' };
    }
    const key = Symbol.for('browseros.agentOverlay');
    let api = window[key];
    // The isolated world survives a server update. Retire old listeners without losing
    // a takeover whose binding notification may still be in flight.
    const version = 4;
    if (api?.version !== version) {
      const previousReply = api?.beat(35000);
      api?.dispose();
      const ICON = {
        grab: 'M188,76a31.85,31.85,0,0,0-11.21,2,32,32,0,0,0-48.79-11A32,32,0,0,0,76,92v16H68a32,32,0,0,0-32,32v12a92,92,0,0,0,184,0V108A32,32,0,0,0,188,76Zm8,76a68,68,0,0,1-136,0V140a8,8,0,0,1,8-8h8v20a12,12,0,0,0,24,0V92a8,8,0,0,1,16,0v28a12,12,0,0,0,24,0V92a8,8,0,0,1,16,0v28a12,12,0,0,0,24,0V108a8,8,0,0,1,16,0Z',
        check: 'M232.49,80.49l-128,128a12,12,0,0,1-17,0l-56-56a12,12,0,1,1,17-17L96,183,215.51,63.51a12,12,0,0,1,17,17Z',
        close: 'M208.49,191.51a12,12,0,0,1-17,17L128,145,64.49,208.49a12,12,0,0,1-17-17L111,128,47.51,64.49a12,12,0,0,1,17-17L128,111l63.51-63.52a12,12,0,0,1,17,17L145,128Z',
      };
      const icon = (name) => `<svg viewBox="0 0 256 256" aria-hidden="true"><path fill="currentColor" d="${ICON[name]}"/></svg>`;
      // The neo blue tokens match claw-app's newtab styles. @property does not register inside a
      // shadow tree, so the travelling band rotates a conic layer instead of animating an angle.
      const CSS = `
/* An important :host rule beats every page rule and the host's inline style, so the reset and the
   stacking must both live here: a reset alone leaves the host static, under any z-indexed page content.
   At the maximum z-index a tie goes to tree order, and the host goes after <body>. */
:host { all: initial !important; display: block !important; position: fixed !important; inset: 0 !important;
  z-index: 2147483647 !important; pointer-events: none !important; contain: strict !important; }
@media print { :host { display: none !important; } }
* { box-sizing: border-box; }
.layer { position: fixed; inset: 0; pointer-events: none; font: 400 14px/1.3 -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, Roboto, "Helvetica Neue", Arial, sans-serif;
  color: #fff; -webkit-font-smoothing: antialiased; --out: cubic-bezier(0.16, 1, 0.3, 1); --spring: cubic-bezier(0.34, 1.56, 0.64, 1); }
.layer[data-capture="hidden"] { opacity: 0 !important; }
.layer[data-capture="hidden"] button:not(:active):not([data-pressed]) { pointer-events: none; }
.tint { position: absolute; inset: 0; opacity: 0; transition: opacity 0.7s var(--out);
  background: radial-gradient(120% 90% at 50% 50%, transparent 62%, rgba(2,84,236,0.12) 100%), linear-gradient(rgba(2,84,236,0.035), rgba(2,84,236,0.035)); }
.layer[data-state="working"] .tint { opacity: 1; }
.layer[data-state="between"] .tint { opacity: 0.6; }
.edge { position: absolute; inset: 0; padding: 3px; overflow: hidden; opacity: 0; transform: scale(1.02);
  -webkit-mask: linear-gradient(#000 0 0) content-box, linear-gradient(#000 0 0); -webkit-mask-composite: xor; mask-composite: exclude;
  transition: opacity 0.6s var(--out), transform 0.8s var(--out); }
.edge i { position: absolute; left: 50%; top: 50%; width: 200vmax; height: 200vmax; margin: -100vmax 0 0 -100vmax;
  background: conic-gradient(rgba(2,84,236,0) 0deg, #0254ec 30deg, #7fb4ff 62deg, #fff 72deg, #3d7bff 92deg, rgba(2,84,236,0) 150deg, rgba(2,84,236,0) 180deg, #0254ec 210deg, #7fb4ff 242deg, #3d7bff 270deg, rgba(2,84,236,0) 330deg);
  animation: spin 4.8s linear infinite; }
.edge-base { position: absolute; inset: 0; opacity: 0; transition: opacity 0.5s, box-shadow 0.5s;
  box-shadow: inset 0 0 0 1.5px rgba(2,84,236,0.45), inset 0 0 22px rgba(2,84,236,0.16); }
.layer[data-state="working"] .edge { opacity: 1; transform: none; }
.layer[data-state="between"] .edge { opacity: 0.6; transform: none; }
.layer[data-state="between"] .edge i { animation-duration: 8s; }
.layer[data-state="working"] .edge-base, .layer[data-state="between"] .edge-base { opacity: 1; }
.layer[data-state="finished"] .edge-base { opacity: 1; box-shadow: inset 0 0 0 2px rgba(47,224,140,0.9), inset 0 0 22px rgba(47,224,140,0.18); }
.layer[data-fade="on"] .edge-base, .layer[data-fade="on"] .island { opacity: 0 !important; transition: opacity 1.2s; }
.bloom { position: absolute; inset: 0; opacity: 0; background: radial-gradient(70% 60% at 50% 100%, rgba(47,224,140,0.25), transparent 70%); }
.layer[data-state="finished"] .bloom { animation: bloom 1.8s var(--out) forwards; }
.ring { position: absolute; left: 0; top: 0; width: 10px; height: 10px; border-radius: 12px; opacity: 0;
  box-shadow: 0 0 0 2px #0254ec, 0 0 0 7px rgba(2,84,236,0.16), 0 0 28px 4px rgba(2,84,236,0.25);
  transition: transform 0.6s cubic-bezier(0.22,1,0.36,1), width 0.6s cubic-bezier(0.22,1,0.36,1), height 0.6s cubic-bezier(0.22,1,0.36,1), opacity 0.4s; }
.layer[data-state="working"] .ring[data-show="on"] { opacity: 1; }
.island { position: absolute; bottom: 18px; left: 50%; width: min(460px, calc(100% - 32px)); transform: translateX(-50%);
  pointer-events: none; color: #fff; background: rgba(12,39,66,0.9); -webkit-backdrop-filter: blur(18px) saturate(160%); backdrop-filter: blur(18px) saturate(160%);
  border: 1px solid rgba(255,255,255,0.12); border-radius: 18px;
  box-shadow: 0 1px 0 rgba(255,255,255,0.14) inset, 0 18px 50px -12px rgba(2,22,51,0.55), 0 0 0 6px rgba(2,84,236,0.10);
  transition: opacity 0.4s var(--out); }
.layer[data-top] .island { top: 18px; bottom: auto; }
.row { display: flex; align-items: center; gap: 12px; padding: 10px; }
.mark { position: relative; width: 36px; height: 36px; flex: none; display: grid; place-items: center; }
.mark > svg { position: relative; z-index: 1; width: 30px; height: 30px; border-radius: 8px; display: block; }
.orbit { position: absolute; inset: -3px; border-radius: 11px; overflow: hidden; opacity: 0; transition: opacity 0.3s; }
.orbit i { position: absolute; left: 50%; top: 50%; width: 64px; height: 64px; margin: -32px 0 0 -32px;
  background: conic-gradient(transparent 0deg, #7fb4ff 90deg, #fff 120deg, transparent 200deg); animation: spin 1.4s linear infinite; }
.layer[data-state="working"] .orbit, .layer[data-state="between"] .orbit { opacity: 1; }
.ok { position: absolute; right: -4px; bottom: -4px; z-index: 2; width: 17px; height: 17px; border-radius: 50%; display: grid; place-items: center;
  background: #2fe08c; color: #0c2742; box-shadow: 0 0 0 2px #0c2742; transform: scale(0); transition: transform 0.45s var(--spring); }
.ok svg { width: 11px; height: 11px; }
.layer[data-state="finished"] .ok { transform: scale(1); }
.copy { flex: 1; min-width: 0; }
.who { font-size: 12px; font-weight: 600; letter-spacing: 0.01em; opacity: 0.7; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.what { position: relative; height: 19px; overflow: hidden; font-size: 15px; font-weight: 700; letter-spacing: -0.01em; line-height: 1.25; }
.what span { position: absolute; left: 0; top: 0; max-width: 100%; white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  transition: transform 0.45s var(--out), opacity 0.35s, filter 0.35s; }
.what span[data-at="out"] { transform: translateY(-110%); opacity: 0; filter: blur(3px); }
.what span[data-at="in"] { transform: translateY(110%); opacity: 0; filter: blur(3px); }
button { pointer-events: auto; font: inherit; font-size: 13.5px; font-weight: 700; line-height: 1; border-radius: 11px; border: 0; margin: 0; cursor: pointer; white-space: nowrap;
  padding: 9px 13px; display: inline-flex; align-items: center; gap: 7px; transition: background 0.2s; }
button:active { background: rgba(255,255,255,0.24); }
/* The icon and label are replaced on completion. Keep the native button
   itself as the press target so a release still produces a click. */
button * { pointer-events: none; }
button svg { width: 16px; height: 16px; flex: none; }
button:focus-visible { outline: 2px solid #7fb4ff; outline-offset: 2px; }
.ghost { justify-content: center; background: rgba(255,255,255,0.10); color: #fff; }
.ghost:hover { background: rgba(255,255,255,0.18); }
@keyframes spin { to { transform: rotate(360deg); } }
@keyframes bloom { 0% { opacity: 0; } 25% { opacity: 1; } 100% { opacity: 0; } }
/* Equal widths keep the original hit box when Take over becomes Close mid-gesture. */
@media (min-width: 561px) { .main { min-width: 116px; } }
@media (max-width: 560px) { .main span { display: none; } }
@media (prefers-reduced-motion: reduce) {
  .edge i, .orbit i, .bloom { animation: none !important; }
  .ring, .island, .edge { transition: opacity 0.2s !important; }
}
@media (prefers-reduced-transparency: reduce) {
  .island { background: #0c2742; -webkit-backdrop-filter: none; backdrop-filter: none; }
}`;
      const COPY = {
        working: 'BrowserOS neo is working on this page',
        finished: 'BrowserOS neo',
        done: 'Finished. The page is yours.',
        between: 'Working out the next step',
      };
      const ACTIVE = new Set(['working', 'between']);
      let host = null;
      let layer = null;
      let el = {};
      let state = null;
      let label = '';
      let taken = previousReply?.status === 'person';
      let queue = previousReply?.events || [];
      let captureDepth = 0;
      // Only a dispatch of Tab should skip our button. Overlapping permits expire
      // independently, even when a cancelled action never calls resumeInput.
      const yields = new Map();
      let yieldSeq = 0;
      const syncYields = () => {
        const index = Array.from(yields.values()).some(
          ({ permit }) => permit?.type === 'keydown' && permit.code === 'Tab') ? -1 : 0;
        if (el.main && el.main.tabIndex !== index) el.main.tabIndex = index;
      };
      let timers = {};
      const clear = (name) => { clearTimeout(timers[name]); timers[name] = null; };
      const later = (name, ms, fn) => { clear(name); timers[name] = setTimeout(fn, ms); };
      const emit = (event) => {
        const entry = { ...event, at: Date.now() };
        queue.push(entry);
        if (queue.length > 20) queue = queue.slice(-20);
        try {
          if (typeof globalThis.__browserosOverlay === 'function') globalThis.__browserosOverlay(JSON.stringify(entry));
        } catch (_) {}
      };
      const swapText = (text) => {
        const current = el.what.querySelector('span:not([data-at="out"])');
        if (current && current.textContent === text) return;
        const next = document.createElement('span');
        next.dataset.at = 'in';
        next.textContent = text;
        el.what.append(next);
        requestAnimationFrame(() => requestAnimationFrame(() => {
          delete next.dataset.at;
          if (current) current.dataset.at = 'out';
        }));
        setTimeout(() => { if (current) current.remove(); }, 500);
      };
      const setMain = (text, iconName, handler) => {
        el.main.innerHTML = `${icon(iconName)}<span></span>`;
        el.main.querySelector('span').textContent = text;
        el.main.setAttribute('aria-label', text);
        el.main.onclick = (event) => {
          event.stopPropagation();
          if (event.isTrusted && event.button === 0) handler();
        };
      };
      const setRing = (rect) => {
        if (!rect || !(rect.width > 0) || !(rect.height > 0)) { el.ring.dataset.show = 'off'; return; }
        const pad = 6;
        el.ring.style.width = `${rect.width + pad * 2}px`;
        el.ring.style.height = `${rect.height + pad * 2}px`;
        el.ring.style.transform = `translate(${rect.x - pad}px, ${rect.y - pad}px)`;
        el.ring.dataset.show = 'on';
      };
      const takeOver = (via) => {
        if (!ACTIVE.has(state)) return;
        taken = true;
        emit({ type: 'take-over', via });
        dispose();
      };
      const enter = (next, command) => {
        const previous = state;
        state = next;
        if (layer) delete layer.dataset.fade;
        if (typeof command.label === 'string' && command.label) label = command.label;
        clear('finish');
        if (next === 'working' || next === 'between') {
          el.who.textContent = COPY.working;
          swapText(next === 'between' ? (command.label || COPY.between) : label);
          if (next === 'working') setRing(command.rect); else setRing(null);
          if (previous !== 'working' && previous !== 'between') setMain('Take over', 'grab', () => takeOver('button'));
        } else if (next === 'finished') {
          setRing(null);
          el.who.textContent = COPY.finished;
          swapText(COPY.done);
          setMain('Close', 'close', dispose);
          later('finish', command.finishMs || 3000, () => {
            if (layer) layer.dataset.fade = 'on';
            later('finish', 1400, dispose);
          });
        }
        layer.dataset.state = state;
      };
      // CDP and hardware both produce trusted events. Match only the dispatch
      // that could invoke a control, never exempt an entire action or text edit.
      const permitted = (event) => {
        for (const { permit } of yields.values()) {
          if (permit && !permit.used && permit.type === event.type && permit.code === (event.code || (event.key === ' ' ? 'Space' : event.key))) {
            permit.used = true;
            return true;
          }
        }
        return false;
      };
      const onKey = (event) => {
        if (!event.isTrusted || event.key !== 'Escape' || !ACTIVE.has(state) || permitted(event)) return;
        event.preventDefault();
        event.stopImmediatePropagation();
        takeOver('esc');
      };
      const onButtonKey = (event) => {
        if (event.isTrusted && ['Enter', ' ', 'Space'].includes(event.key) && permitted(event)) {
          event.preventDefault();
          event.stopPropagation();
        }
      };
      // Another CDP mouse move with buttons=0 clears CSS :active even though
      // there was no release. Track actual presses until up or cancel, including
      // a release outside the control. These observers never cancel page input.
      const presses = new Set();
      const startPress = (event) => {
        if (!event.isTrusted) return;
        presses.add(event.pointerId);
        el.main.dataset.pressed = '';
      };
      const endPress = (event) => {
        if (event.isTrusted && presses.delete(event.pointerId) && !presses.size) delete el.main.dataset.pressed;
      };
      // Both senders hit the same native button. Move only on an actual collision
      // and keep that edge until another collision, including across heartbeats.
      const prepare = (points) => {
        if (taken) return 'person';
        if (!layer) return 'absent';
        const overlaps = () => {
          const r = el.main.getBoundingClientRect();
          return points.some(({ x, y }) => x >= r.left - 1 && x <= r.right + 1 && y >= r.top - 1 && y <= r.bottom + 1);
        };
        if (!overlaps()) return 'clear';
        if (presses.size || el.main.matches(':active')) return 'busy';
        layer.toggleAttribute('data-top');
        if (!overlaps()) return 'moved';
        layer.toggleAttribute('data-top');
        return 'busy';
      };
      const mount = () => {
        host = document.createElement('browseros-agent-overlay');
        host.setAttribute('data-browseros-agent-overlay', '');
        for (const [name, value] of Object.entries({ all: 'initial', position: 'fixed', inset: '0', 'pointer-events': 'none',
          'z-index': '2147483647', display: 'block', contain: 'strict' })) {
          host.style.setProperty(name, value, 'important');
        }
        if (typeof host.attachShadow !== 'function') { host = null; return false; }
        const shadow = host.attachShadow({ mode: 'closed' });
        if (typeof CSSStyleSheet === 'function' && 'adoptedStyleSheets' in shadow) {
          // CSSOM also works on pages whose CSP forbids inline style elements.
          const sheet = new CSSStyleSheet();
          sheet.replaceSync(CSS);
          shadow.adoptedStyleSheets = [sheet];
        } else {
          const style = document.createElement('style');
          style.textContent = CSS;
          shadow.appendChild(style);
        }
        layer = document.createElement('div');
        layer.className = 'layer';
        layer.innerHTML = `<div class="tint"></div><div class="edge"><i></i></div><div class="edge-base"></div>
<div class="bloom"></div><div class="ring"></div>
<div class="island"><div class="row"><div class="mark" aria-hidden="true"><span class="orbit"><i></i></span>__BROWSEROS_OVERLAY_MARK__<span class="ok">${icon('check')}</span></div>
<div class="copy" aria-hidden="true"><div class="who"></div><div class="what"></div></div><button class="ghost main" type="button"></button></div></div>`;
        shadow.appendChild(layer);
        el = {
          ring: layer.querySelector('.ring'), who: layer.querySelector('.who'), what: layer.querySelector('.what'),
          main: layer.querySelector('.main'),
        };
        // Everything else is transparent to hit testing. Contain the entire gesture
        // here, including events targeted at the icon, without cancelling native focus.
        for (const type of ['dblclick', 'auxclick', 'contextmenu', 'mousedown', 'mouseup', 'mousemove',
          'pointerdown', 'pointermove', 'pointerup', 'pointercancel', 'touchstart', 'touchmove', 'touchend', 'touchcancel']) {
          el.main.addEventListener(type, (event) => event.stopPropagation());
        }
        el.main.addEventListener('pointerdown', startPress);
        window.addEventListener('pointerup', endPress, true);
        window.addEventListener('pointercancel', endPress, true);
        el.main.addEventListener('keydown', onButtonKey);
        el.main.addEventListener('keyup', onButtonKey);
        window.addEventListener('keydown', onKey, true);
        // Both sit at the maximum z-index, where tree order decides: neo's pointer stays on top.
        const pointer = document.querySelector('browseros-agent-pointer');
        document.documentElement.insertBefore(host, pointer && pointer.parentNode === document.documentElement ? pointer : null);
        return true;
      };
      const dispose = () => {
        for (const name of Object.keys(timers)) clear(name);
        window.removeEventListener('keydown', onKey, true);
        window.removeEventListener('pointerup', endPress, true);
        window.removeEventListener('pointercancel', endPress, true);
        presses.clear();
        try { if (host) host.remove(); } catch (_) {}
        host = layer = null;
        el = {};
        state = null;
        for (const { timer } of yields.values()) clearTimeout(timer);
        yields.clear();
        captureDepth = 0;
      };
      const arm = (expiryMs) => later('expiry', expiryMs || 35000, dispose);
      const drain = () => { const events = queue; queue = []; return events; };
      api = {
        version, prepare,
        show(command) {
          if (command.phase === 'quiet') { dispose(); return { status: 'disposed', events: drain() }; }
          // A local take over wins until the server has heard it and answers with resume.
          if (taken && !command.resume) return { status: 'person', events: drain() };
          if (command.resume) {
            // The server has the take over already; a copy still queued must not end this hold.
            taken = false;
            queue = queue.filter((event) => event.type !== 'take-over');
          }
          if (host && !host.isConnected) { dispose(); }
          if (!host && !mount()) return { status: 'skipped', reason: 'unsupported', events: drain() };
          enter(command.phase, command);
          arm(command.expiryMs);
          return { status: 'shown', state, events: drain() };
        },
        beat(expiryMs) {
          if (!host || !host.isConnected) return { status: taken ? 'person' : 'absent', events: drain() };
          arm(expiryMs);
          return { status: state, events: drain() };
        },
        yieldInput(expiryMs, permit) {
          if (taken) return 'person';
          if (!layer) return 'absent';
          const id = ++yieldSeq;
          const timer = setTimeout(() => { yields.delete(id); syncYields(); }, expiryMs || 30000);
          yields.set(id, { timer, permit });
          syncYields();
          return id;
        },
        resumeInput(id) {
          if (!layer) return false;
          clearTimeout(yields.get(id)?.timer);
          yields.delete(id);
          syncYields();
          return yields.size === 0;
        },
        hide() {
          if (!layer) return false;
          captureDepth += 1;
          layer.dataset.capture = 'hidden';
          return true;
        },
        reveal() {
          if (!layer) return false;
          captureDepth = Math.max(0, captureDepth - 1);
          if (!captureDepth) delete layer.dataset.capture;
          return true;
        },
        dispose() { dispose(); return true; },
      };
      Object.defineProperty(window, key, { value: api, enumerable: false, configurable: true, writable: true });
    }
    if (cmd.op === 'beat') return api.beat(cmd.expiryMs);
    if (cmd.op === 'dispose') return { status: api.dispose() ? 'disposed' : 'absent' };
    return api.show(cmd);
  } catch (_) {
    return { status: 'skipped', reason: 'error', events: [] };
  }
})(__BROWSEROS_OVERLAY_CMD__)
