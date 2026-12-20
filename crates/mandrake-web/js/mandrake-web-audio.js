// WebAudio output for mandrake-web.
//
// The game (mandrake-client's wasm build) owns the mixer (mandrake_audio::SharedAudio) and renders interleaved stereo
// f32 frames with `mix_audio`. This module pumps those frames into an `AudioContext`:
//   * AudioWorklet (preferred): the worklet only plays a ring of frames the main thread posts.
//   * ScriptProcessorNode (fallback): the callback calls `mix_audio` directly.
// Browsers keep an AudioContext suspended until a user gesture, so `M2WebAudio.attach` hooks the
// first pointer/key/touch event and resumes the context. No audio is generated here; every
// sample comes from the game's mixer.
//
// Usage (scripts/web/client.js):
//   const audio = await M2WebAudio.attach(game, { workletUrl: "./mandrake-audio-worklet.js" });

const CHUNK_FRAMES = 512;
const TARGET_AHEAD_FRAMES = 2560; // ~53 ms at 48 kHz of audio queued in the worklet
const PUMP_INTERVAL_MS = 20;
const MAX_FREE_BLOCKS = 16;
const UNLOCK_EVENTS = ["touchstart", "touchend", "pointerdown", "pointerup", "click", "keydown"];

// iOS Safari mutes WebAudio under the hardware silent switch unless audioSession is "playback".
export function preferPlaybackAudioSession() {
  try {
    const session = globalThis.navigator?.audioSession;
    if (!session) return null;
    if (session.type !== "playback") session.type = "playback";
    return session.type ?? null;
  } catch {
    return null;
  }
}

export function unlockAudioContext(context) {
  if (!context || context.state === "closed") return null;
  preferPlaybackAudioSession();
  let resumePromise = null;
  if (context.state !== "running" && typeof context.resume === "function") {
    try {
      const result = context.resume();
      if (result && typeof result.then === "function") {
        resumePromise = result.catch((e) => {
          console.warn("AudioContext resume failed:", e);
        });
      }
    } catch (e) {
      console.warn("AudioContext resume failed:", e);
    }
  }
  try {
    if (typeof context.createBuffer === "function" && typeof context.createBufferSource === "function") {
      const buffer = context.createBuffer(1, 1, context.sampleRate || 44100);
      const source = context.createBufferSource();
      source.buffer = buffer;
      source.connect(context.destination);
      source.onended = () => {
        try {
          source.disconnect();
        } catch {
        }
      };
      source.start(0);
    }
  } catch {
  }
  return resumePromise;
}

export class M2WebAudio {
  constructor(client, context, mode) {
    this.client = client;
    this.context = context;
    this.mode = mode; // "worklet" | "script-processor"
    this.node = null;
    this.timer = null;
    this.queuedFrames = 0;
    this.freeBlocks = [];
    this.removeUnlock = null;
    this.unlocked = context.state === "running";
  }

  /** Create or reuse the context, route the mixer into it and install the unlock/recovery hooks. */
  static async attach(client, options = {}) {
    preferPlaybackAudioSession();
    let context = options.context && options.context.state !== "closed" ? options.context : null;
    if (!context) {
      const Ctx = window.AudioContext || window.webkitAudioContext;
      if (!Ctx) throw new Error("WebAudio is not supported in this browser");
      context = new Ctx({ latencyHint: "interactive" });
    }
    client.set_audio_sample_rate(context.sampleRate);

    let audio;
    if (context.audioWorklet && options.workletUrl) {
      try {
        await context.audioWorklet.addModule(options.workletUrl);
        audio = new M2WebAudio(client, context, "worklet");
        audio.startWorklet();
      } catch (e) {
        console.warn("AudioWorklet unavailable, using ScriptProcessor:", e);
      }
    }
    if (!audio) {
      audio = new M2WebAudio(client, context, "script-processor");
      audio.startScriptProcessor();
    }
    audio.installUnlock(options.unlockTarget || window);
    return audio;
  }

  startWorklet() {
    const node = new AudioWorkletNode(this.context, "m2-mixer-output", {
      numberOfInputs: 0,
      numberOfOutputs: 1,
      outputChannelCount: [2],
    });
    const chunkBytes = CHUNK_FRAMES * 2 * Float32Array.BYTES_PER_ELEMENT;
    node.port.onmessage = (ev) => {
      const data = ev.data;
      if (data instanceof Float32Array) {
        this.queuedFrames = Math.max(0, this.queuedFrames - (data.length >>> 1));
        if (data.byteLength === chunkBytes && this.freeBlocks.length < MAX_FREE_BLOCKS) {
          this.freeBlocks.push(data);
        }
      } else if (data && typeof data.consumed === "number") {
        this.queuedFrames = Math.max(0, this.queuedFrames - data.consumed);
      }
    };
    node.connect(this.context.destination);
    this.node = node;
    this.timer = setInterval(() => this.pump(), PUMP_INTERVAL_MS);
  }

  pump() {
    if (!this.node || this.context.state !== "running") return;
    const samples = CHUNK_FRAMES * 2;
    while (this.queuedFrames < TARGET_AHEAD_FRAMES) {
      let block = this.freeBlocks.pop();
      if (!block || block.byteLength === 0 || block.length !== samples) {
        block = new Float32Array(samples);
      }
      this.client.mix_audio(block);
      this.node.port.postMessage(block, [block.buffer]);
      this.queuedFrames += CHUNK_FRAMES;
    }
  }

  startScriptProcessor() {
    const node = this.context.createScriptProcessor(1024, 0, 2);
    let mix = new Float32Array(1024 * 2);
    node.onaudioprocess = (ev) => {
      const out = ev.outputBuffer;
      const frames = out.length;
      if (mix.length < frames * 2) mix = new Float32Array(frames * 2);
      const view = mix.subarray(0, frames * 2);
      this.client.mix_audio(view);
      const l = out.getChannelData(0);
      const r = out.getChannelData(1);
      for (let i = 0; i < frames; i++) {
        l[i] = view[2 * i];
        r[i] = view[2 * i + 1];
      }
    };
    node.connect(this.context.destination);
    this.node = node;
  }

  /** Resume the context on user gestures and re-arm after iOS interruptions or backgrounding. */
  installUnlock(target) {
    if (this.removeUnlock) this.removeUnlock();
    let armed = false;

    const disarmGestures = () => {
      if (!armed) return;
      armed = false;
      for (const ev of UNLOCK_EVENTS) target.removeEventListener(ev, unlock, true);
    };

    const armGestures = () => {
      if (armed || this.context.state === "closed") return;
      armed = true;
      for (const ev of UNLOCK_EVENTS) target.addEventListener(ev, unlock, true);
    };

    const attemptResume = () => {
      if (this.context.state === "closed") {
        this.unlocked = false;
        cleanup();
        return;
      }
      if (this.context.state === "running") {
        this.unlocked = true;
        disarmGestures();
        return;
      }
      const pending = unlockAudioContext(this.context);
      if (this.context.state === "running") {
        this.unlocked = true;
        disarmGestures();
      } else if (pending) {
        pending.then(() => {
          if (this.context.state === "running") {
            this.unlocked = true;
            disarmGestures();
          }
        });
      }
    };

    const unlock = () => {
      attemptResume();
    };

    const onStateChange = () => {
      if (this.context.state === "closed") {
        this.unlocked = false;
        cleanup();
      } else if (this.context.state === "running") {
        this.unlocked = true;
        disarmGestures();
      } else {
        this.unlocked = false;
        armGestures();
      }
    };

    const onVisibilityChange = () => {
      if (globalThis.document?.visibilityState !== "visible") return;
      if (this.context.state === "closed") {
        this.unlocked = false;
        cleanup();
        return;
      }
      if (this.context.state !== "running") {
        this.unlocked = false;
        armGestures();
        attemptResume();
      }
    };

    const onPageShow = () => {
      if (this.context.state === "closed") {
        this.unlocked = false;
        cleanup();
        return;
      }
      if (this.context.state !== "running") {
        this.unlocked = false;
        armGestures();
        attemptResume();
      }
    };

    const doc = globalThis.document;
    const cleanup = () => {
      disarmGestures();
      this.context.removeEventListener?.("statechange", onStateChange);
      doc?.removeEventListener("visibilitychange", onVisibilityChange);
      target.removeEventListener("pageshow", onPageShow);
      if (this.removeUnlock === cleanup) this.removeUnlock = null;
    };

    this.removeUnlock = cleanup;
    this.context.addEventListener?.("statechange", onStateChange);
    doc?.addEventListener("visibilitychange", onVisibilityChange);
    target.addEventListener("pageshow", onPageShow);

    if (this.context.state === "closed") {
      this.unlocked = false;
      cleanup();
    } else if (this.context.state === "running") {
      this.unlocked = true;
    } else {
      this.unlocked = false;
      armGestures();
    }
  }

  close() {
    if (this.removeUnlock) this.removeUnlock();
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = null;
    }
    if (this.node) {
      if (this.node.port) this.node.port.onmessage = null;
      this.node.disconnect();
      this.node = null;
    }
    this.freeBlocks.length = 0;
    this.queuedFrames = 0;
    if (this.context.state === "closed") return Promise.resolve();
    return this.context.close();
  }
}
