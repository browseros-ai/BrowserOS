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
    if (!api) {
      const ICON = {
        grab: 'M188,76a31.85,31.85,0,0,0-11.21,2,32,32,0,0,0-48.79-11A32,32,0,0,0,76,92v16H68a32,32,0,0,0-32,32v12a92,92,0,0,0,184,0V108A32,32,0,0,0,188,76Zm8,76a68,68,0,0,1-136,0V140a8,8,0,0,1,8-8h8v20a12,12,0,0,0,24,0V92a8,8,0,0,1,16,0v28a12,12,0,0,0,24,0V92a8,8,0,0,1,16,0v28a12,12,0,0,0,24,0V108a8,8,0,0,1,16,0Z',
        palm: 'M216,104v48a88,88,0,0,1-176,0V64a16,16,0,0,1,32,0v56a8,8,0,0,0,16,0V32a16,16,0,0,1,32,0v80a8,8,0,0,0,16,0V48a16,16,0,0,1,32,0v80.67A48.08,48.08,0,0,0,128,176a8,8,0,0,0,16,0,32,32,0,0,1,32-32,8,8,0,0,0,8-8V104a16,16,0,0,1,32,0Z',
        check: 'M232.49,80.49l-128,128a12,12,0,0,1-17,0l-56-56a12,12,0,1,1,17-17L96,183,215.51,63.51a12,12,0,0,1,17,17Z',
        close: 'M208.49,191.51a12,12,0,0,1-17,17L128,145,64.49,208.49a12,12,0,0,1-17-17L111,128,47.51,64.49a12,12,0,0,1,17-17L128,111l63.51-63.52a12,12,0,0,1,17,17L145,128Z',
      };
      const icon = (name) => `<svg viewBox="0 0 256 256" aria-hidden="true"><path fill="currentColor" d="${ICON[name]}"/></svg>`;
      // The neo blue tokens match claw-app's newtab styles. @property does not register inside a
      // shadow tree, so the travelling band rotates a conic layer instead of animating an angle.
      const CSS = `
/* An important :host rule beats every page rule and the host's inline style, so the reset and the
   stacking must both live here: a reset alone leaves the host static, under any z-indexed page content.
   CSS all: initial excludes direction and unicode-bidi, so both are reset explicitly.
   At the maximum z-index a tie goes to tree order, and the host goes after <body>. */
:host { all: initial !important; display: block !important; position: fixed !important; inset: 0 !important;
  z-index: 2147483647 !important; pointer-events: none !important; contain: strict !important;
  direction: ltr !important; unicode-bidi: isolate !important; }
@media print { :host { display: none !important; } }
* { box-sizing: border-box; }
.layer { position: fixed; inset: 0; pointer-events: none; font: 400 14px/1.3 -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, Roboto, "Helvetica Neue", Arial, sans-serif;
  color: #fff; -webkit-font-smoothing: antialiased; --out: cubic-bezier(0.16, 1, 0.3, 1); --spring: cubic-bezier(0.34, 1.56, 0.64, 1); }
/* Hidden from a capture by opacity, not visibility: a hidden shield would let input through. */
.layer[data-capture="hidden"] { opacity: 0 !important; }
.shield { position: absolute; inset: 0; pointer-events: none; }
.layer[data-held="on"] .shield { pointer-events: auto; cursor: default; touch-action: none; }
.layer[data-yield="on"], .layer[data-yield="on"] * { pointer-events: none !important; }
.tint { position: absolute; inset: 0; opacity: 0; transition: opacity 0.7s var(--out);
  background: radial-gradient(120% 90% at 50% 50%, transparent 62%, rgba(2,84,236,0.12) 100%), linear-gradient(rgba(2,84,236,0.035), rgba(2,84,236,0.035)); }
.layer[data-state="working"] .tint { opacity: 1; }
.layer[data-state="between"] .tint { opacity: 0.6; }
.layer[data-touch="on"] .tint { opacity: 1; background: radial-gradient(120% 90% at 50% 50%, transparent 40%, rgba(2,84,236,0.24) 100%), linear-gradient(rgba(12,39,66,0.10), rgba(12,39,66,0.10)); }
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
.layer[data-touch="on"] .edge i { animation-duration: 1.6s; }
.layer[data-state="working"] .edge-base, .layer[data-state="between"] .edge-base { opacity: 1; }
.layer[data-state="finished"] .edge-base { opacity: 1; box-shadow: inset 0 0 0 2px rgba(47,224,140,0.9), inset 0 0 22px rgba(47,224,140,0.18); }
.layer[data-fade="on"] .edge-base, .layer[data-fade="on"] .island { opacity: 0 !important; transition: opacity 1.2s; }
.bloom { position: absolute; inset: 0; opacity: 0; background: radial-gradient(70% 60% at 50% 100%, rgba(47,224,140,0.25), transparent 70%); }
.layer[data-state="finished"] .bloom { animation: bloom 1.8s var(--out) forwards; }
.ring { position: absolute; left: 0; top: 0; width: 10px; height: 10px; border-radius: 12px; opacity: 0;
  box-shadow: 0 0 0 2px #0254ec, 0 0 0 7px rgba(2,84,236,0.16), 0 0 28px 4px rgba(2,84,236,0.25);
  transition: transform 0.6s cubic-bezier(0.22,1,0.36,1), width 0.6s cubic-bezier(0.22,1,0.36,1), height 0.6s cubic-bezier(0.22,1,0.36,1), opacity 0.4s; }
.layer[data-state="working"] .ring[data-show="on"] { opacity: 1; }
.lens { position: absolute; left: 0; top: 0; width: 64px; height: 64px; margin: -32px 0 0 -32px; border-radius: 50%; opacity: 0; scale: 0.6;
  display: grid; place-items: center; color: #fff; background: rgba(2,84,236,0.55); -webkit-backdrop-filter: blur(6px); backdrop-filter: blur(6px);
  box-shadow: 0 0 0 2px rgba(255,255,255,0.95), 0 0 0 8px rgba(2,84,236,0.22), 0 10px 30px -6px rgba(2,22,51,0.5);
  transition: opacity 0.25s, scale 0.35s var(--spring); }
.lens svg { width: 24px; height: 24px; }
.layer[data-touch="on"] .lens { opacity: 1; scale: 1; animation: breathe 1.6s ease-in-out infinite; }
.ripple { position: absolute; width: 18px; height: 18px; margin: -9px 0 0 -9px; border-radius: 50%; border: 2px solid rgba(255,255,255,0.95);
  box-shadow: 0 0 0 2px rgba(2,84,236,0.6); animation: ripple 0.7s var(--out) forwards; }
.island { position: absolute; bottom: 18px; left: 50%; width: min(460px, calc(100% - 32px)); transform: translate(-50%, 150%); opacity: 0;
  pointer-events: auto; color: #fff; background: rgba(12,39,66,0.9); -webkit-backdrop-filter: blur(18px) saturate(160%); backdrop-filter: blur(18px) saturate(160%);
  border: 1px solid rgba(255,255,255,0.12); border-radius: 18px;
  box-shadow: 0 1px 0 rgba(255,255,255,0.14) inset, 0 18px 50px -12px rgba(2,22,51,0.55), 0 0 0 6px rgba(2,84,236,0.10);
  transition: transform 0.7s var(--spring), opacity 0.4s var(--out), background 0.4s, color 0.4s; }
.layer[data-state] .island { transform: translate(-50%, 0); opacity: 1; }
.island[data-nudge="on"] { animation: nudge 0.42s var(--out); }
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
.what { position: relative; height: 1.35em; overflow: hidden; font-size: 15px; font-weight: 700; letter-spacing: -0.01em; line-height: 1.35; }
.what span { position: absolute; left: 0; top: 0; max-width: 100%; white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  transition: transform 0.45s var(--out), opacity 0.35s, filter 0.35s; }
.what span[data-at="out"] { transform: translateY(-110%); opacity: 0; filter: blur(3px); }
.what span[data-at="in"] { transform: translateY(110%); opacity: 0; filter: blur(3px); }
button { font: inherit; font-size: 13.5px; font-weight: 700; line-height: 1; border-radius: 11px; border: 0; margin: 0; cursor: pointer; white-space: nowrap;
  padding: 9px 13px; display: inline-flex; align-items: center; gap: 7px; transition: transform 0.15s, background 0.2s; }
button:active { transform: scale(0.97); }
button svg { width: 16px; height: 16px; flex: none; }
button:focus-visible { outline: 2px solid #7fb4ff; outline-offset: 2px; }
.ghost { background: rgba(255,255,255,0.10); color: #fff; }
.ghost:hover { background: rgba(255,255,255,0.18); }
.primary { background: #0254ec; color: #fff; }
.primary:hover { background: #0246c6; }
.layer[data-state="finished"] .ghost { background: rgba(255,255,255,0.10); color: #fff; }
.layer[data-touch="on"] .main { display: none; }
.ask { display: grid; grid-template-rows: 0fr; transition: grid-template-rows 0.5s var(--out); }
.ask > div { overflow: hidden; }
.layer[data-touch="on"] .ask { grid-template-rows: 1fr; }
.ask-inner { padding: 2px 14px 14px 58px; display: grid; gap: 10px; }
.ask p { margin: 0; font-size: 13.5px; line-height: 1.45; color: rgba(255,255,255,0.78); }
.actions { display: flex; gap: 8px; flex-wrap: wrap; }
@keyframes spin { to { transform: rotate(360deg); } }
@keyframes bloom { 0% { opacity: 0; } 25% { opacity: 1; } 100% { opacity: 0; } }
@keyframes ripple { from { transform: scale(0.4); opacity: 1; } to { transform: scale(3.4); opacity: 0; } }
@keyframes breathe { 50% { box-shadow: 0 0 0 2px rgba(255,255,255,0.95), 0 0 0 14px rgba(2,84,236,0.10), 0 10px 30px -6px rgba(2,22,51,0.5); } }
@keyframes nudge { 0%, 100% { translate: 0 0; } 20% { translate: -7px 0; } 45% { translate: 6px 0; } 70% { translate: -3px 0; } }
@media (max-width: 560px) { .ask-inner { padding-left: 14px; } .main span { display: none; } }
@media (prefers-reduced-motion: reduce) {
  .edge i, .orbit i, .lens, .ripple, .island[data-nudge="on"], .bloom { animation: none !important; }
  .ring, .island, .edge { transition: opacity 0.2s !important; }
  .what span { transition: none !important; }
}
@media (prefers-reduced-transparency: reduce) {
  .island { background: #0c2742; -webkit-backdrop-filter: none; backdrop-filter: none; }
  .lens { background: #0254ec; -webkit-backdrop-filter: none; backdrop-filter: none; }
}`;
      const COPY = {
        working: 'BrowserOS neo is working on this page',
        finished: 'BrowserOS neo',
        done: 'Finished. The page is yours.',
        between: 'Working out the next step',
      };
      const HELD = new Set(['working', 'between']);
      const SWALLOW = ['click', 'dblclick', 'auxclick', 'contextmenu', 'mousedown', 'mouseup', 'pointerdown', 'pointerup',
        'pointercancel', 'pointermove', 'mousemove', 'touchstart', 'touchmove', 'touchend', 'dragstart', 'dragover', 'drop', 'wheel'];
      const KEYS = ['keydown', 'keypress', 'keyup', 'beforeinput'];
      const GUARD_WINDOW_MS = 1000;
      const GUARD_LIMIT = 5;
      const GUARD_COOLDOWN_MS = 1000;
      let host = null;
      let shadow = null;
      let layer = null;
      let el = {};
      let state = null;
      let mainHandler = null;
      let pressedButton = null;
      let pressedPointer = null;
      let rootObserver = null;
      let docObserver = null;
      let hostObserver = null;
      let observedRoot = null;
      let boundRoot = null;
      let restoreTimes = [];
      let guardPausedUntil = 0;
      let label = '';
      let activeSpan = null;
      let swapSeq = 0;
      let swapRaf1 = 0;
      let swapRaf2 = 0;
      const cancelSwapFrames = () => {
        if (typeof cancelAnimationFrame === 'function') {
          if (swapRaf1) cancelAnimationFrame(swapRaf1);
          if (swapRaf2) cancelAnimationFrame(swapRaf2);
        }
        swapRaf1 = 0;
        swapRaf2 = 0;
      };
      const reducedMotion = () =>
        typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
      let yielded = false;
      // The person took the page over: the overlay is gone and neo's input stays out until the
      // server has heard it and draws the overlay again with resume.
      let taken = false;
      // Catalog actions yield both devices. A Playwright key never lowers the pointer shield.
      const yields = new Map();
      let yieldSeq = 0;
      const syncYields = () => {
        yielded = Array.from(yields.values()).some(({ permit }) => !permit || permit.type === 'pointer');
        if (yielded) { pressedButton = null; pressedPointer = null; }
        sync();
      };
      const clearYields = () => {
        for (const { timer } of yields.values()) clearTimeout(timer);
        yields.clear();
        yielded = false;
      };
      let captureDepth = 0;
      let queue = [];
      let lastReachIn = 0;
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
      const findPointer = (root) => {
        for (let child = root && root.lastElementChild; child; child = child.previousElementSibling) {
          if (child.tagName && child.tagName.toLowerCase() === 'browseros-agent-pointer') return child;
        }
        return null;
      };
      const isMounted = () => {
        const root = document.documentElement;
        return !!host && !!layer && !!root && host.isConnected && host.parentNode === root && !host.inert && !host.hasAttribute('inert');
      };
      const isOrdered = (root) => {
        if (!host || !root || host.parentNode !== root) return false;
        const pointer = findPointer(root);
        const next = 'nextElementSibling' in host ? host.nextElementSibling : host.nextSibling;
        return pointer ? (pointer === root.lastElementChild && next === pointer) : next === null;
      };
      // Both sit at the maximum z-index, where tree order decides: neo's pointer stays on top.
      const placeHost = (root) => {
        if (!host || !root || isOrdered(root)) return;
        const pointer = findPointer(root);
        if (pointer) {
          if (pointer !== root.lastElementChild) root.appendChild(pointer);
          const next = 'nextElementSibling' in host ? host.nextElementSibling : host.nextSibling;
          if (host.parentNode !== root || next !== pointer) root.insertBefore(host, pointer);
        } else {
          root.appendChild(host);
        }
      };
      const flushGuard = () => {
        if (rootObserver) rootObserver.takeRecords();
        if (docObserver) docObserver.takeRecords();
        if (hostObserver) hostObserver.takeRecords();
      };
      const bindRootObserver = (root) => {
        if (!rootObserver) return;
        rootObserver.disconnect();
        observedRoot = root || null;
        if (observedRoot) rootObserver.observe(observedRoot, { childList: true });
      };
      const bindWindow = () => {
        for (const type of KEYS) window.addEventListener(type, onKey, true);
        window.addEventListener('wheel', onWheel, { capture: true, passive: false });
        for (const type of SWALLOW) window.addEventListener(type, onWindowPointer, { capture: true, passive: false });
      };
      const unbindWindow = () => {
        for (const type of KEYS) window.removeEventListener(type, onKey, true);
        window.removeEventListener('wheel', onWheel, true);
        for (const type of SWALLOW) window.removeEventListener(type, onWindowPointer, true);
      };
      const bindShadow = () => {
        if (!layer) return;
        for (const type of SWALLOW) el.shield.addEventListener(type, onShield, { passive: false });
        for (const type of SWALLOW) el.island.addEventListener(type, keep);
        el.shield.addEventListener('pointerleave', onShieldLeave);
        el.take.addEventListener('click', onTakeClick);
        el.let.addEventListener('click', onLetClick);
        el.main.onclick = onMainClick;
      };
      const repair = (force = false) => {
        if (!host || !layer || taken) return false;
        if (!force && !HELD.has(state)) return false;
        const root = document.documentElement;
        if (!root) return false;
        if (rootObserver && root !== observedRoot) bindRootObserver(root);
        const inert = !!(host.inert || host.hasAttribute('inert'));
        const misplaced = !host.isConnected || host.parentNode !== root || (!captureDepth && !isOrdered(root));
        const rootChanged = root !== boundRoot;
        if (!inert && !misplaced && !rootChanged) return true;
        const now = Date.now();
        if (!force) {
          if (now < guardPausedUntil) { flushGuard(); return false; }
          restoreTimes = restoreTimes.filter((at) => now - at < GUARD_WINDOW_MS);
          if (restoreTimes.length >= GUARD_LIMIT) {
            guardPausedUntil = now + GUARD_COOLDOWN_MS;
            flushGuard();
            return false;
          }
          restoreTimes.push(now);
        }
        try {
          if (inert) {
            host.inert = false;
            host.removeAttribute('inert');
          }
          if (misplaced) placeHost(root);
          if (rootChanged) {
            // document.open() clears window and descendant listeners while keeping the isolated world.
            bindWindow();
            bindShadow();
            boundRoot = root;
          }
        } catch (_) {}
        flushGuard();
        return isMounted();
      };
      const startGuard = () => {
        if (typeof MutationObserver !== 'function' || !host) return;
        const root = document.documentElement;
        if (!rootObserver) {
          rootObserver = new MutationObserver(() => { repair(false); });
          docObserver = new MutationObserver(() => { repair(false); });
          hostObserver = new MutationObserver(() => { repair(false); });
          docObserver.observe(document, { childList: true });
          hostObserver.observe(host, { attributes: true, attributeFilter: ['inert'] });
          bindRootObserver(root);
        } else if (root !== observedRoot) {
          bindRootObserver(root);
        }
      };
      const stopGuard = () => {
        if (rootObserver) rootObserver.disconnect();
        if (docObserver) docObserver.disconnect();
        if (hostObserver) hostObserver.disconnect();
        rootObserver = docObserver = hostObserver = observedRoot = null;
      };
      const held = () => isMounted() && HELD.has(state) && !yielded;
      const sync = () => {
        if (!layer) return;
        const active = HELD.has(state) && !yielded;
        layer.dataset.state = state;
        layer.dataset.held = active ? 'on' : 'off';
        layer.dataset.yield = yielded ? 'on' : 'off';
        if (!active) layer.dataset.touch = 'off';
      };
      const swapText = (text) => {
        if (!el.what) return;
        const value = typeof text === 'string' ? text : '';
        if (activeSpan && activeSpan.parentNode === el.what && activeSpan.textContent === value) return;
        cancelSwapFrames();
        clear('swap');
        const seq = ++swapSeq;
        let prev = null;
        for (const child of Array.from(el.what.children)) {
          if (!prev && !child.dataset.at) {
            prev = child;
          } else {
            child.remove();
          }
        }
        if (prev && prev.textContent === value) {
          activeSpan = prev;
          return;
        }
        const next = document.createElement('span');
        next.textContent = value;
        activeSpan = next;
        if (!prev || reducedMotion() || typeof requestAnimationFrame !== 'function') {
          if (prev) prev.remove();
          el.what.append(next);
          return;
        }
        next.dataset.at = 'in';
        el.what.append(next);
        const finalize = () => {
          if (seq !== swapSeq || !el.what) return;
          swapSeq += 1;
          delete next.dataset.at;
          for (const child of Array.from(el.what.children)) {
            if (child !== next) child.remove();
          }
        };
        // Browsers throttle or pause requestAnimationFrame on occluded tabs; settle by timer if frames stall.
        later('swap', 500, () => {
          cancelSwapFrames();
          finalize();
        });
        swapRaf1 = requestAnimationFrame(() => {
          swapRaf1 = 0;
          if (seq !== swapSeq || !el.what) return;
          swapRaf2 = requestAnimationFrame(() => {
            swapRaf2 = 0;
            if (seq !== swapSeq || !el.what) return;
            delete next.dataset.at;
            prev.dataset.at = 'out';
            later('swap', 500, finalize);
          });
        });
      };
      const onMainClick = (event) => { if (event.isTrusted && mainHandler) mainHandler(); };
      const onShieldLeave = (event) => { if (event.isTrusted) later('touch', 900, releaseTouch); };
      const onTakeClick = (event) => { if (event.isTrusted) takeOver('button'); };
      const onLetClick = (event) => { if (event.isTrusted) letFinish(); };
      const setMain = (text, iconName, handler) => {
        mainHandler = handler;
        el.main.innerHTML = `${icon(iconName)}<span></span>`;
        el.main.querySelector('span').textContent = text;
        el.main.onclick = onMainClick;
      };
      const letFinish = () => {
        releaseTouch();
        emit({ type: 'let-finish' });
      };
      const activateButton = (button) => {
        if (button === el.main && mainHandler) mainHandler();
        else if (button === el.take) takeOver('button');
        else if (button === el.let) letFinish();
      };
      const setRing = (rect) => {
        if (!rect || !(rect.width > 0) || !(rect.height > 0)) { el.ring.dataset.show = 'off'; return; }
        const pad = 6;
        el.ring.style.width = `${rect.width + pad * 2}px`;
        el.ring.style.height = `${rect.height + pad * 2}px`;
        el.ring.style.transform = `translate(${rect.x - pad}px, ${rect.y - pad}px)`;
        el.ring.dataset.show = 'on';
      };
      const releaseTouch = () => { if (layer) layer.dataset.touch = 'off'; };
      const takeOver = (via) => {
        if (!isMounted() || !HELD.has(state)) return;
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
          startGuard();
          el.who.textContent = COPY.working;
          swapText(next === 'between' ? (command.label || COPY.between) : label);
          if (next === 'working') setRing(command.rect); else setRing(null);
          if (previous !== 'working' && previous !== 'between') setMain('Take over', 'grab', () => takeOver('button'));
        } else if (next === 'finished') {
          stopGuard();
          setRing(null);
          el.who.textContent = COPY.finished;
          swapText(COPY.done);
          setMain('Close', 'close', dispose);
          later('finish', command.finishMs || 3000, () => {
            if (layer) layer.dataset.fade = 'on';
            later('finish', 1400, dispose);
          });
        }
        sync();
      };
      const spawnRipple = (x, y) => {
        const ripple = document.createElement('span');
        ripple.className = 'ripple';
        ripple.style.left = `${x}px`;
        ripple.style.top = `${y}px`;
        layer.append(ripple);
        setTimeout(() => ripple.remove(), 750);
      };
      const onShield = (event) => {
        if (!event.isTrusted || !layer) return;
        event.stopImmediatePropagation();
        if (!held()) return;
        if (event.cancelable) event.preventDefault();
        const point = (event.touches && event.touches[0]) || (event.changedTouches && event.changedTouches[0]) || event;
        if (event.type === 'pointermove' || event.type === 'pointerdown' || event.type === 'touchstart') {
          el.lens.style.transform = `translate(${point.clientX}px, ${point.clientY}px)`;
          if (layer.dataset.touch !== 'on') {
            layer.dataset.touch = 'on';
            if (Date.now() - lastReachIn > 10000) { lastReachIn = Date.now(); emit({ type: 'reach-in', phase: state }); }
          }
          later('touch', 2200, releaseTouch);
        }
        if (event.type === 'pointerdown' || event.type === 'touchstart') {
          spawnRipple(point.clientX, point.clientY);
          delete el.island.dataset.nudge;
          void el.island.offsetWidth;
          el.island.dataset.nudge = 'on';
        }
      };
      // Detaching host in an earlier window capture listener during pointerdown cancels Blink's
      // click, so island buttons activate on pointerup with preventDefault suppressing ghost clicks.
      const onWindowPointer = (event) => {
        if (!event.isTrusted || !host || !layer || !HELD.has(state) || yielded) return;
        if (event.target !== host) {
          if (event.type === 'pointerup' || event.type === 'pointercancel') { pressedButton = null; pressedPointer = null; }
          return;
        }
        if (!isMounted() && !repair(false)) { pressedButton = null; pressedPointer = null; return; }
        if (!held() || !shadow || typeof shadow.elementFromPoint !== 'function') return;
        const point = (event.touches && event.touches[0]) || (event.changedTouches && event.changedTouches[0]) || event;
        if (typeof point.clientX !== 'number' || typeof point.clientY !== 'number') return;
        const hit = shadow.elementFromPoint(point.clientX, point.clientY);
        if (hit === el.shield) {
          if (event.type === 'pointerdown' || event.type === 'pointerup' || event.type === 'pointercancel') {
            pressedButton = null;
            pressedPointer = null;
          }
          onShield(event);
          return;
        }
        event.stopImmediatePropagation();
        if (event.cancelable) event.preventDefault();
        if (!hit || !el.island.contains(hit)) {
          if (event.type === 'pointerdown' || event.type === 'pointerup' || event.type === 'pointercancel') {
            pressedButton = null;
            pressedPointer = null;
          }
          return;
        }
        const button = typeof hit.closest === 'function' ? hit.closest('button') : null;
        if (event.type === 'pointerdown') {
          if (event.button === 0 && event.isPrimary !== false) {
            pressedButton = button;
            pressedPointer = event.pointerId;
          } else {
            pressedButton = null;
            pressedPointer = null;
          }
        } else if (event.type === 'pointercancel') {
          pressedButton = null;
          pressedPointer = null;
        } else if (event.type === 'pointerup') {
          const target = pressedButton;
          const pointerId = pressedPointer;
          pressedButton = null;
          pressedPointer = null;
          if (event.button === 0 && event.isPrimary !== false && event.pointerId === pointerId && target && target === button) {
            activateButton(target);
          }
        }
      };
      const permitsKey = (event) => {
        for (const { permit } of yields.values()) {
          if (!permit) return true;
          // One dispatchKeyEvent can also produce keypress and beforeinput.
          if (permit.used && permit.type === 'keydown' &&
              (event.type === 'keypress' || event.type === 'beforeinput')) return true;
          if (!permit.used && permit.type === event.type && permit.code === event.code) {
            permit.used = true;
            return true;
          }
        }
        return false;
      };
      const onKey = (event) => {
        if (!event.isTrusted || !host || !layer || !HELD.has(state) || permitsKey(event)) return;
        if (!isMounted() && !repair(false)) return;
        if (event.type === 'keydown' && event.key === 'Escape') {
          event.preventDefault();
          event.stopImmediatePropagation();
          takeOver('esc');
          return;
        }
        event.preventDefault();
        event.stopImmediatePropagation();
      };
      const keep = (event) => { event.stopPropagation(); };
      // The shield's wheel region reaches the compositor only on the commit after its pointer-events
      // flip back on, so a wheel right after neo's yield could scroll on the compositor thread. A
      // blocking window listener stays registered for the overlay's life and sends every wheel here.
      const onWheel = (event) => { if (event.isTrusted && held() && event.cancelable) event.preventDefault(); };
      const mount = () => {
        host = document.createElement('browseros-agent-overlay');
        host.setAttribute('data-browseros-agent-overlay', '');
        host.setAttribute('aria-hidden', 'true');
        for (const [name, value] of Object.entries({ all: 'initial', position: 'fixed', inset: '0', 'pointer-events': 'none',
          'z-index': '2147483647', display: 'block', contain: 'strict', direction: 'ltr', 'unicode-bidi': 'isolate' })) {
          host.style.setProperty(name, value, 'important');
        }
        if (typeof host.attachShadow !== 'function') { host = null; return false; }
        for (const stale of document.querySelectorAll('browseros-agent-overlay[data-browseros-agent-overlay]')) {
          stale.remove();
        }
        shadow = host.attachShadow({ mode: 'closed' });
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
        layer.innerHTML = `<div class="tint"></div><div class="shield"></div><div class="edge"><i></i></div><div class="edge-base"></div>
<div class="bloom"></div><div class="ring"></div><div class="lens">${icon('palm')}</div>
<div class="island"><div class="row"><div class="mark"><span class="orbit"><i></i></span>__BROWSEROS_OVERLAY_MARK__<span class="ok">${icon('check')}</span></div>
<div class="copy"><div class="who"></div><div class="what"></div></div><button class="ghost main" type="button"></button></div>
<div class="ask"><div><div class="ask-inner"><p>Clicks and typing here are held while neo works, so you don't bump into each other. Take over to use the page yourself.</p>
<div class="actions"><button class="primary take" type="button">${icon('grab')}Take over</button><button class="ghost let" type="button">Let neo finish</button></div></div></div></div></div>`;
        shadow.appendChild(layer);
        el = {
          shield: layer.querySelector('.shield'), ring: layer.querySelector('.ring'), lens: layer.querySelector('.lens'),
          island: layer.querySelector('.island'), who: layer.querySelector('.who'), what: layer.querySelector('.what'),
          main: layer.querySelector('.main'), take: layer.querySelector('.take'), let: layer.querySelector('.let'),
        };
        bindShadow();
        bindWindow();
        boundRoot = document.documentElement;
        placeHost(boundRoot);
        return true;
      };
      const dispose = () => {
        stopGuard();
        cancelSwapFrames();
        swapSeq += 1;
        activeSpan = null;
        for (const name of Object.keys(timers)) clear(name);
        unbindWindow();
        try { if (host) host.remove(); } catch (_) {}
        host = shadow = layer = boundRoot = null;
        el = {};
        state = null;
        mainHandler = null;
        pressedButton = null;
        pressedPointer = null;
        guardPausedUntil = 0;
        restoreTimes = [];
        clearYields();
        captureDepth = 0;
      };
      const arm = (expiryMs) => later('expiry', expiryMs || 35000, dispose);
      const drain = () => { const events = queue; queue = []; return events; };
      api = {
        show(command) {
          if (command.phase === 'quiet') { dispose(); return { status: 'disposed', events: drain() }; }
          // A local take over wins until the server has heard it and answers with resume.
          if (taken && !command.resume) return { status: 'person', events: drain() };
          if (command.resume) {
            // The server has the take over already; a copy still queued must not end this hold.
            taken = false;
            queue = queue.filter((event) => event.type !== 'take-over');
          }
          guardPausedUntil = 0;
          restoreTimes = [];
          if (host && !repair(true)) { dispose(); }
          if (!host && !mount()) return { status: 'skipped', reason: 'unsupported', events: drain() };
          enter(command.phase, command);
          arm(command.expiryMs);
          return { status: 'shown', state, events: drain() };
        },
        beat(expiryMs) {
          const root = document.documentElement;
          if (!isMounted() || root !== boundRoot || (!captureDepth && HELD.has(state) && !isOrdered(root))) {
            return { status: taken ? 'person' : 'absent', events: drain() };
          }
          arm(expiryMs);
          return { status: state, events: drain() };
        },
        yieldInput(expiryMs, permit) {
          if (taken) return 'person';
          if (!layer) return 'absent';
          const id = ++yieldSeq;
          // A yield that is never resumed (its action was cancelled) must not leave the page
          // unheld: it lapses on its own, long enough for neo to type into a slow page.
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
          // True once the shield is back up; false while another action still holds it down.
          return !yielded;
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
          if (!captureDepth) {
            delete layer.dataset.capture;
            repair(false);
          }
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
