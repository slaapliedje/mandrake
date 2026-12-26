const V = new URL(import.meta.url).search;
const codeUrl = (path) => new URL(path + V, import.meta.url).href;
const { installReporter } = await import(codeUrl('./js/mandrake-report.js'));
const params = new URLSearchParams(location.search);
const autoplay = ['autoplay', 'film', 'play', 'mesh', 'menu'].some((k) => params.has(k));
const tfl = params.get('game') === 'tfl';
const botsNote = document.getElementById('bots-note');
if (tfl && botsNote) botsNote.hidden = true;
let engineStarted = false;
const reporter = installReporter({
  getCanvas: () => document.getElementById('myth2'),
  getDefaultGame: () => (tfl ? 'tfl' : 'myth2'),
  isEngineStarted: () => engineStarted,
  isAutoplay: () => autoplay,
});

const {
  default: init,
  add_game_file, film_plugin_names, engine_tag_set, start_game, set_audio_rate, mix_audio,
  net_player_name, net_player_colors, set_net_player, install_conf, client_version,
  tfl_net_player_name, tfl_net_player_colors, set_tfl_net_player,
  report_context_json, last_recording_bytes, redact_report_text,
  compute_report_signature, detect_recording_game,
} = await import(codeUrl('./pkg/mandrake_web.js'));
const { M2WebAudio, unlockAudioContext, preferPlaybackAudioSession } = await import(
  codeUrl('./js/mandrake-web-audio.js')
);
const { installNet, ROOM_CODE_RE: ROOM_RE, sanitizeExtraArgs, sanitizeMetaserverParam } = await import(
  codeUrl('./js/mandrake-net-ws.js')
);
const { installTouchControls, parseTouchEnabled } = await import(
  codeUrl('./js/mandrake-touch.js')
);

const DIRS = ['tags', 'plugins', 'recordings', 'preferences', 'm3_maps'];
const OS_JUNK_FILES = new Set(['.ds_store', 'thumbs.db', 'desktop.ini']);
const isOsJunkFile = (name) => {
  const lower = name.toLowerCase();
  return OS_JUNK_FILES.has(lower) || lower.startsWith('._');
};
const isOsJunkDir = (name) => (name.startsWith('.') && name !== '.256') || name === '__MACOSX';
const HEAD = 128;
const film = params.get('film') ?? 'salvation_vic_new';
const play = params.get('play');
const mesh = params.get('mesh');
let menu = params.has('menu');
const metaserverCheck = sanitizeMetaserverParam(
  params.has('metaserver') ? params.get('metaserver') : null,
);
const metaserver = metaserverCheck.value;
const ROOM_WORDS = [
  'dwarf', 'thrall', 'wight', 'ghol', 'fetch', 'warlock', 'trow', 'maul',
  'berserk', 'heron', 'shade', 'mortar', 'gimble', 'willow', 'madrigal',
  'alric', 'firbolg', 'brethren', 'soulless', 'myrmidon',
];
if (tfl && params.has('room')) {
  const cleanQuery = new URLSearchParams(location.search);
  cleanQuery.delete('room');
  const qs = cleanQuery.toString();
  globalThis.history?.replaceState?.(
    null,
    '',
    location.pathname + (qs ? '?' + qs : '') + location.hash,
  );
}
const rawRoom = tfl ? null : params.get('room');
let room = rawRoom !== null && ROOM_RE.test(rawRoom)
  ? rawRoom.toLowerCase()
  : null;
const extraCheck = sanitizeExtraArgs(
  (params.get('args') ?? '').split(' ').filter(Boolean),
  location,
  tfl,
);
const extra = extraCheck.words;
const urlPolicyError = metaserverCheck.error || extraCheck.error;
const devGame = params.has('dev-game');
const SERVED = tfl
  ? { list: '/game/tfl/list', url: '/game/tfl/', opfs: 'served-tfl', ownOpfs: 'game-tfl', vfs: '/tfl/' }
  : { list: '/game/list', url: '/game/', opfs: 'served', ownOpfs: 'game', vfs: '/game/' };
const netPlayer = tfl
  ? { name: tfl_net_player_name, colors: tfl_net_player_colors, set: set_tfl_net_player }
  : { name: net_player_name, colors: net_player_colors, set: set_net_player };
async function servedDir(root, path, create) {
  const parts = path.split('/');
  const name = parts.pop();
  let dir = root;
  for (const p of parts) dir = await dir.getDirectoryHandle(p, { create });
  return { dir, name };
}

const $ = (id) => document.getElementById(id);
const statusEl = $('status');

const canvasConfigs = (window.m2CanvasConfigs = []);
const displayLine = () => {
  const q = (m) => matchMedia(m).matches;
  return `screen ${screen.width}x${screen.height}, colorDepth ${screen.colorDepth}, gamut `
    + `${q('(color-gamut: rec2020)') ? 'rec2020' : q('(color-gamut: p3)') ? 'p3' : 'srgb'}, `
    + `dynamic-range ${q('(dynamic-range: high)') ? 'high' : 'standard'}, `
    + `fullscreen ${document.fullscreenElement ? document.fullscreenElement.id || document.fullscreenElement.nodeName : 'no'}`;
};
if (globalThis.GPUCanvasContext) {
  const configure = GPUCanvasContext.prototype.configure;
  GPUCanvasContext.prototype.configure = function (config) {
    const c = this.canvas;
    const line = `canvas configure: ${c.id || 'offscreen'} ${c.width}x${c.height} ${config.format}, `
      + `colorSpace ${config.colorSpace ?? 'srgb'}, toneMapping ${config.toneMapping?.mode ?? 'standard'}, `
      + `alpha ${config.alphaMode ?? 'opaque'}, views [${[...(config.viewFormats ?? [])].join(',')}]; `
      + displayLine();
    canvasConfigs.push(line);
    console.log('[page] ' + line);
    return configure.call(this, config);
  };
}
document.addEventListener('fullscreenchange', () => console.log('[page] fullscreen change: ' + displayLine()));
const status = (s) => {
  statusEl.textContent += s + '\n';
  reporter.pushPageLog(s);
  console.log('[page] ' + s);
};

const PRESETS = {
  original: 'mandrake.original.toml',
  'retro-modern': 'mandrake.modernretro.toml',
};
async function installPreset(preset) {
  const name = PRESETS[preset];
  const r = await fetch(codeUrl('./' + name), { cache: 'no-store' });
  if (!r.ok) throw new Error(`${name}: ${r.status} ${r.statusText}`);
  install_conf(name, await r.text());
  return ['--conf', name];
}

const w = (hex) => [0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16) * 0x101);
const COLOURS = [
  ['Plum', [0x5998, 0x08f3, 0x2f4b]],
  ['Gold', [0xc424, 0x8cb2, 0x1a27]],
  ['Crimson', w('b01818')],
  ['Scarlet', w('e83a20')],
  ['Orange', w('e8801c')],
  ['Yellow', w('ecd22c')],
  ['Olive', w('6c7424')],
  ['Forest', w('1e5a26')],
  ['Green', w('3caa3c')],
  ['Teal', w('1c8282')],
  ['Sky', w('5aa8e8')],
  ['Blue', w('2048c8')],
  ['Navy', w('14205c')],
  ['Violet', w('7a3cb4')],
  ['Rose', w('e070a8')],
  ['Brown', w('6c4424')],
  ['Bone', w('e4dcc4')],
  ['Grey', w('808080')],
  ['Charcoal', w('303030')],
  ['Black', [0, 0, 0]],
];
const DEFAULT_CHOICES = {
  preset: 'retro-modern', name: '', primary: COLOURS[0][1], secondary: COLOURS[1][1],
};

const STORE = 'myth2.landing';
function loadChoices() {
  try {
    const c = JSON.parse(localStorage.getItem(STORE) ?? 'null');
    if (c && typeof c === 'object') {
      const rgb = (v, d) => (Array.isArray(v) && v.length === 3
        && v.every((n) => Number.isInteger(n) && n >= 0 && n <= 0xffff) ? v : d);
      return {
        preset: PRESETS[c.preset] ? c.preset : DEFAULT_CHOICES.preset,
        name: typeof c.name === 'string' ? c.name : '',
        primary: rgb(c.primary, DEFAULT_CHOICES.primary),
        secondary: rgb(c.secondary, DEFAULT_CHOICES.secondary),
        saved: true,
      };
    }
  } catch {  }
  return { ...DEFAULT_CHOICES, saved: false };
}
function saveChoices(c) {
  try {
    localStorage.setItem(STORE, JSON.stringify({
      preset: c.preset, name: c.name, primary: c.primary, secondary: c.secondary,
    }));
  } catch {  }
}

if (devGame || params.has('post-log')) {
  for (const level of ['log', 'warn', 'error']) {
    const original = console[level].bind(console);
    console[level] = (...a) => {
      original(...a);
      fetch('/log', { method: 'POST', body: a.map(String).join(' ') }).catch(() => {});
    };
  }
  addEventListener('error', (e) => console.error('[page] error: ' + e.message));
  let rafs = 0;
  const raf = () => { rafs += 1; requestAnimationFrame(raf); };
  requestAnimationFrame(raf);
  setInterval(() => {
    console.log(`[page] alive, ${rafs} animation frames, sound ${audioMixed} frames mixed,`
      + ` peak ${audioPeak.toFixed(3)}`);
    rafs = 0; audioPeak = 0; audioMixed = 0;
  }, 5000);
  document.addEventListener('visibilitychange',
    () => console.log('[page] visibility: ' + document.visibilityState));
  for (const type of ['keydown', 'keyup', 'pointerdown', 'pointerup']) {
    addEventListener(type, (e) => console.log(`[page] ${type} ${e.key ?? e.button}`
      + ` at ${e.clientX ?? ''},${e.clientY ?? ''} on ${e.target.id || e.target.nodeName}`), true);
  }
  addEventListener('unhandledrejection', (e) => console.error('[page] rejection: ' + e.reason));
}

const mb = (n) => (n / 1e6).toFixed(1) + ' MB';
function progress(phase, done, total, detail) {
  $('progress').hidden = false;
  $('phase').textContent = phase;
  const pct = total > 0 ? Math.min(100, Math.floor((done / total) * 100)) : 100;
  $('percent').textContent = pct + '%';
  $('fill').style.width = pct + '%';
  $('bytes').textContent = detail ?? (total > 0 ? `${mb(done)} of ${mb(total)}` : '');
}

async function fetchBytes(url, size, onBytes) {
  const r = await fetch(url, { cache: 'no-store' });
  if (!r.ok) throw new Error(`${decodeURIComponent(url)}: HTTP ${r.status}`);
  if (!r.body) {
    const b = new Uint8Array(await r.arrayBuffer());
    onBytes(b.byteLength);
    return b;
  }
  let out = new Uint8Array(Math.max(size, 1));
  let n = 0;
  const reader = r.body.getReader();
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    if (n + value.byteLength > out.byteLength) {
      const grown = new Uint8Array(Math.max(out.byteLength * 2, n + value.byteLength));
      grown.set(out.subarray(0, n));
      out = grown;
    }
    out.set(value, n);
    n += value.byteLength;
    onBytes(value.byteLength);
  }
  if (n !== size) throw new Error(`${decodeURIComponent(url)}: ${n} bytes of ${size}`);
  return out.byteLength === n ? out : out.slice(0, n);
}

async function fromHandle(root) {
  const files = new Map();
  const includeReco = params.has('film');
  for await (const [topName, dirHandle] of root.entries()) {
    if (dirHandle.kind !== 'directory') continue;
    const top = DIRS.find((d) => d === topName.toLowerCase());
    if (!top) continue;
    for await (const [name, h] of dirHandle.entries()) {
      if (h.kind === 'file') {
        if (isOsJunkFile(name)) continue;
        const f = await h.getFile();
        files.set(top + '/' + name, { size: f.size, file: async () => h.getFile() });
      } else if (top === 'tags' && h.kind === 'directory') {
        const sub = name.toLowerCase();
        if (sub === 'plugins') {
          for await (const [pName, pHandle] of h.entries()) {
            if (pHandle.kind !== 'file' || pName.startsWith('.') || isOsJunkFile(pName)) continue;
            const f = await pHandle.getFile();
            files.set('tags/plugins/' + pName, { size: f.size, file: async () => pHandle.getFile() });
          }
        } else if (sub === 'local') {
          for await (const [groupName, groupHandle] of h.entries()) {
            if (groupHandle.kind !== 'directory' || isOsJunkDir(groupName)) continue;
            if (groupName.toLowerCase() === 'reco' && !includeReco) continue;
            for await (const [itemName, itemHandle] of groupHandle.entries()) {
              if (itemHandle.kind !== 'file' || isOsJunkFile(itemName)) continue;
              const f = await itemHandle.getFile();
              files.set('tags/Local/' + groupName + '/' + itemName, {
                size: f.size,
                file: async () => itemHandle.getFile(),
              });
            }
          }
        }
      }
    }
  }
  return files;
}

function fromInput(list) {
  const files = new Map();
  const includeReco = params.has('film');
  for (const f of list) {
    const parts = f.webkitRelativePath.split('/').slice(1);
    if (parts.length < 2) continue;
    const top = DIRS.find((d) => d === parts[0].toLowerCase());
    if (!top) continue;
    const leaf = parts[parts.length - 1];
    if (isOsJunkFile(leaf)) continue;
    if (parts.length === 2) {
      files.set(top + '/' + leaf, { size: f.size, file: async () => f });
    } else if (top === 'tags' && parts.length === 3 && parts[1].toLowerCase() === 'plugins') {
      if (!leaf.startsWith('.')) {
        files.set('tags/plugins/' + leaf, { size: f.size, file: async () => f });
      }
    } else if (top === 'tags' && parts.length === 4 && parts[1].toLowerCase() === 'local') {
      const group = parts[2];
      if (isOsJunkDir(group)) continue;
      if (group.toLowerCase() === 'reco' && !includeReco) continue;
      files.set('tags/Local/' + group + '/' + leaf, { size: f.size, file: async () => f });
    }
  }
  return files;
}

async function fromDevServer() {
  const list = await (await fetch('/dev-game/list')).json();
  const files = new Map();
  for (const { path, size } of list) {
    const url = '/dev-game/' + path.split('/').map(encodeURIComponent).join('/');
    files.set(path, {
      size,
      file: async () => (await fetch(url)).blob(),
      bytes: (onBytes) => fetchBytes(url, size, onBytes),
      head: async (n) => (await fetch(url + '?head=' + n)).arrayBuffer(),
    });
  }
  return files;
}

async function fromServer(list) {
  const t0 = performance.now();
  progress('Checking the stored game data', 0, list.length, `${list.length} files`);
  const root = await navigator.storage.getDirectory();
  const served = await root.getDirectoryHandle(SERVED.opfs, { create: true });
  let versions = {};
  try {
    const f = await (await served.getFileHandle('versions.json')).getFile();
    versions = JSON.parse(await f.text());
  } catch { versions = {}; }
  const saveVersions = async () => {
    const out = await (await served.getFileHandle('versions.json', { create: true })).createWritable();
    await out.write(JSON.stringify(versions));
    await out.close();
  };
  if (navigator.storage.persist) navigator.storage.persist().catch(() => {});
  const files = new Map();
  const missing = [];
  let checked = 0;
  for (const entry of list) {
    const { path, size, version } = entry;
    const { dir, name } = await servedDir(served, path, true);
    let handle = null;
    if (versions[path] === version) {
      try {
        handle = await dir.getFileHandle(name);
        if ((await handle.getFile()).size !== size) handle = null;
      } catch { handle = null; }
    }
    if (handle) {
      const h = handle;
      files.set(path, { size, file: async () => h.getFile() });
    } else {
      missing.push({ ...entry, dir, name });
    }
    checked += 1;
    progress('Checking the stored game data', checked, list.length, `${checked} of ${list.length} files`);
  }
  const total = missing.reduce((n, e) => n + e.size, 0);
  let done = 0;
  for (const [i, { path, size, version, dir, name }] of missing.entries()) {
    const phase = `Downloading the game data (${i + 1} of ${missing.length})`;
    const show = () => progress(phase, done, total, `${mb(done)} of ${mb(total)} · ${path}`);
    show();
    const url = SERVED.url + path.split('/').map(encodeURIComponent).join('/');
    const bytes = await fetchBytes(url, size, (n) => { done += n; show(); });
    const handle = await dir.getFileHandle(name, { create: true });
    const out = await handle.createWritable();
    await out.write(bytes);
    await out.close();
    versions[path] = version;
    await saveVersions();
    files.set(path, { size, file: async () => handle.getFile() });
  }
  const listed = new Set(list.map((e) => e.path));
  for (const path of Object.keys(versions)) {
    if (listed.has(path)) continue;
    try {
      const { dir, name } = await servedDir(served, path, false);
      await dir.removeEntry(name);
    } catch {  }
    delete versions[path];
  }
  await saveVersions();
  status(`game data: ${missing.length} files fetched (${(total / 1e6).toFixed(0)} MB),`
    + ` ${list.length - missing.length} from the browser's storage, in`
    + ` ${((performance.now() - t0) / 1000).toFixed(1)} s`);
  return files;
}

async function servedList(url = SERVED.list) {
  try {
    const r = await fetch(url, { cache: 'no-store' });
    if (!r.ok || !(r.headers.get('content-type') ?? '').startsWith('application/json')) return null;
    const list = await r.json();
    return Array.isArray(list) && list.length ? list : null;
  } catch { return null; }
}

async function fetchRoomsEnabled() {
  if (tfl) return false;
  try {
    const r = await fetch('/healthz', { cache: 'no-store' });
    if (!r.ok || !(r.headers.get('content-type') ?? '').startsWith('application/json')) return false;
    const data = await r.json();
    return Boolean(data && data.rooms === true);
  } catch { return false; }
}

function randomRoomCode() {
  const buf = new Uint32Array(2);
  if (globalThis.crypto?.getRandomValues) {
    crypto.getRandomValues(buf);
  } else {
    buf[0] = Math.floor(Math.random() * 0xffffffff);
    buf[1] = Math.floor(Math.random() * 0xffffffff);
  }
  const word = ROOM_WORDS[buf[0] % ROOM_WORDS.length];
  const num = 1000 + (buf[1] % 9000);
  return `${word}-${num}`;
}

async function copyText(text) {
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {  }
  }
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.setAttribute('readonly', '');
  ta.style.position = 'fixed';
  ta.style.opacity = '0';
  document.body.append(ta);
  ta.select();
  let ok = false;
  try { ok = document.execCommand('copy'); } catch { ok = false; }
  ta.remove();
  return ok;
}

function initRoomBox() {
  const box = $('room-box');
  const input = $('room-input');
  const randomBtn = $('room-random');
  const copyBtn = $('room-copy');
  const previewUrl = $('room-preview-url');
  const roomError = $('room-error');
  let copyTimer = null;
  const noteShown = Boolean(room);

  const inviteUrl = (code) => `${location.origin}/join/${code}`;
  const setValidationError = (msg) => {
    if (msg) {
      input.setAttribute('aria-invalid', 'true');
      roomError.textContent = msg;
      roomError.hidden = false;
    } else {
      input.removeAttribute('aria-invalid');
      roomError.textContent = '';
      roomError.hidden = true;
    }
  };
  const sync = (showInvalid) => {
    const raw = input.value.trim();
    if (!raw) {
      room = null;
      previewUrl.textContent = inviteUrl('lobby');
      setValidationError('');
      if (noteShown) $('room-note').hidden = true;
      return true;
    }
    if (!ROOM_RE.test(raw)) {
      room = null;
      previewUrl.textContent = inviteUrl('lobby');
      if (showInvalid) {
        setValidationError('Use 3–24 letters, digits, _ or -, or leave blank for public lobby.');
      } else {
        setValidationError('');
      }
      if (noteShown) $('room-note').hidden = true;
      return false;
    }
    room = raw.toLowerCase();
    previewUrl.textContent = inviteUrl(room);
    setValidationError('');
    if (noteShown) {
      $('room-note').hidden = false;
      $('room-note-title').textContent = `Joining Room "${room}"`;
    }
    return true;
  };

  box.hidden = false;
  input.value = room ?? '';
  sync(false);

  input.addEventListener('input', () => {
    const raw = input.value.trim();
    const badChars = raw.length > 0 && !/^[a-zA-Z0-9_-]*$/.test(raw);
    sync(badChars);
  });
  input.addEventListener('blur', () => {
    if (input.value.trim().length > 0) sync(true);
  });
  randomBtn.addEventListener('click', () => {
    const code = randomRoomCode();
    input.value = code;
    sync(false);
    $('error').hidden = true;
  });
  copyBtn.addEventListener('click', async () => {
    const raw = input.value.trim();
    if (raw && !ROOM_RE.test(raw)) {
      sync(true);
      input.focus();
      return;
    }
    const target = raw ? raw.toLowerCase() : 'lobby';
    input.value = target;
    sync(false);
    const ok = await copyText(inviteUrl(target));
    if (copyTimer) clearTimeout(copyTimer);
    copyBtn.textContent = ok ? 'Copied!' : 'Copy failed';
    copyBtn.classList.toggle('copied', ok);
    copyTimer = setTimeout(() => {
      copyBtn.textContent = 'Copy Invite Link';
      copyBtn.classList.remove('copied');
      copyTimer = null;
    }, 1800);
  });

  return () => sync(true);
}

async function opfsGame(create) {
  const root = await navigator.storage.getDirectory();
  return root.getDirectoryHandle(SERVED.ownOpfs, { create });
}

async function fromOpfs() {
  try {
    const files = await fromHandle(await opfsGame(false));
    return files.size ? files : null;
  } catch { return null; }
}

function resolveTflFilmPath(files, name) {
  const lower = name.toLowerCase();
  for (const p of files.keys()) {
    if (/^tags\/local\/reco\//i.test(p) && p.slice(p.lastIndexOf('/') + 1).toLowerCase() === lower) {
      return p;
    }
  }
  for (const p of files.keys()) {
    if (p.startsWith('recordings/') && p.slice('recordings/'.length).toLowerCase() === lower) {
      return p;
    }
  }
  return null;
}

async function needed(files) {
  const names = (dir) => [...files.keys()].filter((p) => p.startsWith(dir + '/'))
    .map((p) => p.slice(dir.length + 1)).sort();
  if (tfl) {
    const isReco = (p) => /^tags\/local\/reco\//i.test(p);
    const base = [...files.keys()].filter((p) => !isReco(p) && !p.startsWith('recordings/'));
    if (!play && !mesh && params.has('film')) {
      const found = resolveTflFilmPath(files, film);
      if (!found) throw new Error('no TFL film ' + film + ' in the folder');
      base.push(found);
    }
    return base.sort();
  }
  if (menu) {
    return [...files.keys()].filter((p) => !p.startsWith('recordings/')).sort();
  }
  const filmPath = 'recordings/' + film + '.m2rec';
  let filmPlugins = [];
  if (!play && !mesh) {
    if (!files.has(filmPath)) throw new Error('no ' + filmPath + ' in the folder');
    const bytes = new Uint8Array(await (await files.get(filmPath).file()).arrayBuffer());
    filmPlugins = film_plugin_names(bytes);
  }
  const plugins = names('plugins');
  const heads = new Uint8Array(plugins.length * HEAD);
  for (const [i, n] of plugins.entries()) {
    const f = files.get('plugins/' + n);
    const head = f.head ? await f.head(HEAD) : await (await f.file()).slice(0, HEAD).arrayBuffer();
    heads.set(new Uint8Array(head), i * HEAD);
  }
  const pref = files.get('preferences/metaserver plugin');
  const metaserver = pref ? new Uint8Array(await (await pref.file()).arrayBuffer()) : undefined;
  const order = engine_tag_set(names('tags'), plugins, heads, filmPlugins, metaserver);
  const unity = plugins.filter((n) => /^Patch 1\.[45] Unity$/.test(n)).map((n) => 'plugins/' + n);
  const want = new Set([...order, ...unity, ...names('tags').map((n) => 'tags/' + n),
    ...names('preferences').map((n) => 'preferences/' + n),
    ...names('m3_maps').map((n) => 'm3_maps/' + n)]);
  if (!play && !mesh) want.add(filmPath);
  return [...want].filter((p) => files.has(p));
}

async function keep(files, paths) {
  const root = await navigator.storage.getDirectory();
  try {
    await root.removeEntry(SERVED.ownOpfs, { recursive: true });
  } catch {  }
  const game = await root.getDirectoryHandle(SERVED.ownOpfs, { create: true });
  for await (const [entryName] of game.entries()) {
    await game.removeEntry(entryName, { recursive: true });
  }
  const total = paths.reduce((n, p) => n + files.get(p).size, 0);
  let done = 0;
  for (const p of paths) {
    progress('Keeping your folder in this browser', done, total);
    const { dir, name } = await servedDir(game, p, true);
    const out = await (await dir.getFileHandle(name, { create: true })).createWritable();
    await out.write(await files.get(p).file());
    await out.close();
    done += files.get(p).size;
  }
}

async function run(files, picked, words0) {
  const t0 = performance.now();
  const paths = await needed(files);
  const total = paths.reduce((n, p) => n + files.get(p).size, 0);
  status(`${paths.length} files, ${(total / 1e6).toFixed(0)} MB: ${paths.join(', ')}`);
  if (picked) {
    await keep(files, paths);
    status(`kept in the browser's storage in ${((performance.now() - t0) / 1000).toFixed(1)} s`);
  }
  const t1 = performance.now();
  let done = 0;
  for (const [i, p] of paths.entries()) {
    const f = files.get(p);
    const phase = `Loading the game data (${i + 1} of ${paths.length})`;
    progress(phase, done, total, `${mb(done)} of ${mb(total)} · ${p}`);
    const bytes = f.bytes
      ? await f.bytes((n) => { done += n; progress(phase, done, total, `${mb(done)} of ${mb(total)} · ${p}`); })
      : new Uint8Array(await (await f.file()).arrayBuffer());
    if (!f.bytes) done += f.size;
    add_game_file(SERVED.vfs + p, bytes);
  }
  status(`read in ${((performance.now() - t1) / 1000).toFixed(1)} s`);
  const words = tfl ? ['--game', 'tfl', '--tfl-data', '/tfl']
    : ['--archive', '/game/tags/small install'];
  if (tfl) {
    if (play) words.push('--play', play);
    else if (mesh) words.push('--mesh', mesh);
    else if (params.has('film')) {
      const found = resolveTflFilmPath(files, film);
      words.push('--replay', SERVED.vfs + (found ?? ('tags/Local/RECO/' + film)));
    }
  } else if (play) words.push('--play', play);
  else if (mesh) words.push('--mesh', mesh);
  else if (!menu) words.push('--replay', '/game/recordings/' + film + '.m2rec');
  const hasMetaserverArg = extra.some(
    (w) => w === '--metaserver-host' || w.startsWith('--metaserver-host='),
  );
  if (metaserver && !hasMetaserverArg) words.push('--metaserver-host', metaserver);
  const hasRoomArg = extra.some((w) => w === '--room' || w.startsWith('--room='));
  if (room && !hasRoomArg) words.push('--room', room);
  if (!tfl && paths.some((p) => p.startsWith('m3_maps/')) && !extra.includes('--experimental-m3-maps')) {
    words.push('--experimental-m3-maps');
  }
  words.push(...words0, ...extra);
  status('start: ' + words.join(' '));
  progress('Starting the game', 1, 1, '');
  await startAudio();
  engineStarted = true;
  start_game(words);
  $('landing').hidden = !params.has('keep-status');
  reporter.syncUi();
  touchControls.syncUi();
  const canvas = $('myth2');
  canvas.addEventListener('contextmenu', (e) => e.preventDefault());
  canvas.focus();
}

const traceAudio = devGame || params.has('post-log');
let audioPeak = 0;
let audioMixed = 0;
let pendingAudioContext = null;

function primePendingAudio() {
  if (params.has('mute')) return null;
  if (pendingAudioContext && pendingAudioContext.state === 'closed') {
    pendingAudioContext = null;
  }
  if (!pendingAudioContext) {
    const Ctx = window.AudioContext || window.webkitAudioContext;
    if (!Ctx) return null;
    try {
      preferPlaybackAudioSession();
      pendingAudioContext = new Ctx({ latencyHint: 'interactive' });
    } catch {
      return null;
    }
  }
  unlockAudioContext(pendingAudioContext);
  return pendingAudioContext;
}

function closePendingAudio() {
  if (!pendingAudioContext) return;
  const ctx = pendingAudioContext;
  pendingAudioContext = null;
  if (ctx.state !== 'closed') {
    try {
      const res = ctx.close();
      if (res && typeof res.catch === 'function') res.catch(() => {});
    } catch {
    }
  }
}

async function startAudio() {
  if (params.has('mute')) {
    closePendingAudio();
    return;
  }
  const game = {
    set_audio_sample_rate: (rate) => set_audio_rate(rate),
    mix_audio: (block) => {
      if (mix_audio(block) && traceAudio) {
        audioMixed += block.length / 2;
        for (const v of block) audioPeak = Math.max(audioPeak, Math.abs(v));
      }
    },
  };
  const precreated = pendingAudioContext && pendingAudioContext.state !== 'closed'
    ? pendingAudioContext
    : null;
  pendingAudioContext = null;
  try {
    const audio = await M2WebAudio.attach(game, {
      workletUrl: codeUrl('./js/mandrake-audio-worklet.js'),
      context: precreated ?? undefined,
    });
    const sessionType = navigator.audioSession?.type;
    const sessionInfo = sessionType ? `, session=${sessionType}` : '';
    status(`audio: ${audio.mode}, ${audio.context.sampleRate} Hz, ${audio.context.state}${sessionInfo}`);
  } catch (e) {
    if (precreated && precreated.state !== 'closed') {
      try {
        const res = precreated.close();
        if (res && typeof res.catch === 'function') res.catch(() => {});
      } catch {
      }
    }
    status('audio: none (' + e.message + ')');
  }
}

globalThis.m2Quit = () => {
  const q = new URLSearchParams(location.search);
  for (const k of ['autoplay', 'film', 'play', 'mesh', 'menu', 'args']) q.delete(k);
  const s = q.toString().replace(/=(&|$)/g, '$1');
  setTimeout(() => location.replace(location.pathname + (s ? '?' + s : '')), 50);
};

const same = (a, b) => a.length >= 3 && b.length >= 3 && a[0] === b[0] && a[1] === b[1] && a[2] === b[2];
const css = ([r, g, b]) => `rgb(${r >> 8}, ${g >> 8}, ${b >> 8})`;

function swatches(id, chosen, onPick) {
  const box = $(id);
  const label = $(id + '-name');
  box.textContent = '';
  const list = COLOURS.some(([, c]) => same(c, chosen)) ? COLOURS
    : [['Your colour from the game', chosen], ...COLOURS];
  const buttons = list.map(([name, c]) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'swatch';
    b.style.background = css(c);
    b.title = name;
    b.setAttribute('role', 'radio');
    b.setAttribute('aria-label', name);
    b.dataset.colour = c.join(',');
    b.onclick = () => select(b, name, c);
    box.append(b);
    return [b, name, c];
  });
  function select(b, name, c) {
    for (const [o] of buttons) o.setAttribute('aria-checked', String(o === b));
    label.textContent = name;
    onPick(c);
  }
  const [b, name, c] = buttons.find(([, , c]) => same(c, chosen));
  select(b, name, c);
}

function showGames(choices, tflServed) {
  for (const r of document.querySelectorAll('input[name="game"]')) {
    r.checked = r.value === (tfl ? 'tfl' : 'myth2');
    if (r.value === 'tfl' && !tflServed) {
      $('tfl-note').textContent = 'The 1.5 game: choose your own Fallen Lords folder.';
    }
    r.onchange = () => {
      readChoices(choices);
      saveChoices(choices);
      const q = new URLSearchParams(location.search);
      if (r.value === 'tfl') {
        q.set('game', 'tfl');
        q.delete('room');
      } else {
        q.delete('game');
      }
      const s = q.toString();
      location.replace(location.pathname + (s ? '?' + s : ''));
    };
  }
}

function showChoices(c) {
  for (const r of document.querySelectorAll('input[name="preset"]')) r.checked = r.value === c.preset;
  $('name').value = c.name;
  swatches('primary', c.primary, (v) => { c.primary = v; });
  swatches('secondary', c.secondary, (v) => { c.secondary = v; });
}

function readChoices(c) {
  c.preset = document.querySelector('input[name="preset"]:checked')?.value ?? DEFAULT_CHOICES.preset;
  c.name = $('name').value.replace(/[^\x20-\x7e]/g, '').trim().slice(0, 31);
  $('name').value = c.name;
  return c;
}

const coarsePointer = () => Boolean(globalThis.matchMedia?.('(pointer: coarse)').matches);
const touchControls = installTouchControls({
  canvas: $('myth2'),
  enabled: parseTouchEnabled(location.search, coarsePointer()),
  isGameActive: () => engineStarted && $('landing').hidden,
  isModalOpen: () => !$('report-modal').hidden,
});
const clientCaps = () => ({
  gpu: navigator.gpu ? '1' : '0',
  opfs: navigator.storage?.getDirectory ? '1' : '0',
  touch: coarsePointer() ? '1' : '0',
});

function showError(e) {
  closePendingAudio();
  const msg = e && e.message ? e.message : String(e);
  status('error: ' + msg);
  console.error(e);
  if (!autoplay && !devGame) {
    const cleanErr = msg.replace(/[^\x20-\x7e]/g, ' ').replace(/\s+/g, ' ').trim().slice(0, 120);
    const q = new URLSearchParams({
      stage: engineStarted ? 'start' : 'load',
      game: tfl ? 'tfl' : 'myth2',
      ...clientCaps(),
      err: cleanErr,
    });
    fetch('/launch-error?' + q, { method: 'POST', keepalive: true }).catch(() => {});
  }
  $('landing').hidden = false;
  reporter.syncUi();
  touchControls.syncUi();
  $('error').hidden = false;
  $('error').textContent = (engineStarted ? 'The game could not start: ' : 'Could not load the game data: ')
    + msg;
  $('phase').textContent = 'Stopped';
  const play = $('play');
  play.disabled = false;
  play.textContent = 'Retry';
}

function missingNeeds() {
  if (!window.isSecureContext) {
    return {
      reason: 'insecure',
      title: 'Open this page over https',
      text: `This page was opened over plain http (${location.origin}). Browsers give the game its `
        + 'storage and WebGPU only on a secure page, so it cannot run from here. Open the site\'s '
        + 'https address instead (or http://localhost on the machine that runs the server).',
    };
  }
  if (!navigator.gpu) {
    return {
      reason: 'no-webgpu',
      title: 'This browser has no WebGPU',
      text: 'The game draws with WebGPU, which this browser does not offer (or has turned off). '
        + 'Use a recent Chrome, Edge or Chromium on a computer; Firefox and Safari do not run '
        + 'the game yet.',
    };
  }
  if (!navigator.storage?.getDirectory) {
    return {
      reason: 'no-opfs',
      title: 'This browser has no file storage',
      text: 'The game keeps its data in the browser\'s storage (OPFS), which this browser does '
        + 'not offer. Use a recent Chrome, Edge or Chromium.',
    };
  }
  return null;
}

function showNeeds(need) {
  status('cannot run: ' + need.title);
  if (!autoplay && !devGame) {
    const q = new URLSearchParams({ reason: need.reason ?? 'unknown', ...clientCaps() });
    fetch('/needs?' + q, { method: 'POST', keepalive: true }).catch(() => {});
  }
  $('needs-title').textContent = need.title;
  $('needs-text').textContent = need.text;
  $('needs').hidden = false;
  $('bots-note').hidden = true;
  $('choices').hidden = true;
  $('links').hidden = true;
}

try {
  await init({ module_or_path: codeUrl('./pkg/mandrake_web_bg.wasm') });
  reporter.attachWasm({
    client_version,
    report_context_json,
    last_recording_bytes,
    redact_report_text,
    compute_report_signature,
    detect_recording_game,
  });
  $('version').textContent = 'Version ' + client_version();
  const need = missingNeeds();
  if (need) {
    showNeeds(need);
    throw null;
  }
  installNet();
  if (tfl) {
    $('bots-note').hidden = true;
    document.title = 'Myth: The Fallen Lords';
    document.querySelector('#landing h1').textContent = 'Myth: The Fallen Lords';
    $('link-own-anchor').href = '?game=tfl&own';
    $('link-own-anchor').textContent = 'Use your own Myth: The Fallen Lords folder instead.';
    $('own-folder-label').innerHTML = 'Myth: The Fallen Lords folder (the one with <code>tags</code>)';
  }
  const [list, roomsEnabled] = await Promise.all([
    devGame || params.has('own') ? Promise.resolve(null) : servedList(),
    !autoplay && !tfl ? fetchRoomsEnabled() : Promise.resolve(false),
  ]);
  const m3MapsServed = !tfl && Array.isArray(list) && list.some((e) => e.path.startsWith('m3_maps/'));
  if (urlPolicyError) {
    showError(new Error(urlPolicyError));
  } else if (rawRoom !== null && !room) {
    showError(new Error('Invalid room code in URL (expected 3..24 letters, digits, _ or -).'));
  } else if (room) {
    $('room-note').hidden = false;
    $('room-note-title').textContent = `Joining Room "${room}"`;
    $('room-note-text').textContent = 'Click Play to connect straight to this room lobby.';
  }
  const validateRoom = !autoplay && !tfl && (roomsEnabled || Boolean(room)) ? initRoomBox() : null;
  if (m3MapsServed) {
    $('m3-demo-note').hidden = false;
    $('game-fieldset').hidden = true;
  }
  const stored = devGame || list ? null : await fromOpfs();
  const source = devGame ? fromDevServer
    : list ? () => fromServer(list)
      : stored ? async () => stored
        : null;
  if (list) $('link-own').hidden = false;
  if (!devGame && !list) {
    $('link-own-folder').hidden = false;
    if (stored) $('forget').hidden = false;
  }
  $('forget').onclick = async () => {
    try { await (await navigator.storage.getDirectory()).removeEntry(SERVED.ownOpfs, { recursive: true }); } catch {  }
    location.reload();
  };

  if (autoplay && !urlPolicyError) {
    if (list && !play && !mesh && !params.has('film')) menu = true;
    if (devGame) status('dev game');
    if (!source) throw new Error('no game data: open the page without ?autoplay to choose a folder');
    await run(await source(), false, []);
  } else {
    menu = true;
    const choices = loadChoices();
    const gameName = netPlayer.name(PRESETS[choices.preset]);
    const gameColours = netPlayer.colors(PRESETS[choices.preset]);
    if (gameName) {
      choices.name = gameName.replace(/[^\x20-\x7e]/g, '');
      choices.primary = gameColours.slice(0, 3);
      choices.secondary = gameColours.slice(4, 7);
    } else if (!choices.saved) {
      choices.primary = gameColours.slice(0, 3);
      choices.secondary = gameColours.slice(4, 7);
    }
    showChoices(choices);
    if (!m3MapsServed) {
      showGames(choices, tfl ? !!list : !!(await servedList('/game/tfl/list')));
    }
    const playButton = $('play');
    playButton.disabled = false;
    playButton.textContent = 'Play';
    const input = $('pick-input');
    let busy = false;
    const go = async (getFiles, picked) => {
      primePendingAudio();
      busy = true;
      playButton.disabled = true;
      playButton.textContent = 'Loading…';
      $('error').hidden = true;
      try {
        readChoices(choices);
        saveChoices(choices);
        const launch = new URLSearchParams({
          preset: choices.preset,
          name: choices.name,
          game: tfl ? 'tfl' : 'myth2',
          ...clientCaps(),
        });
        fetch('/launch?' + launch, { method: 'POST', keepalive: true }).catch(() => {});
        const presetWords = await installPreset(choices.preset);
        netPlayer.set(choices.name, [...choices.primary, 0, ...choices.secondary, 0],
          PRESETS[choices.preset]);
        status(`preset ${choices.preset} (${PRESETS[choices.preset]}), name "${choices.name}"`);
        await run(await getFiles(), picked, presetWords);
      } catch (e) {
        showError(e);
      } finally {
        busy = false;
      }
    };
    input.onchange = () => go(async () => fromInput(input.files), true);
    $('choices').onsubmit = (e) => {
      e.preventDefault();
      if (busy) return;
      if (engineStarted) { location.reload(); return; }
      if (validateRoom && !validateRoom()) {
        $('room-input').focus();
        return;
      }
      if (source) {
        go(source, false);
      } else if (window.showDirectoryPicker) {
        primePendingAudio();
        window.showDirectoryPicker({ mode: 'read' })
          .then((root) => go(() => fromHandle(root), true))
          .catch((err) => {
            if (err.name === 'AbortError') closePendingAudio();
            else showError(err);
          });
      } else {
        primePendingAudio();
        input.click();
      }
    };
  }
} catch (e) {
  if (e !== null) showError(e);
}
