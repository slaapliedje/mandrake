const SCHEMA_VERSION = 1;
const MAX_BODY_BYTES = 4 * 1024 * 1024;
const MAX_DESCRIPTION_BYTES = 4000;
const MAX_CONTACT_BYTES = 128;
const MAX_FAILURE_MESSAGE_BYTES = 4096;
const MAX_LOCATION_BYTES = 512;
const MAX_BACKTRACE_BYTES = 64 * 1024;
const MAX_LOG_TAIL_BYTES = 64 * 1024;
const MAX_CONFIG_TOML_BYTES = 32 * 1024;
const MAX_SHORT_FIELD_BYTES = 256;
const MAX_FILM_BYTES = 1536 * 1024;
const MAX_SCREENSHOT_BYTES = 1536 * 1024;
const MAX_SHOT_WIDTH = 1920;
const MAX_SHOT_HEIGHT = 1080;
const PAGE_LOG_LIMIT = 16 * 1024;
const TFL_LAST_REC_KEY = '/config/myth2-sourceport/tfl/RECO/LAST RECORDING';
export const MAX_CLIENT_POW_DIFFICULTY = 24;

const VALID_KINDS = new Set([
  'panic', 'fatal_error', 'abnormal_exit', 'hang', 'sim_stop', 'manual',
]);

const encoder = new TextEncoder();

function utf8ByteLength(str) {
  return encoder.encode(str).byteLength;
}

function truncateUtf8Head(str, maxBytes) {
  if (typeof str !== 'string') return '';
  if (utf8ByteLength(str) <= maxBytes) return str;
  let lo = 0;
  let hi = str.length;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (utf8ByteLength(str.slice(0, mid)) <= maxBytes) lo = mid;
    else hi = mid - 1;
  }
  return str.slice(0, lo);
}

function truncateUtf8Tail(str, maxBytes) {
  if (typeof str !== 'string') return '';
  if (utf8ByteLength(str) <= maxBytes) return str;
  let lo = 0;
  let hi = str.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (utf8ByteLength(str.slice(mid)) <= maxBytes) hi = mid;
    else lo = mid + 1;
  }
  return str.slice(lo);
}

function sanitizeSingleLine(str) {
  return String(str ?? '').replace(/[\r\n\u0085\u2028\u2029]+/g, ' ').trim();
}

function formatBytes(n) {
  if (!Number.isFinite(n) || n <= 0) return '0 B';
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

function bytesToBase64(bytes) {
  const chunk = 0x8000;
  const parts = [];
  for (let i = 0; i < bytes.length; i += chunk) {
    parts.push(String.fromCharCode(...bytes.subarray(i, i + chunk)));
  }
  return btoa(parts.join(''));
}

async function gzipBytes(bytes) {
  if (typeof CompressionStream !== 'function') return null;
  try {
    const stream = new Blob([bytes]).stream().pipeThrough(new CompressionStream('gzip'));
    const out = new Uint8Array(await new Response(stream).arrayBuffer());
    return out.length >= 18 && out[0] === 0x1f && out[1] === 0x8b ? out : null;
  } catch {
    return null;
  }
}

function hasLeadingZeroBits(digestBytes, bits) {
  const fullBytes = bits >> 3;
  const remBits = bits & 7;
  for (let i = 0; i < fullBytes; i += 1) {
    if (digestBytes[i] !== 0) return false;
  }
  if (remBits === 0) return true;
  return (digestBytes[fullBytes] >> (8 - remBits)) === 0;
}

export async function solvePowWebCrypto(nonce, difficulty, options = {}) {
  const diff = typeof difficulty === 'number' ? difficulty : Number(difficulty);
  if (difficulty === null || difficulty === '' || !Number.isInteger(diff) || diff < 0) {
    throw new Error(`Invalid proof-of-work difficulty: ${difficulty}`);
  }
  if (diff > MAX_CLIENT_POW_DIFFICULTY) {
    throw new Error(
      `Server requested proof-of-work difficulty ${diff}, which exceeds the client limit (${MAX_CLIENT_POW_DIFFICULTY}).`,
    );
  }
  if (diff === 0) return 0;
  if (!globalThis.crypto?.subtle?.digest) {
    throw new Error('Web Crypto SHA-256 is unavailable in this browser context');
  }
  const maxIterations = Number.isInteger(options.maxIterations) && options.maxIterations > 0
    ? options.maxIterations
    : Math.max(65536, (1 << diff) * 16);
  const signal = options.signal || null;
  const prefix = `${nonce}:`;
  const batchSize = 64;
  const yieldEvery = diff > 16 ? 1 : 8;
  let solution = 0;
  let round = 0;
  for (;;) {
    if (signal?.aborted) {
      throw new Error('Proof-of-work cancelled.');
    }
    if (solution >= maxIterations) {
      throw new Error(`Proof-of-work exceeded ${maxIterations} iterations.`);
    }
    const count = Math.min(batchSize, maxIterations - solution);
    const jobs = new Array(count);
    for (let i = 0; i < count; i += 1) {
      const candidate = solution + i;
      const input = encoder.encode(prefix + candidate);
      jobs[i] = crypto.subtle.digest('SHA-256', input).then((buf) => ({
        candidate,
        bytes: new Uint8Array(buf),
      }));
    }
    const results = await Promise.all(jobs);
    if (signal?.aborted) {
      throw new Error('Proof-of-work cancelled.');
    }
    for (const r of results) {
      if (hasLeadingZeroBits(r.bytes, diff)) {
        return r.candidate;
      }
    }
    solution += count;
    round += 1;
    if (round % yieldEvery === 0) {
      await new Promise((r) => setTimeout(r, 0));
    }
  }
}

async function fallbackSignature(kind, game, location, message) {
  const norm = `${kind}|${(game || 'unknown').toLowerCase()}|${location || ''}|${message || ''}`;
  if (globalThis.crypto?.subtle?.digest) {
    const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', encoder.encode(norm)));
    let hex = '';
    for (let i = 0; i < 8; i += 1) hex += digest[i].toString(16).padStart(2, '0');
    return hex;
  }
  let h1 = 0x811c9dc5;
  let h2 = 0x01000193;
  for (let i = 0; i < norm.length; i += 1) {
    const c = norm.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b) >>> 0;
  }
  return h1.toString(16).padStart(8, '0') + h2.toString(16).padStart(8, '0');
}

function fallbackRedact(text) {
  if (typeof text !== 'string') return '';
  return text
    .replace(/\/(home|Users)\/[^/\s"'`:;,)\\\]}>]+/g, '/$1/<USER>')
    .replace(/[A-Za-z]:\\+Users\\+[^\\\s"'`:;,)\]}>]+/gi, 'C:\\Users\\<USER>')
    .replace(/\b(?!(?:127\.\d{1,3}\.\d{1,3}\.\d{1,3})\b)(?:\d{1,3}\.){3}\d{1,3}\b/g, '<IP>');
}

function parseVersionString(raw) {
  const s = String(raw || '').trim();
  const m = s.match(/^([^\s(]+)\s*(?:\(([^,)]+))?/);
  return {
    version: m && m[1] ? truncateUtf8Head(m[1], MAX_SHORT_FIELD_BYTES) : '0.1.0',
    commit: m && m[2] ? truncateUtf8Head(m[2].trim(), MAX_SHORT_FIELD_BYTES) : 'unknown',
  };
}

function readLocalStorageTflRecording() {
  try {
    const raw = localStorage.getItem(TFL_LAST_REC_KEY);
    if (!raw || raw.length === 0 || raw.length > MAX_FILM_BYTES) return null;
    const bytes = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i += 1) bytes[i] = raw.charCodeAt(i) & 0xff;
    // Basic TFL reco/myth tag header check so corrupt localStorage entries are skipped.
    if (bytes.length < 64 + 0x724) return null;
    const reco = String.fromCharCode(bytes[0x20], bytes[0x21], bytes[0x22], bytes[0x23]);
    const myth = String.fromCharCode(bytes[0x3c], bytes[0x3d], bytes[0x3e], bytes[0x3f]);
    if (reco !== 'reco' || myth !== 'myth') return null;
    return { bytes, game: 'tfl' };
  } catch {
    return null;
  }
}

async function captureCanvasJpeg(canvas) {
  if (!canvas || !canvas.width || !canvas.height) return null;
  const attempts = [
    [MAX_SHOT_WIDTH, MAX_SHOT_HEIGHT, 0.85],
    [1280, 720, 0.8],
    [960, 540, 0.72],
    [640, 360, 0.65],
  ];
  for (const [maxW, maxH, quality] of attempts) {
    let w = canvas.width;
    let h = canvas.height;
    if (w > maxW || h > maxH) {
      const scale = Math.min(maxW / w, maxH / h);
      w = Math.max(1, Math.round(w * scale));
      h = Math.max(1, Math.round(h * scale));
    }
    let source = canvas;
    if (w !== canvas.width || h !== canvas.height) {
      const off = document.createElement('canvas');
      off.width = w;
      off.height = h;
      const ctx = off.getContext('2d');
      if (!ctx) return null;
      ctx.drawImage(canvas, 0, 0, w, h);
      source = off;
    }
    const blob = await new Promise((resolve) => {
      try {
        source.toBlob((b) => resolve(b), 'image/jpeg', quality);
      } catch {
        resolve(null);
      }
    });
    if (!blob || blob.size < 4) continue;
    if (blob.size > MAX_SCREENSHOT_BYTES) continue;
    const bytes = new Uint8Array(await blob.arrayBuffer());
    if (bytes[0] !== 0xff || bytes[1] !== 0xd8 || bytes[2] !== 0xff) continue;
    return {
      format: 'jpeg',
      width: w,
      height: h,
      encoding: 'base64',
      bytes,
      data: bytesToBase64(bytes),
    };
  }
  return null;
}

function timestampSlug() {
  const d = new Date();
  const pad = (n) => String(n).padStart(2, '0');
  return `${d.getUTCFullYear()}${pad(d.getUTCMonth() + 1)}${pad(d.getUTCDate())}`
    + `-${pad(d.getUTCHours())}${pad(d.getUTCMinutes())}${pad(d.getUTCSeconds())}`;
}

function gameLabel(game) {
  if (game === 'myth2') return 'Myth II: Soulblighter';
  if (game === 'tfl') return 'Myth: The Fallen Lords';
  if (game === 'myth3') return 'Myth III: The Wolf Age';
  return game || 'Unknown';
}

function kindLabel(kind) {
  switch (kind) {
    case 'panic': return 'Crash (Panic)';
    case 'fatal_error': return 'Fatal Error';
    case 'sim_stop': return 'Simulation Stop';
    case 'hang': return 'Unresponsive (Hang)';
    case 'abnormal_exit': return 'Abnormal Exit';
    default: return 'Manual Bug Report';
  }
}

export function installReporter(options = {}) {
  const getCanvas = options.getCanvas ?? (() => document.getElementById('myth2'));
  const getDefaultGame = options.getDefaultGame ?? (() => 'myth2');
  const isEngineStarted = options.isEngineStarted ?? (() => false);
  const isAutoplay = options.isAutoplay ?? (() => false);
  const endpoint = options.endpoint ?? '/api/v1/reports';
  const challengeEndpoint = options.challengeEndpoint ?? '/api/v1/reports/challenge';

  let wasm = null;
  let cachedVersion = '0.1.0';
  let pageLogLines = [];
  let pageLogBytes = 0;
  let lastRustFailureAt = 0;
  let activeReport = null;
  let filmState = null;
  let shotState = null;
  let busy = false;
  let open = false;

  const $ = (id) => document.getElementById(id);

  function pushPageLog(line) {
    const s = String(line ?? '').trimEnd();
    if (!s) return;
    pageLogLines.push(s);
    pageLogBytes += s.length + 1;
    while (pageLogBytes > PAGE_LOG_LIMIT && pageLogLines.length > 1) {
      pageLogBytes -= pageLogLines.shift().length + 1;
    }
  }

  function redact(text) {
    if (typeof text !== 'string' || !text) return '';
    if (wasm?.redact_report_text) {
      try {
        return wasm.redact_report_text(text);
      } catch {
        // Wasm may have trapped after a panic; fall back to JS redaction.
      }
    }
    return fallbackRedact(text);
  }

  async function computeSignature(kind, game, location, message) {
    if (wasm?.compute_report_signature) {
      try {
        const sig = wasm.compute_report_signature(
          kind,
          game ?? undefined,
          location ?? undefined,
          message ?? undefined,
        );
        if (typeof sig === 'string' && sig.length > 0) return sig;
      } catch {
        // Fall back to Web Crypto SHA-256 below.
      }
    }
    return fallbackSignature(kind, game, location, message);
  }

  function readWasmContext() {
    if (wasm?.report_context_json) {
      try {
        const raw = wasm.report_context_json();
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed === 'object') return parsed;
      } catch {
        // Wasm unavailable or trapped.
      }
    }
    return null;
  }

  function browserEnvironment(baseEnv) {
    const env = baseEnv && typeof baseEnv === 'object' ? { ...baseEnv } : {};
    if (!env.os_version && navigator.userAgent) {
      env.os_version = truncateUtf8Head(redact(navigator.userAgent), MAX_SHORT_FIELD_BYTES);
    }
    if (!env.gpu_backend && navigator.gpu) {
      env.gpu_backend = 'BrowserWebGpu';
    }
    const canvas = getCanvas();
    if (!env.window_size && canvas && canvas.width > 0 && canvas.height > 0) {
      env.window_size = [canvas.width, canvas.height];
    } else if (!env.window_size && window.innerWidth > 0 && window.innerHeight > 0) {
      env.window_size = [window.innerWidth, window.innerHeight];
    }
    if (!env.scale_factor && Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0) {
      env.scale_factor = Number(window.devicePixelRatio);
    }
    return env;
  }

  function buildBaseSubmission(incoming) {
    const fromWasm = incoming ? null : readWasmContext();
    const src = incoming || fromWasm || {};
    const parsedVer = parseVersionString(cachedVersion);
    const kind = VALID_KINDS.has(src.kind) ? src.kind : 'manual';

    const buildSrc = src.build && typeof src.build === 'object' ? src.build : {};
    const build = {
      version: truncateUtf8Head(String(buildSrc.version || parsedVer.version || '0.1.0'), MAX_SHORT_FIELD_BYTES),
      commit: truncateUtf8Head(String(buildSrc.commit || parsedVer.commit || 'unknown'), MAX_SHORT_FIELD_BYTES),
      profile: truncateUtf8Head(String(buildSrc.profile || 'release'), MAX_SHORT_FIELD_BYTES),
      os: truncateUtf8Head(String(buildSrc.os || 'unknown'), MAX_SHORT_FIELD_BYTES),
      arch: truncateUtf8Head(String(buildSrc.arch || 'wasm32'), MAX_SHORT_FIELD_BYTES),
      surface: 'web',
    };

    const environment = browserEnvironment(src.environment);
    const sessionSrc = src.session && typeof src.session === 'object' ? { ...src.session } : {};
    if (!sessionSrc.game) {
      sessionSrc.game = getDefaultGame();
    }

    let failure = null;
    if (src.failure && typeof src.failure === 'object') {
      failure = {};
      if (src.failure.message != null) {
        failure.message = truncateUtf8Head(redact(String(src.failure.message)), MAX_FAILURE_MESSAGE_BYTES);
      }
      if (src.failure.location != null) {
        failure.location = truncateUtf8Head(redact(String(src.failure.location)), MAX_LOCATION_BYTES);
      }
      if (Number.isInteger(src.failure.exit_code)) {
        failure.exit_code = src.failure.exit_code;
      }
      if (Number.isInteger(src.failure.signal)) {
        failure.signal = src.failure.signal;
      }
      if (src.failure.backtrace != null) {
        failure.backtrace = truncateUtf8Head(redact(String(src.failure.backtrace)), MAX_BACKTRACE_BYTES);
      }
    }

    let logTail = typeof src.log_tail === 'string' && src.log_tail.length > 0
      ? truncateUtf8Tail(redact(src.log_tail), MAX_LOG_TAIL_BYTES)
      : '';
    if (!logTail && pageLogLines.length > 0) {
      logTail = truncateUtf8Tail(redact(pageLogLines.join('\n')), MAX_LOG_TAIL_BYTES);
    }

    const configToml = typeof src.config_toml === 'string' && src.config_toml.length > 0
      ? truncateUtf8Head(src.config_toml, MAX_CONFIG_TOML_BYTES)
      : '';

    return {
      schema_version: SCHEMA_VERSION,
      kind,
      signature: typeof src.signature === 'string' && src.signature.length > 0 ? src.signature : '',
      build,
      environment,
      session: sessionSrc,
      failure,
      log_tail: logTail || null,
      config_toml: configToml || null,
    };
  }

  async function detectFilmAttachment(preferredGame) {
    let rawBytes = null;
    let game = preferredGame || getDefaultGame();
    if (wasm?.last_recording_bytes) {
      try {
        const res = wasm.last_recording_bytes();
        if (res && res.length > 0 && res.length <= MAX_FILM_BYTES) {
          rawBytes = res instanceof Uint8Array ? res : new Uint8Array(res);
          if (wasm.detect_recording_game) {
            const detected = wasm.detect_recording_game(game, rawBytes);
            if (detected) game = detected;
          }
        }
      } catch {
        rawBytes = null;
      }
    }
    if (!rawBytes) {
      const ls = readLocalStorageTflRecording();
      if (ls) {
        rawBytes = ls.bytes;
        game = ls.game;
      }
    }
    if (!rawBytes || rawBytes.length === 0 || rawBytes.length > MAX_FILM_BYTES) {
      return null;
    }
    const gz = await gzipBytes(rawBytes);
    if (gz && gz.length < rawBytes.length && gz.length <= MAX_FILM_BYTES) {
      return {
        game,
        encoding: 'gzip+base64',
        byteSize: gz.length,
        rawByteSize: rawBytes.length,
        data: bytesToBase64(gz),
      };
    }
    return {
      game,
      encoding: 'base64',
      byteSize: rawBytes.length,
      rawByteSize: rawBytes.length,
      data: bytesToBase64(rawBytes),
    };
  }

  function sanitizeSubmissionForWire(base, { includeLog, includeFilm, includeShot, challenge }) {
    const out = {
      schema_version: SCHEMA_VERSION,
    };
    if (challenge) {
      out.challenge = {
        nonce: String(challenge.nonce),
        issued_at: Number(challenge.issued_at),
        difficulty: Number(challenge.difficulty),
        mac: String(challenge.mac),
        solution: Number(challenge.solution),
      };
    }
    out.kind = base.kind;
    out.signature = base.signature;
    out.build = {
      version: base.build.version,
      commit: base.build.commit,
      profile: base.build.profile,
      os: base.build.os,
      arch: base.build.arch,
      surface: 'web',
    };

    const env = {};
    const e = base.environment || {};
    if (e.os_version) env.os_version = truncateUtf8Head(String(e.os_version), MAX_SHORT_FIELD_BYTES);
    if (e.gpu_name) env.gpu_name = truncateUtf8Head(String(e.gpu_name), MAX_SHORT_FIELD_BYTES);
    if (e.gpu_backend) env.gpu_backend = truncateUtf8Head(String(e.gpu_backend), MAX_SHORT_FIELD_BYTES);
    if (e.gpu_driver) env.gpu_driver = truncateUtf8Head(String(e.gpu_driver), MAX_SHORT_FIELD_BYTES);
    if (Array.isArray(e.window_size) && e.window_size.length === 2) {
      env.window_size = [Math.max(0, Math.round(e.window_size[0])), Math.max(0, Math.round(e.window_size[1]))];
    }
    if (Number.isFinite(e.scale_factor) && e.scale_factor > 0) {
      env.scale_factor = Number(e.scale_factor);
    }
    if (e.audio_backend) env.audio_backend = truncateUtf8Head(String(e.audio_backend), MAX_SHORT_FIELD_BYTES);
    if (Number.isInteger(e.audio_sample_rate) && e.audio_sample_rate > 0) {
      env.audio_sample_rate = e.audio_sample_rate;
    }
    out.environment = env;

    const sess = {};
    const s = base.session || {};
    for (const k of ['game', 'mode', 'map_name', 'mesh_tag', 'difficulty', 'graphics_preset']) {
      if (typeof s[k] === 'string' && s[k].length > 0) {
        sess[k] = truncateUtf8Head(s[k], MAX_SHORT_FIELD_BYTES);
      }
    }
    if (Number.isInteger(s.tick) && s.tick >= 0) sess.tick = s.tick;
    if (typeof s.is_paused === 'boolean') sess.is_paused = s.is_paused;
    if (Number.isFinite(s.game_speed)) sess.game_speed = Number(s.game_speed);
    if (Array.isArray(s.camera) && s.camera.length === 6 && s.camera.every(Number.isFinite)) {
      sess.camera = s.camera.map(Number);
    }
    if (s.render_flags && typeof s.render_flags === 'object') {
      const rf = {};
      for (const k of ['water', 'fire', 'fog', 'hdr']) {
        if (typeof s.render_flags[k] === 'string') {
          rf[k] = truncateUtf8Head(s.render_flags[k], MAX_SHORT_FIELD_BYTES);
        }
      }
      if (Number.isInteger(s.render_flags.resolution_scale) && s.render_flags.resolution_scale >= 0) {
        rf.resolution_scale = s.render_flags.resolution_scale;
      }
      if (typeof s.render_flags.vsync === 'boolean') {
        rf.vsync = s.render_flags.vsync;
      }
      if (Object.keys(rf).length > 0) sess.render_flags = rf;
    }
    if (Array.isArray(s.tag_archives) && s.tag_archives.length > 0) {
      sess.tag_archives = s.tag_archives.slice(0, 64);
    }
    if (Array.isArray(s.active_plugins) && s.active_plugins.length > 0) {
      sess.active_plugins = s.active_plugins.slice(0, 64);
    }
    if (Array.isArray(s.cli_args) && s.cli_args.length > 0) {
      sess.cli_args = s.cli_args.slice(0, 64).map((a) => truncateUtf8Head(String(a), 512));
    }
    out.session = sess;

    if (base.failure && Object.keys(base.failure).length > 0) {
      out.failure = { ...base.failure };
    }

    const descEl = $('report-desc');
    const contactEl = $('report-contact');
    const desc = descEl ? truncateUtf8Head(descEl.value.trim(), MAX_DESCRIPTION_BYTES) : '';
    const contact = contactEl
      ? truncateUtf8Head(sanitizeSingleLine(contactEl.value), MAX_CONTACT_BYTES)
      : '';
    if (desc || contact) {
      out.user = {};
      if (desc) out.user.description = desc;
      if (contact) out.user.contact = contact;
    }

    if (includeLog) {
      if (base.log_tail) out.log_tail = base.log_tail;
      if (base.config_toml) out.config_toml = base.config_toml;
    }

    const attachments = {};
    if (includeFilm && filmState) {
      attachments.film = {
        game: filmState.game,
        encoding: filmState.encoding,
        data: filmState.data,
      };
    }
    if (includeShot && shotState) {
      attachments.screenshot = {
        format: shotState.format,
        width: shotState.width,
        height: shotState.height,
        encoding: shotState.encoding,
        data: shotState.data,
      };
    }
    if (Object.keys(attachments).length > 0) {
      out.attachments = attachments;
    }

    return out;
  }

  function currentPayload(challenge = null) {
    if (!activeReport) return null;
    const includeLog = !!$('report-opt-log')?.checked;
    const includeFilm = !!($('report-opt-film')?.checked && !$('report-row-film')?.hidden && filmState);
    const includeShot = !!($('report-opt-shot')?.checked && !$('report-row-shot')?.hidden && shotState);
    return sanitizeSubmissionForWire(activeReport, {
      includeLog,
      includeFilm,
      includeShot,
      challenge,
    });
  }

  function updatePreview() {
    const pre = $('report-preview');
    if (!pre || pre.hidden || !activeReport) return;
    const payload = currentPayload(null);
    if (!payload) return;
    const preview = structuredClone(payload);
    if (preview.attachments?.film?.data && preview.attachments.film.data.length > 256) {
      preview.attachments.film.data = `<${preview.attachments.film.encoding}: ${filmState?.byteSize ?? 0} bytes>`;
    }
    if (preview.attachments?.screenshot?.data && preview.attachments.screenshot.data.length > 256) {
      preview.attachments.screenshot.data = `<base64 JPEG ${shotState?.width}x${shotState?.height}: ${shotState?.bytes?.byteLength ?? 0} bytes>`;
    }
    pre.textContent = JSON.stringify(preview, null, 2);
  }

  function updateCharCounts() {
    const descEl = $('report-desc');
    const countEl = $('report-desc-count');
    if (descEl && countEl) {
      const used = utf8ByteLength(descEl.value);
      countEl.textContent = `${used} / ${MAX_DESCRIPTION_BYTES} B`;
      countEl.classList.toggle('over', used > MAX_DESCRIPTION_BYTES);
    }
  }

  function setStatus(text, isError = false) {
    const el = $('report-msg');
    if (!el) return;
    el.hidden = !text;
    el.textContent = text || '';
    el.classList.toggle('error', !!isError);
  }

  function renderSummary(report) {
    const list = $('report-summary');
    if (!list) return;
    list.textContent = '';

    const addRow = (label, value, isError = false) => {
      if (value == null || value === '') return;
      const dt = document.createElement('dt');
      dt.textContent = label;
      const dd = document.createElement('dd');
      dd.textContent = String(value);
      if (isError) dd.className = 'report-err-val';
      list.append(dt, dd);
    };

    addRow('Type', kindLabel(report.kind));
    addRow('Game', gameLabel(report.session?.game));
    addRow('Version', `${report.build.version} (${report.build.commit})`);
    if (report.session?.map_name || report.session?.tick != null) {
      const mapText = [
        report.session.map_name || report.session.mesh_tag || '',
        report.session.tick != null ? `tick ${report.session.tick}` : '',
      ].filter(Boolean).join(' · ');
      addRow('Session', mapText);
    }
    const gpuParts = [report.environment?.gpu_name, report.environment?.gpu_backend].filter(Boolean);
    if (gpuParts.length > 0) {
      addRow('Graphics', gpuParts.join(' · '));
    } else if (report.environment?.os_version) {
      addRow('Browser', report.environment.os_version.slice(0, 96));
    }
    if (report.failure?.message) {
      addRow('Details', report.failure.message.slice(0, 260), true);
    }
    if (report.failure?.location) {
      addRow('Location', report.failure.location);
    }
  }

  function updateFabVisibility() {
    const fab = $('report-fab');
    const landing = $('landing');
    if (!fab) return;
    const show = isEngineStarted() && !isAutoplay() && !open && (!landing || landing.hidden);
    fab.hidden = !show;
  }

  function closeModal() {
    if (busy) return;
    open = false;
    const modal = $('report-modal');
    if (modal) modal.hidden = true;
    updateFabVisibility();
    const landing = $('landing');
    if (isEngineStarted() && landing && landing.hidden) {
      getCanvas()?.focus();
    }
  }

  async function openModal(incoming) {
    const modal = $('report-modal');
    if (!modal) return;
    try {
      document.exitPointerLock?.();
    } catch { /* ignore */ }

    const base = buildBaseSubmission(incoming);
    if (!base.signature) {
      base.signature = await computeSignature(
        base.kind,
        base.session?.game,
        base.failure?.location,
        base.failure?.message,
      );
    }
    activeReport = base;
    filmState = null;
    shotState = null;
    open = true;
    updateFabVisibility();

    const title = $('report-title');
    if (title) {
      title.textContent = base.kind === 'manual' ? 'Report a Bug' : 'The Game Stopped Unexpectedly';
    }
    const intro = $('report-intro');
    if (intro) {
      intro.textContent = base.kind === 'manual'
        ? 'Nothing is sent until you click Send Report. Personal paths, IP addresses, and player names are redacted automatically.'
        : 'Review the redacted diagnostic summary below and choose whether to send it or download an offline JSON bundle.';
    }

    renderSummary(base);

    const logBytes = utf8ByteLength(base.log_tail || '') + utf8ByteLength(base.config_toml || '');
    const optLog = $('report-opt-log');
    if (optLog) optLog.checked = true;
    const sizeLog = $('report-size-log');
    if (sizeLog) sizeLog.textContent = `(${formatBytes(logBytes)})`;

    const rowFilm = $('report-row-film');
    const optFilm = $('report-opt-film');
    const sizeFilm = $('report-size-film');
    if (rowFilm) rowFilm.hidden = true;
    if (optFilm) optFilm.checked = false;

    const canvas = getCanvas();
    const canShot = isEngineStarted() && canvas && canvas.width > 0 && canvas.height > 0;
    const rowShot = $('report-row-shot');
    const optShot = $('report-opt-shot');
    const sizeShot = $('report-size-shot');
    if (rowShot) rowShot.hidden = !canShot;
    if (optShot) optShot.checked = false;
    if (sizeShot) sizeShot.textContent = '(capture on check)';

    const preview = $('report-preview');
    const previewBtn = $('report-preview-btn');
    if (preview) {
      preview.hidden = true;
      preview.textContent = '';
    }
    if (previewBtn) previewBtn.textContent = 'Preview JSON';

    const successBox = $('report-success');
    if (successBox) successBox.hidden = true;
    const formActions = $('report-actions');
    if (formActions) formActions.hidden = false;
    const sendBtn = $('report-send');
    if (sendBtn) {
      sendBtn.disabled = false;
      sendBtn.textContent = 'Send Report';
    }
    setStatus('', false);
    updateCharCounts();

    modal.hidden = false;
    $('report-desc')?.focus();

    const detectedFilm = await detectFilmAttachment(base.session?.game);
    if (detectedFilm && activeReport === base) {
      filmState = detectedFilm;
      if (rowFilm) rowFilm.hidden = false;
      if (optFilm) optFilm.checked = true;
      if (sizeFilm) sizeFilm.textContent = `(${formatBytes(detectedFilm.byteSize)})`;
      updatePreview();
    }
  }

  async function onShotToggle() {
    const optShot = $('report-opt-shot');
    const sizeShot = $('report-size-shot');
    if (!optShot) return;
    if (!optShot.checked) {
      updatePreview();
      return;
    }
    if (shotState) {
      if (sizeShot) sizeShot.textContent = `(${formatBytes(shotState.bytes.byteLength)})`;
      updatePreview();
      return;
    }
    if (sizeShot) sizeShot.textContent = '(capturing…)';
    const captured = await captureCanvasJpeg(getCanvas());
    if (captured) {
      shotState = captured;
      if (sizeShot) {
        sizeShot.textContent = `(${formatBytes(captured.bytes.byteLength)}, ${captured.width}×${captured.height})`;
      }
    } else {
      optShot.checked = false;
      if (sizeShot) sizeShot.textContent = '(unavailable)';
    }
    updatePreview();
  }

  function downloadBundle() {
    const report = currentPayload(null);
    if (!report) return;
    const bundle = {
      created_at: Math.floor(Date.now() / 1000),
      report,
    };
    const json = JSON.stringify(bundle, null, 2);
    const blob = new Blob([json], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `mandrake-bug-report-${timestampSlug()}.json`;
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    setStatus('Downloaded offline JSON bundle.', false);
  }

  async function sendReport() {
    if (busy || !activeReport) return;
    busy = true;
    const sendBtn = $('report-send');
    const cancelBtn = $('report-cancel');
    const closeBtn = $('report-close');
    if (sendBtn) {
      sendBtn.disabled = true;
      sendBtn.textContent = 'Sending…';
    }
    if (cancelBtn) cancelBtn.disabled = true;
    if (closeBtn) closeBtn.disabled = true;

    try {
      setStatus('Requesting challenge…', false);
      const chResp = await fetch(challengeEndpoint, {
        method: 'GET',
        cache: 'no-store',
        headers: { Accept: 'application/json' },
      });
      if (!chResp.ok) {
        throw new Error(formatServerError(chResp.status, await safeJson(chResp), chResp.headers));
      }
      const ch = await chResp.json();
      if (!ch || typeof ch.nonce !== 'string' || typeof ch.mac !== 'string') {
        throw new Error('Invalid challenge response from server.');
      }

      setStatus('Solving proof-of-work…', false);
      const solution = await solvePowWebCrypto(ch.nonce, ch.difficulty);

      const submission = currentPayload({
        nonce: ch.nonce,
        issued_at: ch.issued_at,
        difficulty: ch.difficulty,
        mac: ch.mac,
        solution,
      });
      if (!submission) throw new Error('No report payload available.');

      setStatus('Uploading report…', false);
      const rawJsonBytes = encoder.encode(JSON.stringify(submission));
      let body = rawJsonBytes;
      const headers = { 'Content-Type': 'application/json' };
      if (rawJsonBytes.byteLength > 1024) {
        const gz = await gzipBytes(rawJsonBytes);
        if (gz && gz.byteLength < rawJsonBytes.byteLength) {
          body = gz;
          headers['Content-Encoding'] = 'gzip';
        }
      }
      if (body.byteLength > MAX_BODY_BYTES) {
        throw new Error('Report exceeds the 4 MiB upload limit. Uncheck an attachment or download the offline bundle.');
      }

      const resp = await fetch(endpoint, {
        method: 'POST',
        headers,
        body,
      });
      const data = await safeJson(resp);
      if (resp.status === 201 || resp.status === 202) {
        const reportId = data?.report_id || 'Accepted';
        const idEl = $('report-id-value');
        if (idEl) idEl.textContent = reportId;
        const noteEl = $('report-id-note');
        if (noteEl) {
          noteEl.textContent = data?.deduplicated
            ? 'Report received and grouped with an existing matching issue. Share this reference ID if you follow up:'
            : 'Thank you! Your report was received. Share this reference ID if you follow up:';
        }
        const preview = $('report-preview');
        const previewBtn = $('report-preview-btn');
        if (preview) preview.hidden = true;
        if (previewBtn) previewBtn.textContent = 'Preview JSON';
        const successBox = $('report-success');
        if (successBox) {
          successBox.hidden = false;
          successBox.scrollIntoView?.({ block: 'nearest' });
        }
        const actions = $('report-actions');
        if (actions) actions.hidden = true;
        setStatus('', false);
        return;
      }
      throw new Error(formatServerError(resp.status, data, resp.headers));
    } catch (err) {
      const msg = err && err.message ? err.message : String(err);
      setStatus(msg, true);
      if (sendBtn) {
        sendBtn.disabled = false;
        sendBtn.textContent = 'Retry Send';
      }
    } finally {
      busy = false;
      if (cancelBtn) cancelBtn.disabled = false;
      if (closeBtn) closeBtn.disabled = false;
    }
  }

  async function safeJson(resp) {
    try {
      return await resp.json();
    } catch {
      return null;
    }
  }

  function formatServerError(status, data, headers) {
    if (status === 429) {
      const retry = headers?.get('Retry-After');
      return retry
        ? `Rate limit reached — please wait ${retry} seconds or download the offline bundle.`
        : 'Rate limit reached — please wait a few minutes or download the offline bundle.';
    }
    if (status === 413) {
      return 'Report exceeds the server size limit — uncheck an attachment or download the offline bundle.';
    }
    if (status === 507) {
      return 'The report server storage quota is currently full — please download the offline bundle.';
    }
    if (status === 503) {
      return 'The report server is temporarily busy — please retry in a moment.';
    }
    if (status === 403) {
      return data?.error
        ? `Upload rejected (${data.error}). You can still download the offline bundle.`
        : 'Upload rejected by the report server. You can still download the offline bundle.';
    }
    if (status === 404 || status === 502 || status === 504) {
      return `Bug report endpoint is unavailable (HTTP ${status}). You can download the offline bundle instead.`;
    }
    const detail = data?.error ? `: ${data.error}` : '';
    return `Upload failed (HTTP ${status}${detail}). You can download the offline bundle instead.`;
  }

  function handleJsFailure(kind, message, location, backtrace) {
    const msgStr = String(message || 'Unexpected browser error');
    // Avoid overwriting a Rust panic payload when wasm immediately traps with unreachable.
    if (
      /unreachable/i.test(msgStr)
      && (Date.now() - lastRustFailureAt < 5000 || (open && activeReport?.kind === 'panic'))
    ) {
      return;
    }
    if (open && activeReport && activeReport.kind !== 'manual') {
      return;
    }
    const base = readWasmContext() || {};
    const failure = { message: msgStr };
    if (location) failure.location = String(location);
    if (backtrace) failure.backtrace = String(backtrace);
    openModal({
      ...base,
      kind,
      signature: '',
      failure,
    });
  }

  function wireDom() {
    $('report-landing')?.addEventListener('click', () => openModal(null));
    $('report-fab')?.addEventListener('click', (e) => {
      e.stopPropagation();
      openModal(null);
    });
    $('report-close')?.addEventListener('click', closeModal);
    $('report-cancel')?.addEventListener('click', closeModal);
    $('report-done')?.addEventListener('click', closeModal);
    $('report-modal')?.addEventListener('click', (e) => {
      if (e.target === $('report-modal')) closeModal();
    });
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && open && !busy) {
        e.preventDefault();
        closeModal();
      }
    });
    $('report-desc')?.addEventListener('input', () => {
      updateCharCounts();
      updatePreview();
    });
    $('report-contact')?.addEventListener('input', updatePreview);
    $('report-opt-log')?.addEventListener('change', updatePreview);
    $('report-opt-film')?.addEventListener('change', updatePreview);
    $('report-opt-shot')?.addEventListener('change', onShotToggle);
    $('report-preview-btn')?.addEventListener('click', () => {
      const pre = $('report-preview');
      const btn = $('report-preview-btn');
      if (!pre || !btn) return;
      pre.hidden = !pre.hidden;
      btn.textContent = pre.hidden ? 'Preview JSON' : 'Hide JSON';
      if (!pre.hidden) {
        updatePreview();
        pre.scrollIntoView?.({ block: 'nearest' });
      }
    });
    $('report-send')?.addEventListener('click', sendReport);
    $('report-download')?.addEventListener('click', downloadBundle);
    $('report-copy-id')?.addEventListener('click', async () => {
      const id = $('report-id-value')?.textContent || '';
      if (!id) return;
      const btn = $('report-copy-id');
      try {
        await navigator.clipboard.writeText(id);
        if (btn) btn.textContent = 'Copied!';
      } catch {
        if (btn) btn.textContent = 'Copy manually';
      }
      setTimeout(() => {
        if (btn) btn.textContent = 'Copy ID';
      }, 2000);
    });
  }

  // Register globalThis.m2Report before wasm starts so panics/errors are never missed.
  globalThis.m2Report = {
    onFailure(payload) {
      let parsed = payload;
      if (typeof payload === 'string') {
        try {
          parsed = JSON.parse(payload);
        } catch {
          parsed = { kind: 'fatal_error', failure: { message: payload } };
        }
      }
      if (!parsed || typeof parsed !== 'object') return;
      if (parsed.kind === 'panic' || parsed.kind === 'fatal_error') {
        lastRustFailureAt = Date.now();
      }
      openModal(parsed);
    },
    openManual() {
      return openModal(null);
    },
    solvePow: solvePowWebCrypto,
  };

  window.addEventListener('error', (event) => {
    const loc = event.filename
      ? `${event.filename}:${event.lineno || 0}:${event.colno || 0}`
      : null;
    const bt = event.error && typeof event.error.stack === 'string' ? event.error.stack : null;
    const msg = event.message || (event.error ? String(event.error) : 'Uncaught script error');
    pushPageLog(`window error: ${msg}`);
    handleJsFailure('fatal_error', msg, loc, bt);
  });

  window.addEventListener('unhandledrejection', (event) => {
    const reason = event.reason;
    const msg = reason && reason.message ? reason.message : String(reason || 'Unhandled promise rejection');
    const bt = reason && typeof reason.stack === 'string' ? reason.stack : null;
    pushPageLog(`unhandled rejection: ${msg}`);
    handleJsFailure('fatal_error', msg, null, bt);
  });

  if (globalThis.GPUAdapter?.prototype?.requestDevice) {
    const origRequestDevice = GPUAdapter.prototype.requestDevice;
    GPUAdapter.prototype.requestDevice = function (...args) {
      const promise = origRequestDevice.apply(this, args);
      if (promise && typeof promise.then === 'function') {
        promise.then((device) => {
          if (device?.lost && typeof device.lost.then === 'function') {
            device.lost.then((info) => {
              if (!info || info.reason === 'destroyed') return;
              const reason = info.reason || 'unknown';
              const detail = info.message || 'WebGPU device lost';
              const msg = `WebGPU device lost (${reason}): ${detail}`;
              pushPageLog(msg);
              handleJsFailure('fatal_error', msg, 'webgpu:device.lost', null);
            });
          }
        }, () => {});
      }
      return promise;
    };
  }

  wireDom();

  return {
    attachWasm(exportsObj) {
      wasm = exportsObj;
      if (wasm?.client_version) {
        try {
          cachedVersion = wasm.client_version();
        } catch { /* keep default */ }
      }
    },
    pushPageLog,
    syncUi: updateFabVisibility,
    openManual: () => openModal(null),
  };
}
