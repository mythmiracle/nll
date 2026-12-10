// This factory is also embedded in the bridge and its dedicated Web Worker.
function createStorageChunkCodec() {
  const CHUNK_WASM_BASE64 = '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';
  const encoder = new TextEncoder();
  const gear = new Int32Array(256);
  let seed = 0x9e3779b9;
  for (let i = 0; i < gear.length; i++) { seed ^= seed << 13; seed ^= seed >>> 17; seed ^= seed << 5; gear[i] = seed >>> 0; }
  const HEX = Array.from({ length: 256 }, (_, i) => i.toString(16).padStart(2, '0'));
  const hex = bytes => { let out = ''; for (let i = 0; i < bytes.length; i++) out += HEX[bytes[i]]; return out; };
  const sha = async bytes => hex(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)));
  const wasm = (() => {
    try {
      if (!CHUNK_WASM_BASE64 || typeof WebAssembly !== 'object') return null;
      let bytes;
      if (typeof Buffer === 'function') {
        bytes = Buffer.from(CHUNK_WASM_BASE64, 'base64');
      } else if (typeof atob === 'function') {
        const bin = atob(CHUNK_WASM_BASE64);
        bytes = new Uint8Array(bin.length);
        for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
      } else {
        return null;
      }
      const mod = new WebAssembly.Module(bytes);
      const inst = new WebAssembly.Instance(mod);
      const e = inst.exports;
      return { memory: e.memory, bufPtr: e.buf_ptr(), bufCap: e.buf_cap() >>> 0, outPtr: e.out_ptr(), reset: e.reset, scanWindow: e.scan_window };
    } catch (_) {
      return null;
    }
  })();
  const gearCache = new Map();
  function getRollingGear(rollingMask) {
    let cached = gearCache.get(rollingMask);
    if (!cached) { cached = gear.map(value => value & rollingMask); gearCache.set(rollingMask, cached); }
    return cached;
  }
  function findRanges(bytes, min, max, mask) {
    const isPow2 = mask >= 0 && (mask & (mask + 1)) === 0;
    const rollingMask = isPow2 ? mask : -1;
    const bits = isPow2 ? (mask === 0 ? 0 : 32 - Math.clz32(mask)) : 32;
    if (wasm && min >= 256 && max >= min) {
      wasm.reset(rollingMask >>> 0);
      let prevEnd = 0;
      const ranges = [];
      for (let offset = 0; offset < bytes.length; offset += wasm.bufCap) {
        const len = Math.min(wasm.bufCap, bytes.length - offset);
        const isLast = offset + len >= bytes.length ? 1 : 0;
        new Uint8Array(wasm.memory.buffer, wasm.bufPtr, len).set(bytes.subarray(offset, offset + len));
        const count = wasm.scanWindow(len, offset, isLast, min, max, mask >>> 0, rollingMask >>> 0, bits) >>> 0;
        if (count > 0) {
          const out = new Uint32Array(wasm.memory.buffer, wasm.outPtr, count);
          for (let k = 0; k < count; k++) { const end = out[k]; ranges.push([prevEnd, end]); prevEnd = end; }
        }
      }
      return ranges;
    }
    const rollingGear = getRollingGear(rollingMask);
    const ranges = [];
    if (isPow2 && min > bits && max >= min) {
      const len = bytes.length;
      let start = 0;
      while (start < len) {
        const endMax = start + max < len ? start + max : len;
        const minEnd = start + min;
        if (minEnd >= len) { ranges.push([start, len]); break; }
        let rolling = 0, i = minEnd - bits;
        while (i < minEnd) rolling = ((rolling << 1) + rollingGear[bytes[i++]]) & rollingMask;
        if ((rolling & mask) === 0 || min === max) { ranges.push([start, minEnd]); start = minEnd; continue; }
        let cut = endMax;
        while (i < endMax) {
          rolling = ((rolling << 1) + rollingGear[bytes[i++]]) & rollingMask;
          if ((rolling & mask) === 0) { cut = i; break; }
        }
        ranges.push([start, cut]);
        start = cut;
      }
      return ranges;
    }
    let start = 0, rolling = 0;
    for (let i = 0; i < bytes.length; i++) {
      rolling = ((rolling << 1) + rollingGear[bytes[i]]) & rollingMask;
      const size = i + 1 - start;
      if (size >= min && ((rolling & mask) === 0 || size >= max) || i === bytes.length - 1) {
        ranges.push([start, i + 1]);
        start = i + 1; rolling = 0;
      }
    }
    return ranges;
  }
  function canonical(m) {
    return `22\n${m.encoding}\n${m.chars}\n${m.bytes}\n` + m.chunks.map(c => `${c.hash}:${c.bytes}\n`).join('');
  }
  function encodeText(text) {
    // Preserve isolated surrogates and leading BOMs (XHR strips a UTF-8 BOM).
    const hasLoneSurrogate = typeof text.isWellFormed === 'function'
      ? !text.isWellFormed()
      : /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/.test(text);
    if (text.charCodeAt(0) === 0xfeff || hasLoneSurrogate) {
      const bytes = new Uint8Array(text.length * 2);
      for (let i = 0; i < text.length; i++) { const c = text.charCodeAt(i); bytes[i * 2] = c & 255; bytes[i * 2 + 1] = c >>> 8; }
      return { encoding: 'utf16le', bytes };
    }
    return { encoding: 'utf8', bytes: encoder.encode(text) };
  }
  async function encode(text, options = {}) {
    const started = performance.now();
    const { encoding, bytes } = encodeText(text);
    const min = options.min || 32768, max = options.max || 524288, mask = (options.average || 131072) - 1;
    const manifest = { encoding, chars: text.length, bytes: bytes.length, chunks: [] };
    const buffers = new Map();
    // Inline values retain a real byte encoding too; no JSON interpretation occurs.
    if (bytes.length <= 65536 && encoding === 'utf8') {
      manifest.inline = text;
      manifest.root = await sha(encoder.encode('22\ninline\n' + text));
    } else {
      const ranges = findRanges(bytes, min, max, mask);
      // Find boundaries in one synchronous pass, then hash bounded batches.
      // Subarrays share the input buffer until release instead of copying it.
      for (let i = 0; i < ranges.length; i += 16) {
        const batch = await Promise.all(ranges.slice(i, i + 16).map(async ([from, to]) => {
          const chunk = bytes.subarray(from, to);
          return { hash: await sha(chunk), chunk };
        }));
        for (const { hash, chunk } of batch) {
          manifest.chunks.push({ hash, bytes: chunk.length });
          buffers.set(hash, chunk);
        }
      }
      manifest.root = await sha(encoder.encode(canonical(manifest)));
    }
    return { manifest, buffers, elapsedMs: performance.now() - started, scannedBytes: bytes.length };
  }
  async function verify(manifest) {
    const input = manifest.inline !== undefined ? '22\ninline\n' + manifest.inline : canonical(manifest);
    return await sha(encoder.encode(input)) === manifest.root;
  }
  async function snapshotRoot(save) {
    const header = `22-save\n${save.id}\n${save.baseId}\n${save.revision}\n${save.updatedAt}\n${save.legacyUpdatedAt}\n`;
    const entries = Object.keys(save.entries).sort().map(key => `${key.length}:${key}:${save.entries[key]}\n`).join('');
    return sha(encoder.encode(header + entries));
  }
  async function decode(bytes, manifest) {
    if (!await verify(manifest) || bytes.length !== manifest.bytes) throw new Error('Value manifest mismatch');
    if (manifest.inline === undefined) {
      let offset = 0;
      for (const chunk of manifest.chunks) { if (await sha(bytes.subarray(offset, offset + chunk.bytes)) !== chunk.hash) throw new Error('Chunk SHA-256 mismatch'); offset += chunk.bytes; }
    }
    let text;
    if (manifest.encoding === 'utf16le') {
      const parts = [];
      for (let offset = 0; offset < bytes.length; offset += 16384) {
        const chars = [];
        for (let i = offset; i < Math.min(bytes.length, offset + 16384); i += 2) chars.push(bytes[i] | bytes[i + 1] << 8);
        parts.push(String.fromCharCode(...chars));
      }
      text = parts.join('');
    } else text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
    if (text.length !== manifest.chars || manifest.inline !== undefined && text !== manifest.inline) throw new Error('Value character length mismatch');
    return text;
  }
  function pack(items, maxBytes = 1048576) {
    const size = items.reduce((n, item) => n + 36 + item.bytes.length, 4);
    if (size > maxBytes) throw new Error(maxBytes === 1048576 ? 'Chunk batch exceeds 1 MiB' : 'Chunk batch exceeds limit');
    const bytes = new Uint8Array(size), view = new DataView(bytes.buffer);
    view.setUint32(0, items.length, true);
    let offset = 4;
    for (const item of items) {
      for (let i = 0; i < 32; i++) bytes[offset + i] = parseInt(item.hash.slice(i * 2, i * 2 + 2), 16);
      view.setUint32(offset + 32, item.bytes.length, true);
      bytes.set(item.bytes, offset + 36); offset += 36 + item.bytes.length;
    }
    return bytes;
  }
  return { encode, decode, verify, snapshotRoot, canonical, pack, sha, wasm: Boolean(wasm) };
}
if (typeof module !== 'undefined') module.exports = { createStorageChunkCodec };
