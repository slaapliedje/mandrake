export const PAN_KEYS = {
  forward: { code: 'KeyW', key: 'w', location: 0 },
  backward: { code: 'KeyS', key: 's', location: 0 },
  left: { code: 'KeyZ', key: 'z', location: 0 },
  right: { code: 'KeyX', key: 'x', location: 0 },
};

export const ACTION_KEYS = {
  orbitLeft: { code: 'KeyQ', key: 'q', location: 0 },
  orbitRight: { code: 'KeyE', key: 'e', location: 0 },
  special: { code: 'KeyT', key: 't', location: 0 },
  attackGround: { code: 'ControlLeft', key: 'Control', location: 1 },
  stop: { code: 'Space', key: ' ', location: 0 },
  guard: { code: 'KeyG', key: 'g', location: 0 },
  shift: { code: 'ShiftLeft', key: 'Shift', location: 1 },
};

const PAN_DEADZONE_PX = 8;
const PAN_IDLE_MS = 120;
const PINCH_DEADZONE_PX = 18;
const PINCH_STEP_PX = 24;

export function parseTouchEnabled(search, isCoarse) {
  const params = new URLSearchParams(search ?? '');
  if (params.has('touch')) {
    const v = params.get('touch');
    if (v === '1' || v === 'true') return true;
    if (v === '0' || v === 'false') return false;
  }
  return Boolean(isCoarse);
}

export function createGestureController(options = {}) {
  const panDeadzone = options.panDeadzone ?? PAN_DEADZONE_PX;
  const pinchDeadzone = options.pinchDeadzone ?? PINCH_DEADZONE_PX;
  const pinchStep = options.pinchStep ?? PINCH_STEP_PX;

  let mode = options.mode === 'ord' ? 'ord' : 'sel';
  let state = 'idle';
  const pointers = new Map();

  let singleId = null;
  let singleButton = 0;
  let singleButtons = 0;
  let lastSingle = null;

  let multiIds = null;
  let panOrigin = null;
  let pinchAnchorDist = 0;
  let pinchActive = false;
  let pinchAccum = 0;
  const heldPan = new Map();

  const buttonForMode = (m) => (m === 'ord' ? { button: 2, buttons: 2 } : { button: 0, buttons: 1 });

  const pairMetrics = () => {
    if (!multiIds || multiIds.length < 2) return null;
    const a = pointers.get(multiIds[0]);
    const b = pointers.get(multiIds[1]);
    if (!a || !b) return null;
    const cx = (a.x + b.x) * 0.5;
    const cy = (a.y + b.y) * 0.5;
    const dist = Math.hypot(b.x - a.x, b.y - a.y);
    return { cx, cy, dist };
  };

  const emitReleasePan = (out) => {
    for (const [code, spec] of heldPan.entries()) {
      out.push({ type: 'key', event: 'keyup', code, key: spec.key, location: spec.location });
    }
    heldPan.clear();
  };

  const syncPanSet = (desired, out) => {
    for (const [code, spec] of heldPan.entries()) {
      if (!desired.has(code)) {
        out.push({ type: 'key', event: 'keyup', code, key: spec.key, location: spec.location });
        heldPan.delete(code);
      }
    }
    for (const [code, spec] of desired.entries()) {
      if (!heldPan.has(code)) {
        out.push({ type: 'key', event: 'keydown', code, key: spec.key, location: spec.location });
        heldPan.set(code, spec);
      }
    }
  };

  const enterMulti = () => {
    const ids = [...pointers.keys()].slice(0, 2);
    multiIds = ids;
    const m = pairMetrics();
    panOrigin = m ? { x: m.cx, y: m.cy } : null;
    pinchAnchorDist = m ? m.dist : 0;
    pinchActive = false;
    pinchAccum = 0;
    state = 'multi';
  };

  const releaseSingle = (out) => {
    if (singleId === null) return;
    if (lastSingle) {
      out.push({
        type: 'pointer',
        event: 'pointerup',
        x: lastSingle.x,
        y: lastSingle.y,
        button: singleButton,
        buttons: 0,
      });
    }
    singleId = null;
    singleButton = 0;
    singleButtons = 0;
    lastSingle = null;
  };

  return {
    getMode: () => mode,
    getState: () => state,
    hasActivePointers: () => pointers.size > 0,
    getHeldPanCodes: () => [...heldPan.keys()],

    setMode(next) {
      mode = next === 'ord' ? 'ord' : 'sel';
      return mode;
    },

    down(id, x, y) {
      const out = [];
      pointers.set(id, { x, y });

      if (state === 'idle') {
        const { button, buttons } = buttonForMode(mode);
        state = 'single';
        singleId = id;
        singleButton = button;
        singleButtons = buttons;
        lastSingle = { x, y };
        // Update winit's cached cursor position before pointerdown reads it.
        out.push({ type: 'pointer', event: 'pointermove', x, y, button: -1, buttons: 0 });
        out.push({ type: 'pointer', event: 'pointerdown', x, y, button, buttons });
        return out;
      }

      if (state === 'single') {
        releaseSingle(out);
        enterMulti();
        return out;
      }

      if (state === 'cooldown' && pointers.size >= 2) {
        enterMulti();
      }
      return out;
    },

    move(id, x, y) {
      const out = [];
      if (!pointers.has(id)) return out;
      pointers.set(id, { x, y });

      if (state === 'single' && id === singleId) {
        lastSingle = { x, y };
        out.push({
          type: 'pointer',
          event: 'pointermove',
          x,
          y,
          button: -1,
          buttons: singleButtons,
        });
        return out;
      }

      if (state === 'multi') {
        const m = pairMetrics();
        if (!m || !panOrigin) return out;

        const dx = m.cx - panOrigin.x;
        const dy = m.cy - panOrigin.y;
        if (Math.abs(dx) >= panDeadzone || Math.abs(dy) >= panDeadzone) {
          const desired = new Map();
          // Dragging fingers right moves the camera left (Z/X strafe, W/S forward/back).
          if (dx >= panDeadzone) desired.set(PAN_KEYS.left.code, PAN_KEYS.left);
          else if (dx <= -panDeadzone) desired.set(PAN_KEYS.right.code, PAN_KEYS.right);
          if (dy >= panDeadzone) desired.set(PAN_KEYS.forward.code, PAN_KEYS.forward);
          else if (dy <= -panDeadzone) desired.set(PAN_KEYS.backward.code, PAN_KEYS.backward);

          syncPanSet(desired, out);
          if (Math.abs(dx) >= panDeadzone) panOrigin.x = m.cx;
          if (Math.abs(dy) >= panDeadzone) panOrigin.y = m.cy;
        }

        const rawDd = m.dist - pinchAnchorDist;
        if (!pinchActive) {
          if (Math.abs(rawDd) >= pinchDeadzone) {
            pinchActive = true;
            pinchAccum = rawDd > 0 ? rawDd - pinchDeadzone : rawDd + pinchDeadzone;
            pinchAnchorDist = m.dist;
          }
        } else {
          pinchAccum += rawDd;
          pinchAnchorDist = m.dist;
        }

        while (pinchActive && Math.abs(pinchAccum) >= pinchStep) {
          const zoomIn = pinchAccum > 0;
          out.push({ type: 'wheel', deltaY: zoomIn ? -1 : 1 });
          pinchAccum += zoomIn ? -pinchStep : pinchStep;
        }
      }
      return out;
    },

    up(id, x, y) {
      const out = [];
      if (!pointers.has(id)) return out;
      if (Number.isFinite(x) && Number.isFinite(y)) {
        pointers.set(id, { x, y });
      }
      const pt = pointers.get(id);

      if (state === 'single' && id === singleId) {
        if (lastSingle && (pt.x !== lastSingle.x || pt.y !== lastSingle.y)) {
          out.push({
            type: 'pointer',
            event: 'pointermove',
            x: pt.x,
            y: pt.y,
            button: -1,
            buttons: singleButtons,
          });
        }
        lastSingle = { x: pt.x, y: pt.y };
        releaseSingle(out);
        pointers.delete(id);
        state = 'idle';
        return out;
      }

      pointers.delete(id);
      if (state === 'multi') {
        emitReleasePan(out);
        multiIds = null;
        panOrigin = null;
        pinchActive = false;
        pinchAccum = 0;
        // Wait until every finger lifts before allowing a new single-finger click.
        state = pointers.size === 0 ? 'idle' : 'cooldown';
        return out;
      }

      if (state === 'cooldown' && pointers.size === 0) {
        state = 'idle';
      }
      return out;
    },

    cancel(id) {
      const out = [];
      if (!pointers.has(id)) return out;

      if (state === 'single' && id === singleId) {
        releaseSingle(out);
        pointers.delete(id);
        state = 'idle';
        return out;
      }

      pointers.delete(id);
      if (state === 'multi') {
        emitReleasePan(out);
        multiIds = null;
        panOrigin = null;
        pinchActive = false;
        pinchAccum = 0;
        state = pointers.size === 0 ? 'idle' : 'cooldown';
        return out;
      }

      if (state === 'cooldown' && pointers.size === 0) {
        state = 'idle';
      }
      return out;
    },

    pausePan() {
      const out = [];
      emitReleasePan(out);
      return out;
    },

    reset() {
      const out = [];
      releaseSingle(out);
      emitReleasePan(out);
      pointers.clear();
      multiIds = null;
      panOrigin = null;
      pinchAnchorDist = 0;
      pinchActive = false;
      pinchAccum = 0;
      state = 'idle';
      return out;
    },
  };
}

export function installTouchControls({
  canvas,
  enabled,
  isGameActive = () => true,
  isModalOpen = () => false,
  doc = globalThis.document,
  win = globalThis.window,
}) {
  if (!enabled || !canvas || !doc || !win) {
    return { enabled: false, syncUi() {}, destroy() {} };
  }

  const gestures = createGestureController({ mode: 'sel' });
  const heldKeys = new Map();
  let shiftLatched = false;
  let atkLatched = false;
  let controlsExpanded = true;
  let panIdleTimer = null;

  const mods = () => ({
    shiftKey: shiftLatched || heldKeys.has(ACTION_KEYS.shift.code),
    ctrlKey: atkLatched || heldKeys.has(ACTION_KEYS.attackGround.code),
  });

  const dispatchKey = (eventType, spec) => {
    const m = mods();
    const ev = new KeyboardEvent(eventType, {
      bubbles: true,
      cancelable: true,
      code: spec.code,
      key: spec.key,
      location: spec.location ?? 0,
      repeat: false,
      shiftKey: spec.code === ACTION_KEYS.shift.code ? eventType === 'keydown' : m.shiftKey,
      ctrlKey: spec.code === ACTION_KEYS.attackGround.code ? eventType === 'keydown' : m.ctrlKey,
    });
    canvas.dispatchEvent(ev);
  };

  const dispatchPointer = (action) => {
    const m = mods();
    const ev = new PointerEvent(action.event, {
      bubbles: true,
      cancelable: true,
      pointerId: 1,
      pointerType: 'mouse',
      isPrimary: true,
      clientX: action.x,
      clientY: action.y,
      button: action.button,
      buttons: action.buttons,
      shiftKey: m.shiftKey,
      ctrlKey: m.ctrlKey,
    });
    canvas.dispatchEvent(ev);
  };

  const dispatchWheel = (deltaY) => {
    const m = mods();
    const ev = new WheelEvent('wheel', {
      bubbles: true,
      cancelable: true,
      deltaX: 0,
      deltaY,
      deltaMode: 1,
      shiftKey: m.shiftKey,
      ctrlKey: m.ctrlKey,
    });
    canvas.dispatchEvent(ev);
  };

  const runActions = (actions) => {
    for (const a of actions) {
      if (a.type === 'pointer') {
        dispatchPointer(a);
      } else if (a.type === 'key') {
        if (a.event === 'keydown') {
          if (!heldKeys.has(a.code)) {
            heldKeys.set(a.code, a);
            dispatchKey('keydown', a);
          }
        } else if (heldKeys.has(a.code)) {
          heldKeys.delete(a.code);
          dispatchKey('keyup', a);
        }
      } else if (a.type === 'wheel') {
        dispatchWheel(a.deltaY);
      }
    }
  };

  const clearPanIdleTimer = () => {
    if (panIdleTimer !== null) {
      win.clearTimeout(panIdleTimer);
      panIdleTimer = null;
    }
  };

  const schedulePanIdle = () => {
    clearPanIdleTimer();
    if (gestures.getHeldPanCodes().length === 0) return;
    panIdleTimer = win.setTimeout(() => {
      panIdleTimer = null;
      runActions(gestures.pausePan());
    }, PAN_IDLE_MS);
  };

  const isActive = () => Boolean(isGameActive() && !isModalOpen());

  const pressKeySpec = (spec) => {
    if (!heldKeys.has(spec.code)) {
      heldKeys.set(spec.code, spec);
      dispatchKey('keydown', spec);
    }
  };

  const releaseKeySpec = (spec) => {
    if (heldKeys.has(spec.code)) {
      heldKeys.delete(spec.code);
      dispatchKey('keyup', spec);
    }
  };

  const releaseAllOverlayKeys = () => {
    clearPanIdleTimer();
    runActions(gestures.reset());
    for (const [, spec] of heldKeys.entries()) {
      dispatchKey('keyup', spec);
    }
    heldKeys.clear();
    shiftLatched = false;
    atkLatched = false;
    syncButtonStates();
  };

  const root = doc.createElement('div');
  root.id = 'touch-overlay';
  root.className = 'touch-overlay';
  root.hidden = true;

  const makeBtn = (label, ariaLabel, extraClass = '') => {
    const b = doc.createElement('button');
    b.type = 'button';
    b.className = extraClass ? `touch-btn ${extraClass}` : 'touch-btn';
    b.textContent = label;
    b.setAttribute('aria-label', ariaLabel);
    b.tabIndex = -1;
    b.addEventListener('touchstart', (e) => {
      e.preventDefault();
    }, { passive: false });
    b.addEventListener('contextmenu', (e) => e.preventDefault());
    return b;
  };

  const topCluster = doc.createElement('div');
  topCluster.className = 'touch-cluster touch-top-left';

  const toggleBtn = makeBtn('Hide', 'Hide touch controls', 'touch-toggle');
  const orbitLeftBtn = makeBtn('↶ Q', 'Orbit camera left', 'touch-orbit');
  const orbitRightBtn = makeBtn('E ↷', 'Orbit camera right', 'touch-orbit');
  topCluster.append(toggleBtn, orbitLeftBtn, orbitRightBtn);

  const bottomLeft = doc.createElement('div');
  bottomLeft.className = 'touch-cluster touch-bottom-left';

  const modeGroup = doc.createElement('div');
  modeGroup.className = 'touch-seg';
  const selBtn = makeBtn('Sel', 'Select mode (left click)', 'touch-seg-btn');
  const ordBtn = makeBtn('Ord', 'Order mode (right click)', 'touch-seg-btn');
  modeGroup.append(selBtn, ordBtn);

  const shiftBtn = makeBtn('Shift', 'Toggle Shift modifier', 'touch-mod');
  bottomLeft.append(modeGroup, shiftBtn);

  const bottomRight = doc.createElement('div');
  bottomRight.className = 'touch-cluster touch-bottom-right';

  const specBtn = makeBtn('Spec', 'Special ability (T)', 'touch-action');
  const atkBtn = makeBtn('Atk', 'Toggle Attack Ground (Ctrl)', 'touch-action');
  const stopBtn = makeBtn('Stop', 'Stop units (Space)', 'touch-action');
  const guardBtn = makeBtn('Guard', 'Guard units (G)', 'touch-action');
  bottomRight.append(specBtn, atkBtn, stopBtn, guardBtn);

  root.append(topCluster, bottomLeft, bottomRight);
  doc.body.append(root);

  const bindHoldButton = (btn, spec) => {
    let activePointerId = null;
    const release = () => {
      if (activePointerId === null) return;
      activePointerId = null;
      btn.classList.remove('is-active');
      releaseKeySpec(spec);
    };
    btn.addEventListener('pointerdown', (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (!isActive()) return;
      activePointerId = e.pointerId;
      btn.classList.add('is-active');
      try { btn.setPointerCapture(e.pointerId); } catch {}
      pressKeySpec(spec);
    });
    btn.addEventListener('pointerup', (e) => {
      e.preventDefault();
      e.stopPropagation();
      release();
    });
    btn.addEventListener('pointercancel', release);
    btn.addEventListener('lostpointercapture', release);
    btn.addEventListener('pointerleave', release);
  };

  bindHoldButton(orbitLeftBtn, ACTION_KEYS.orbitLeft);
  bindHoldButton(orbitRightBtn, ACTION_KEYS.orbitRight);
  bindHoldButton(specBtn, ACTION_KEYS.special);
  bindHoldButton(stopBtn, ACTION_KEYS.stop);
  bindHoldButton(guardBtn, ACTION_KEYS.guard);

  const syncButtonStates = () => {
    const mode = gestures.getMode();
    selBtn.classList.toggle('is-active', mode === 'sel');
    selBtn.setAttribute('aria-pressed', String(mode === 'sel'));
    ordBtn.classList.toggle('is-active', mode === 'ord');
    ordBtn.setAttribute('aria-pressed', String(mode === 'ord'));

    shiftBtn.classList.toggle('is-active', shiftLatched);
    shiftBtn.setAttribute('aria-pressed', String(shiftLatched));
    atkBtn.classList.toggle('is-active', atkLatched);
    atkBtn.setAttribute('aria-pressed', String(atkLatched));

    toggleBtn.textContent = controlsExpanded ? 'Hide' : 'Touch';
    toggleBtn.setAttribute('aria-expanded', String(controlsExpanded));
    toggleBtn.setAttribute('aria-label', controlsExpanded ? 'Hide touch controls' : 'Show touch controls');
    orbitLeftBtn.hidden = !controlsExpanded;
    orbitRightBtn.hidden = !controlsExpanded;
    bottomLeft.hidden = !controlsExpanded;
    bottomRight.hidden = !controlsExpanded;
  };

  const bindTap = (btn, fn) => {
    btn.addEventListener('pointerdown', (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (!isActive()) return;
      fn();
      syncButtonStates();
    });
    btn.addEventListener('pointerup', (e) => {
      e.preventDefault();
      e.stopPropagation();
    });
  };

  bindTap(toggleBtn, () => {
    if (controlsExpanded) {
      clearPanIdleTimer();
      runActions(gestures.reset());
      for (const [, spec] of heldKeys.entries()) {
        dispatchKey('keyup', spec);
      }
      heldKeys.clear();
      shiftLatched = false;
      atkLatched = false;
    }
    controlsExpanded = !controlsExpanded;
  });

  bindTap(selBtn, () => gestures.setMode('sel'));
  bindTap(ordBtn, () => gestures.setMode('ord'));

  bindTap(shiftBtn, () => {
    shiftLatched = !shiftLatched;
    if (shiftLatched) pressKeySpec(ACTION_KEYS.shift);
    else releaseKeySpec(ACTION_KEYS.shift);
  });

  bindTap(atkBtn, () => {
    atkLatched = !atkLatched;
    if (atkLatched) pressKeySpec(ACTION_KEYS.attackGround);
    else releaseKeySpec(ACTION_KEYS.attackGround);
  });

  const onCanvasPointerDown = (e) => {
    if (e.pointerType !== 'touch' || !isActive()) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    runActions(gestures.down(e.pointerId, e.clientX, e.clientY));
    schedulePanIdle();
  };

  const onCanvasPointerMove = (e) => {
    if (e.pointerType !== 'touch' || !isActive()) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    runActions(gestures.move(e.pointerId, e.clientX, e.clientY));
    schedulePanIdle();
  };

  const onCanvasPointerUp = (e) => {
    if (e.pointerType !== 'touch' || !isActive()) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    runActions(gestures.up(e.pointerId, e.clientX, e.clientY));
    clearPanIdleTimer();
  };

  const onCanvasPointerCancel = (e) => {
    if (e.pointerType !== 'touch' || !isActive()) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    runActions(gestures.cancel(e.pointerId));
    clearPanIdleTimer();
  };

  // Block Safari/mobile scroll, zoom, and compatibility mouse events on the canvas.
  const onCanvasTouchBlock = (e) => {
    if (!isActive()) return;
    e.preventDefault();
    e.stopImmediatePropagation();
  };

  const syncUi = () => {
    const active = isActive();
    root.hidden = !active;
    if (!active) {
      releaseAllOverlayKeys();
    } else {
      syncButtonStates();
    }
  };

  const onVisibilityChange = () => {
    if (doc.visibilityState !== 'visible') releaseAllOverlayKeys();
  };

  const onBlur = () => {
    releaseAllOverlayKeys();
  };

  const pointerOpts = { capture: true, passive: false };
  canvas.addEventListener('pointerdown', onCanvasPointerDown, pointerOpts);
  canvas.addEventListener('pointermove', onCanvasPointerMove, pointerOpts);
  canvas.addEventListener('pointerup', onCanvasPointerUp, pointerOpts);
  canvas.addEventListener('pointercancel', onCanvasPointerCancel, pointerOpts);
  canvas.addEventListener('touchstart', onCanvasTouchBlock, pointerOpts);
  canvas.addEventListener('touchmove', onCanvasTouchBlock, pointerOpts);
  canvas.addEventListener('touchend', onCanvasTouchBlock, pointerOpts);
  canvas.addEventListener('touchcancel', onCanvasTouchBlock, pointerOpts);

  doc.addEventListener('visibilitychange', onVisibilityChange);
  win.addEventListener('blur', onBlur);

  let observer = null;
  if (typeof MutationObserver === 'function') {
    observer = new MutationObserver(syncUi);
    for (const id of ['landing', 'report-modal']) {
      const el = doc.getElementById(id);
      if (el) observer.observe(el, { attributes: true, attributeFilter: ['hidden'] });
    }
  }

  syncButtonStates();
  syncUi();

  return {
    enabled: true,
    syncUi,
    destroy() {
      releaseAllOverlayKeys();
      observer?.disconnect();
      canvas.removeEventListener('pointerdown', onCanvasPointerDown, pointerOpts);
      canvas.removeEventListener('pointermove', onCanvasPointerMove, pointerOpts);
      canvas.removeEventListener('pointerup', onCanvasPointerUp, pointerOpts);
      canvas.removeEventListener('pointercancel', onCanvasPointerCancel, pointerOpts);
      canvas.removeEventListener('touchstart', onCanvasTouchBlock, pointerOpts);
      canvas.removeEventListener('touchmove', onCanvasTouchBlock, pointerOpts);
      canvas.removeEventListener('touchend', onCanvasTouchBlock, pointerOpts);
      canvas.removeEventListener('touchcancel', onCanvasTouchBlock, pointerOpts);
      doc.removeEventListener('visibilitychange', onVisibilityChange);
      win.removeEventListener('blur', onBlur);
      root.remove();
    },
  };
}
