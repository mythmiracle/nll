'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const GAME_HOST_SRC = fs.readFileSync(
  path.join(__dirname, '..', 'tauri-web', 'game-host.js'),
  'utf8'
);

function createProxyEnv(proxyHandler) {
  const nativeFetchCalls = [];
  const nativeXhrCalls = [];
  const proxyCalls = [];

  class FakeNativeXHR {
    constructor() {
      this._listeners = new Map();
      this.readyState = 0;
      this.status = 0;
      this.statusText = '';
      this.responseURL = '';
      this.response = '';
      this.responseText = '';
      this.responseXML = null;
      this.responseType = '';
      this.timeout = 0;
      this.withCredentials = false;
      this.upload = {};
    }
    addEventListener(type, fn) {
      if (!this._listeners.has(type)) this._listeners.set(type, new Set());
      this._listeners.get(type).add(fn);
    }
    open(method, url, asyncFlag = true) {
      this._req = { method, url, asyncFlag, headers: [] };
      this.readyState = 1;
    }
    setRequestHeader(k, v) {
      this._req?.headers.push([k, v]);
    }
    overrideMimeType() {}
    getAllResponseHeaders() {
      return 'content-type: text/plain\r\n';
    }
    getResponseHeader(name) {
      return name.toLowerCase() === 'content-type' ? 'text/plain' : null;
    }
    abort() {}
    send(body) {
      nativeXhrCalls.push({ ...this._req, body });
      this.readyState = 4;
      this.status = 200;
      this.statusText = 'OK';
      this.responseURL = this._req.url;
      this.responseText = 'native-xhr-ok';
      this.response = 'native-xhr-ok';
      for (const fn of this._listeners.get('readystatechange') || []) fn({ type: 'readystatechange' });
      for (const fn of this._listeners.get('load') || []) fn({ type: 'load' });
      for (const fn of this._listeners.get('loadend') || []) fn({ type: 'loadend' });
    }
  }

  const origFetch = async (input, init) => {
    nativeFetchCalls.push({ input, init });
    return new Response('native-fetch-ok', { status: 200 });
  };

  const bridge = {
    initialized: true,
    proxy: {},
    sessionStorageProxy: {},
    createScopedIndexedDBForWindow: () => null,
    openMenu() {},
    closeMenu() {
      return false;
    },
    getAudioState: () => ({ volume: 100, muted: false }),
    attachGameAutosave() {},
    showActionToast() {},
    async localProxy(req) {
      proxyCalls.push(req);
      return proxyHandler(req);
    },
  };

  const windowObj = {
    parent: { __storageBridge: bridge },
    location: { href: 'http://tauri.localhost/__game__/tok1/index.html' },
    document: { baseURI: 'http://tauri.localhost/__game__/tok1/index.html' },
    navigator: {},
    addEventListener() {},
    fetch: origFetch,
    XMLHttpRequest: FakeNativeXHR,
    URL,
    URLSearchParams,
    Headers,
    Request,
    Response,
    Blob,
    FormData,
    TextEncoder,
    TextDecoder,
    DOMException,
    AbortController,
    Event,
    setTimeout,
    clearTimeout,
  };
  windowObj.window = windowObj;

  const ctx = vm.createContext({
    ...windowObj,
    document: windowObj.document,
    location: windowObj.location,
    navigator: windowObj.navigator,
    URL,
    URLSearchParams,
    Headers,
    Request,
    Response,
    Blob,
    FormData,
    TextEncoder,
    TextDecoder,
    DOMException,
    AbortController,
    Event,
    setTimeout,
    clearTimeout,
    Uint8Array,
    ArrayBuffer,
    DataView,
  });

  vm.runInContext(GAME_HOST_SRC, ctx);
  return { windowObj, proxyCalls, nativeFetchCalls, nativeXhrCalls };
}

test('fetch intercepts loopback URLs with JSON, 204, headers, and AbortSignal', async () => {
  const { windowObj, proxyCalls, nativeFetchCalls } = createProxyEnv(async req => {
    if (req.url.endsWith('/empty')) {
      return { status: 204, statusText: 'No Content', headers: [], body: new ArrayBuffer(0) };
    }
    if (req.url.endsWith('/slow')) {
      await new Promise(r => setTimeout(r, 200));
      return { status: 200, statusText: 'OK', headers: [], body: new ArrayBuffer(0) };
    }
    const payload = new TextEncoder().encode(JSON.stringify({ ok: true, method: req.method }));
    return {
      status: 200,
      statusText: 'OK',
      headers: [['content-type', 'application/json']],
      body: payload.buffer,
    };
  });

  // 1) POST JSON to 127.0.0.1
  const res = await windowObj.fetch('http://127.0.0.1:8189/api/image/look', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-Custom': 'yes' },
    body: JSON.stringify({ prompt: 'forest' }),
  });
  assert.equal(res.status, 200);
  assert.equal(res.url, 'http://127.0.0.1:8189/api/image/look');
  assert.deepEqual(await res.json(), { ok: true, method: 'POST' });
  assert.equal(proxyCalls.length, 1);
  assert.equal(
    new TextDecoder().decode(proxyCalls[0].body),
    JSON.stringify({ prompt: 'forest' })
  );

  // 2) localhost and [::1] also routed via proxy; 204 handled without body error
  const emptyRes = await windowObj.fetch('http://localhost:8189/empty', { method: 'DELETE' });
  assert.equal(emptyRes.status, 204);
  const v6Res = await windowObj.fetch(new URL('http://[::1]:11434/api/tags'));
  assert.equal(v6Res.status, 200);
  assert.equal(proxyCalls.length, 3);

  // 3) AbortSignal cancels pending proxy fetch cleanly
  const ac = new AbortController();
  setTimeout(() => ac.abort(), 15);
  await assert.rejects(
    windowObj.fetch('http://127.0.0.1:8189/slow', { signal: ac.signal }),
    err => err.name === 'AbortError'
  );

  // 4) Non-loopback and same-origin URLs pass through to native fetch
  const pubRes = await windowObj.fetch('https://example.com/data.json');
  assert.equal(await pubRes.text(), 'native-fetch-ok');
  const assetRes = await windowObj.fetch('/__game__/tok1/asset.json');
  assert.equal(await assetRes.text(), 'native-fetch-ok');
  assert.equal(nativeFetchCalls.length, 2);
  assert.equal(proxyCalls.length, 4);
});

test('fetch maps proxy backend failure to TypeError("Failed to fetch")', async () => {
  const { windowObj } = createProxyEnv(async () => {
    throw new Error('connection refused');
  });

  await assert.rejects(
    windowObj.fetch('http://127.0.0.1:8189/api/image/health'),
    err => err && err.name === 'TypeError' && err.message === 'Failed to fetch'
  );
});

test('XMLHttpRequest intercepts async loopback requests and passes through sync/non-loopback XHR', async () => {
  const { windowObj, proxyCalls, nativeXhrCalls } = createProxyEnv(async req => {
    const bytes = new TextEncoder().encode(JSON.stringify({ url: req.url, status: 'ok' }));
    return {
      status: 201,
      statusText: 'Created',
      headers: [
        ['Content-Type', 'application/json'],
        ['X-Test', 'one'],
        ['X-Test', 'two'],
      ],
      body: bytes.buffer,
    };
  });

  // 1) Async loopback XHR with json responseType and onreadystatechange
  const resJson = await new Promise((resolve, reject) => {
    const xhr = new windowObj.XMLHttpRequest();
    const seenStates = [];
    xhr.responseType = 'json';
    xhr.onreadystatechange = () => {
      seenStates.push(xhr.readyState);
    };
    xhr.open('POST', 'http://127.0.0.1:8189/api/anima/settings', true);
    xhr.setRequestHeader('Content-Type', 'application/json');
    xhr.onload = () => {
      resolve({
        status: xhr.status,
        statusText: xhr.statusText,
        response: xhr.response,
        hdr: xhr.getResponseHeader('x-test'),
        allHdrs: xhr.getAllResponseHeaders(),
        seenStates,
        responseURL: xhr.responseURL,
      });
    };
    xhr.onerror = () => reject(new Error('unexpected xhr error'));
    xhr.send('{"enabled":true}');
  });

  assert.equal(resJson.status, 201);
  assert.deepEqual(JSON.parse(JSON.stringify(resJson.response)), {
    url: 'http://127.0.0.1:8189/api/anima/settings',
    status: 'ok',
  });
  assert.equal(resJson.hdr, 'one, two');
  assert(resJson.allHdrs.includes('content-type: application/json'));
  assert.deepEqual(resJson.seenStates, [1, 2, 3, 4]);
  assert.equal(resJson.responseURL, 'http://127.0.0.1:8189/api/anima/settings');
  assert.equal(proxyCalls.length, 1);

  // 2) Async loopback XHR with arraybuffer responseType
  const ab = await new Promise(resolve => {
    const xhr = new windowObj.XMLHttpRequest();
    xhr.responseType = 'arraybuffer';
    xhr.open('GET', 'http://localhost:8189/api/image/health');
    xhr.onload = () => resolve(xhr.response);
    xhr.send();
  });
  assert(ab && ab.byteLength > 0);

  // 3) Sync XHR (including /__value__) and non-loopback XHR use native XHR unchanged
  const syncXhr = new windowObj.XMLHttpRequest();
  let syncLoaded = false;
  syncXhr.onreadystatechange = () => {
    if (syncXhr.readyState === 4) syncLoaded = true;
  };
  syncXhr.open('GET', 'http://127.0.0.1:8189/sync', false);
  syncXhr.send();
  assert.equal(syncLoaded, true);
  assert.equal(syncXhr.responseText, 'native-xhr-ok');

  const extXhr = new windowObj.XMLHttpRequest();
  extXhr.open('GET', 'https://example.com/item.txt', true);
  extXhr.send();
  assert.equal(nativeXhrCalls.length, 2);
  assert.equal(proxyCalls.length, 2);
});
