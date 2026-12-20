export const WS_PATH = '/myth2-ws';
export const ROOM_CODE_RE = /^[a-zA-Z0-9_-]{3,24}$/;
const MAX_RECV_BYTES = 8 * 1024 * 1024;

const RESTRICTED_PUBLIC_FLAGS = new Set([
  '--metaserver-host',
  '--metaserver-port',
  '--net-join',
  '--net-host',
  '--open-url',
  '--plugin-registry',
  '--allow-insecure-invite-http',
]);

function extractHostname(loc) {
  if (!loc) return '';
  let raw = String(loc.hostname || '').trim();
  if (!raw && loc.host) {
    const authority = String(loc.host).trim();
    if (authority.startsWith('[')) {
      const end = authority.indexOf(']');
      raw = end > 1 ? authority.slice(1, end) : '';
    } else {
      const idx = authority.indexOf(':');
      raw = idx >= 0 ? authority.slice(0, idx) : authority;
    }
  }
  if (raw.startsWith('[') && raw.endsWith(']')) {
    raw = raw.slice(1, -1);
  }
  return raw.toLowerCase();
}

export function isLocalDevOrigin(loc = globalThis.location) {
  if (!loc) return true;
  const host = extractHostname(loc);
  if (!host) return false;
  return (
    host === 'localhost'
    || host === '127.0.0.1'
    || host === '::1'
    || host.endsWith('.localhost')
  );
}

export function sanitizeMetaserverParam(raw, loc = globalThis.location) {
  if (raw === null || raw === undefined) {
    return { value: null, error: null };
  }
  const trimmed = String(raw).trim();
  if (trimmed === '') {
    return { value: '/metaserver-ws', error: null };
  }
  if (/[\x00-\x20\x7f\\]/.test(trimmed) || trimmed.startsWith('//')) {
    return { value: null, error: 'Invalid ?metaserver= URL parameter.' };
  }
  if (!isLocalDevOrigin(loc)) {
    if (
      !trimmed.startsWith('/')
      || trimmed.includes('://')
      || trimmed.includes('?')
      || trimmed.includes('#')
      || trimmed.split('/').some((seg) => seg === '.' || seg === '..')
    ) {
      return {
        value: null,
        error: 'On public web origins, ?metaserver= must be a same-origin path (such as /metaserver-ws).',
      };
    }
  }
  return { value: trimmed, error: null };
}

export function sanitizeExtraArgs(words, loc = globalThis.location, isTfl = false) {
  const input = Array.isArray(words) ? words : [];
  const localDev = isLocalDevOrigin(loc);
  const out = [];
  for (let i = 0; i < input.length; i += 1) {
    const w = String(input[i]);
    const eq = w.indexOf('=');
    const flag = eq >= 0 ? w.slice(0, eq) : w;
    if (!localDev && RESTRICTED_PUBLIC_FLAGS.has(flag)) {
      return {
        words: [],
        error: `Flag ${flag} in ?args= is disabled on public web origins.`,
      };
    }
    if (flag === '--room') {
      const val = eq >= 0 ? w.slice(eq + 1) : (i + 1 < input.length ? String(input[++i]) : '');
      if (isTfl) {
        continue;
      }
      if (!ROOM_CODE_RE.test(val)) {
        return {
          words: [],
          error: 'Invalid --room code in ?args= (expected 3..24 letters, digits, _ or -).',
        };
      }
      out.push('--room', val.toLowerCase());
      continue;
    }
    out.push(w);
  }
  return { words: out, error: null };
}

export function wsUrl(address, loc = globalThis.location) {
  const a = String(address ?? '').trim();
  if (/[\x00-\x20\x7f\\]/.test(a)) {
    throw new Error('invalid WebSocket address');
  }
  if (a.startsWith('//')) {
    throw new Error('protocol-relative WebSocket URL is not allowed');
  }
  const isHttps = Boolean(loc && loc.protocol === 'https:');
  const pageScheme = isHttps ? 'wss:' : 'ws:';
  const pageHost = loc && loc.host ? String(loc.host).trim() : '';
  const localDev = isLocalDevOrigin(loc);
  const expectedOrigin = pageHost ? new URL(`${pageScheme}//${pageHost}`) : null;

  const verifyParsed = (parsed) => {
    if (parsed.protocol !== 'ws:' && parsed.protocol !== 'wss:') {
      throw new Error(`unsupported WebSocket scheme: ${parsed.protocol}`);
    }
    if (parsed.username || parsed.password) {
      throw new Error('WebSocket credentials are not allowed');
    }
    if (!localDev) {
      if (!expectedOrigin) {
        throw new Error('missing page origin for WebSocket validation');
      }
      if (parsed.protocol !== pageScheme) {
        throw new Error(`WebSocket scheme ${parsed.protocol} does not match page origin`);
      }
      if (parsed.host.toLowerCase() !== expectedOrigin.host.toLowerCase()) {
        throw new Error(`cross-origin WebSocket target refused: ${parsed.host}`);
      }
    }
  };

  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(a)) {
    if (!/^wss?:\/\//i.test(a)) {
      throw new Error('unsupported WebSocket URL scheme');
    }
    verifyParsed(new URL(a));
    return a;
  }

  if (a.startsWith('/')) {
    if (!pageHost) {
      throw new Error('relative WebSocket path requires a page host');
    }
    const candidate = `${pageScheme}//${pageHost}${a}`;
    verifyParsed(new URL(candidate));
    return candidate;
  }

  const targetHost = a || pageHost;
  if (!targetHost) {
    throw new Error('missing WebSocket host');
  }
  const candidate = `${pageScheme}//${targetHost.includes('/') ? targetHost : targetHost + WS_PATH}`;
  verifyParsed(new URL(candidate));
  return candidate;
}

export function installNet(target = globalThis) {
  const sockets = new Map();
  let next = 1;
  const net = {
    open(address) {
      const id = next++;
      const s = { url: '', chunks: [], buffered: 0, state: 0, why: '', ws: null };
      sockets.set(id, s);
      try {
        s.url = wsUrl(address, target.location ?? globalThis.location);
        s.ws = new WebSocket(s.url);
      } catch (e) {
        s.state = 2;
        s.why = String(e && e.message ? e.message : e);
        return id;
      }
      s.ws.binaryType = 'arraybuffer';
      s.ws.onopen = () => { s.state = 1; console.log('[net] open ' + s.url); };
      s.ws.onmessage = (e) => {
        if (!(e.data instanceof ArrayBuffer)) return;
        if (s.buffered + e.data.byteLength > MAX_RECV_BYTES) {
          s.why = 'receive buffer overflow';
          s.state = 2;
          s.chunks = [];
          s.buffered = 0;
          if (s.ws && s.ws.readyState <= 1) s.ws.close(1009, 'receive buffer overflow');
          return;
        }
        s.chunks.push(new Uint8Array(e.data));
        s.buffered += e.data.byteLength;
      };
      s.ws.onerror = () => { if (!s.why) s.why = 'the WebSocket to ' + s.url + ' failed'; };
      s.ws.onclose = (e) => {
        s.state = 2;
        if (!s.why || e.code !== 1006) s.why = `closed (${e.code}${e.reason ? ' ' + e.reason : ''})`;
        console.log('[net] ' + s.url + ': ' + s.why);
      };
      return id;
    },
    state(id) { const s = sockets.get(id); return s ? s.state : 2; },
    url(id) { const s = sockets.get(id); return s ? s.url : ''; },
    why(id) { const s = sockets.get(id); return s ? s.why : 'no such socket'; },
    take(id) {
      const s = sockets.get(id);
      if (!s || s.chunks.length === 0) return null;
      const out = new Uint8Array(s.buffered);
      let at = 0;
      for (const c of s.chunks) { out.set(c, at); at += c.length; }
      s.chunks = [];
      s.buffered = 0;
      return out;
    },
    send(id, bytes) {
      const s = sockets.get(id);
      if (!s || s.state !== 1) return false;
      s.ws.send(bytes.slice());
      return true;
    },
    close(id) {
      const s = sockets.get(id);
      if (!s) return;
      sockets.delete(id);
      if (s.ws && s.ws.readyState <= 1) s.ws.close(1000);
    },
  };
  target.m2Net = net;
  return net;
}
