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

function createAudioEnv(initialState = { volume: 100, muted: false }) {
  const docListeners = new Map();
  const winListeners = new Map();
  const nativeVolumes = new WeakMap();
  const nativeMutes = new WeakMap();
  const domMedia = [];

  class HTMLMediaElement {
    constructor() {
      nativeVolumes.set(this, 1);
      nativeMutes.set(this, false);
      this.playCalls = 0;
    }
    play() {
      this.playCalls += 1;
      return Promise.resolve();
    }
    get _nativeVolume() {
      return nativeVolumes.get(this);
    }
    get _nativeMuted() {
      return nativeMutes.get(this);
    }
  }
  Object.defineProperty(HTMLMediaElement.prototype, 'volume', {
    configurable: true,
    enumerable: true,
    get() {
      return nativeVolumes.get(this);
    },
    set(v) {
      const n = Number(v);
      if (!Number.isFinite(n) || n < 0 || n > 1) {
        throw new RangeError('Invalid volume: ' + v);
      }
      nativeVolumes.set(this, n);
    },
  });
  Object.defineProperty(HTMLMediaElement.prototype, 'muted', {
    configurable: true,
    enumerable: true,
    get() {
      return nativeMutes.get(this);
    },
    set(v) {
      nativeMutes.set(this, Boolean(v));
    },
  });

  class AudioNode {
    constructor(context) {
      this.context = context;
      this.connectedTo = [];
      this.disconnectedFrom = [];
    }
    connect(dest) {
      this.connectedTo.push(dest);
      return dest;
    }
    disconnect(dest) {
      this.disconnectedFrom.push(dest);
    }
  }

  class GainNode extends AudioNode {
    constructor(context) {
      super(context);
      const calls = [];
      this.gain = {
        _value: 1,
        calls,
        get value() {
          return this._value;
        },
        set value(v) {
          this._value = v;
        },
        cancelScheduledValues(t) {
          calls.push(['cancel', t]);
        },
        setTargetAtTime(val, t, tc) {
          this._value = val;
          calls.push(['setTargetAtTime', val, t, tc]);
        },
      };
    }
  }

  class AudioContext {
    constructor() {
      this.state = 'running';
      this.currentTime = 1.5;
      this.destination = { __isDest: true, context: this };
      this.createdGains = [];
    }
    createGain() {
      const g = new GainNode(this);
      this.createdGains.push(g);
      return g;
    }
    createMediaElementSource(el) {
      const src = new AudioNode(this);
      src.mediaElement = el;
      return src;
    }
  }

  class OfflineAudioContext {
    constructor() {
      this.state = 'suspended';
      this.currentTime = 0;
      this.destination = { __isOfflineDest: true, context: this };
      this.createdGains = [];
    }
    createGain() {
      const g = new GainNode(this);
      this.createdGains.push(g);
      return g;
    }
  }

  const metaEvents = [];
  const bridge = {
    initialized: true,
    proxy: {},
    sessionStorageProxy: {},
    getAudioState: () => ({ ...initialState }),
    createScopedIndexedDBForWindow: () => ({}),
    onGameMetaChanged(info) {
      metaEvents.push(info);
    },
    showActionToast() {},
    attachGameAutosave() {},
    openMenu() {},
    closeMenu() {},
  };

  const openCalls = [];
  const windowObj = {
    location: { href: 'http://tauri.localhost/__game__/test/index.html' },
    HTMLMediaElement,
    AudioNode,
    AudioContext,
    OfflineAudioContext,
    open(...args) {
      openCalls.push(args);
      return { closed: false };
    },
    addEventListener(type, fn) {
      if (!winListeners.has(type)) winListeners.set(type, []);
      winListeners.get(type).push(fn);
    },
  };
  windowObj.window = windowObj;
  windowObj.parent = { __storageBridge: bridge };

  const docHead = {};
  let observerCallback = null;
  class MutationObserver {
    constructor(cb) {
      observerCallback = cb;
    }
    observe() {}
  }

  const domIcons = [
    {
      rel: 'icon',
      getAttribute(name) {
        return name === 'href' ? this.href : null;
      },
      href: 'assets/game.png',
    },
  ];

  const documentObj = {
    title: 'Initial Game Title',
    baseURI: 'http://tauri.localhost/__game__/test/index.html',
    head: docHead,
    querySelectorAll(selector) {
      if (selector === 'link[rel]') return domIcons;
      return domMedia;
    },
    addEventListener(type, fn, capture) {
      docListeners.set(`${type}:${Boolean(capture)}`, fn);
    },
  };

  const sandbox = {
    window: windowObj,
    parent: windowObj.parent,
    document: documentObj,
    navigator: {},
    location: windowObj.location,
    URL,
    MutationObserver,
    setTimeout,
    clearTimeout,
    HTMLMediaElement,
    AudioNode,
    AudioContext,
    OfflineAudioContext,
    WeakMap,
    WeakSet,
    WeakRef,
    Set,
    Map,
    Object,
    Number,
    Boolean,
    Error,
    RangeError,
    Promise,
  };
  vm.runInNewContext(GAME_HOST_SRC, sandbox);

  return {
    bridge,
    window: windowObj,
    document: documentObj,
    domIcons,
    openCalls,
    metaEvents,
    triggerWinLoad() {
      for (const fn of winListeners.get('load') || []) fn();
    },
    triggerWinKeydown(event) {
      for (const fn of winListeners.get('keydown') || []) fn(event);
    },
    triggerHeadMutation() {
      observerCallback?.();
    },
    HTMLMediaElement,
    AudioNode,
    AudioContext,
    OfflineAudioContext,
    domMedia,
    triggerDocPlay(target) {
      docListeners.get('play:true')?.({ target });
    },
  };
}

test('HTMLMediaElement scales physical volume while preserving logical values', () => {
  const env = createAudioEnv({ volume: 50, muted: false });
  const media = new env.HTMLMediaElement();
  media.volume = 0.8;
  media.muted = false;

  assert.equal(media.volume, 0.8);
  assert.equal(media.muted, false);
  assert.ok(Math.abs(media._nativeVolume - 0.4) < 1e-6);
  assert.equal(media._nativeMuted, false);

  env.bridge.gameAudio.apply(0.25, true);
  assert.equal(media.volume, 0.8);
  assert.equal(media.muted, false);
  assert.equal(media._nativeVolume, 0);
  assert.equal(media._nativeMuted, true);

  env.bridge.gameAudio.apply(0.25, false);
  assert.ok(Math.abs(media._nativeVolume - 0.2) < 1e-6);
  assert.equal(media._nativeMuted, false);
});

test('AudioContext routes destination through masterGain and skips OfflineAudioContext', () => {
  const env = createAudioEnv({ volume: 60, muted: false });
  const ctx = new env.AudioContext();
  const src = new env.AudioNode(ctx);

  const ret = src.connect(ctx.destination);
  assert.equal(ret, ctx.destination);
  assert.equal(ctx.createdGains.length, 1);

  const master = ctx.createdGains[0];
  assert.deepEqual(master.connectedTo, [ctx.destination]);
  assert.deepEqual(src.connectedTo, [master]);
  assert.ok(Math.abs(master.gain.value - 0.6) < 1e-6);

  env.bridge.gameAudio.apply(0.3, false);
  assert.ok(Math.abs(master.gain.value - 0.3) < 1e-6);
  assert.equal(master.gain.calls.some(c => c[0] === 'setTargetAtTime'), true);

  src.disconnect(ctx.destination);
  assert.deepEqual(src.disconnectedFrom, [master]);

  const offline = new env.OfflineAudioContext();
  const offSrc = new env.AudioNode(offline);
  offSrc.connect(offline.destination);
  assert.equal(offline.createdGains.length, 0);
  assert.deepEqual(offSrc.connectedTo, [offline.destination]);
});

test('createMediaElementSource restores native volume to avoid double attenuation', () => {
  const env = createAudioEnv({ volume: 50, muted: false });
  const media = new env.HTMLMediaElement();
  media.volume = 0.8;
  assert.ok(Math.abs(media._nativeVolume - 0.4) < 1e-6);

  const ctx = new env.AudioContext();
  const source = ctx.createMediaElementSource(media);
  source.connect(ctx.destination);

  assert.ok(Math.abs(media._nativeVolume - 0.8) < 1e-6);
  assert.equal(media._nativeMuted, false);
  env.bridge.gameAudio.apply(0.2, true);
  assert.ok(Math.abs(media._nativeVolume - 0.8) < 1e-6);
  assert.equal(ctx.createdGains[0].gain.value, 0);
});

test('window.open normalizes empty URLs to about:blank while preserving argument count', () => {
  const env = createAudioEnv();
  env.window.open();
  env.window.open('');
  env.window.open(null, '_blank');
  env.window.open('page.html', '_blank', 'width=800,height=600');
  env.window.open('a.html', '_blank', 'popup=1', 'extra');

  assert.deepEqual(env.openCalls, [
    ['about:blank'],
    ['about:blank'],
    ['about:blank', '_blank'],
    ['page.html', '_blank', 'width=800,height=600'],
    ['a.html', '_blank', 'popup=1', 'extra'],
  ]);
});

test('installWindowMetaSync reports initial icon and runtime title changes', async () => {
  const env = createAudioEnv();
  env.triggerWinLoad();
  assert.equal(env.metaEvents.length, 1);
  assert.deepEqual({ ...env.metaEvents[0] }, {
    title: 'Initial Game Title',
    iconHref: 'http://tauri.localhost/__game__/test/assets/game.png',
    titleChanged: false,
  });

  env.document.title = 'Dynamic Scene Title';
  env.domIcons[0].href = 'data:image/png;base64,AAAA';
  env.triggerHeadMutation();
  await new Promise(resolve => setTimeout(resolve, 200));

  assert.equal(env.metaEvents.length, 2);
  assert.deepEqual({ ...env.metaEvents[1] }, {
    title: 'Dynamic Scene Title',
    iconHref: 'data:image/png;base64,AAAA',
    titleChanged: true,
  });
});

test('F11 toggles fullscreen and Ctrl +/-/0 steps zoom via bridge', () => {
  const fullscreenCalls = [];
  const zoomCalls = [];
  const env = createAudioEnv();
  env.bridge.toggleFullscreen = () => {
    fullscreenCalls.push(true);
  };
  env.bridge.stepZoom = delta => {
    zoomCalls.push(delta);
  };

  const mkEvent = (key, extra = {}) => ({
    key,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    preventDefaultCalled: false,
    stopPropagationCalled: false,
    preventDefault() {
      this.preventDefaultCalled = true;
    },
    stopPropagation() {
      this.stopPropagationCalled = true;
    },
    ...extra,
  });

  const f11 = mkEvent('F11');
  env.triggerWinKeydown(f11);
  assert.equal(f11.preventDefaultCalled, true);
  assert.equal(fullscreenCalls.length, 1);

  env.triggerWinKeydown(mkEvent('=', { ctrlKey: true }));
  env.triggerWinKeydown(mkEvent('-', { ctrlKey: true }));
  env.triggerWinKeydown(mkEvent('0', { ctrlKey: true }));
  assert.deepEqual(zoomCalls, [0.1, -0.1, 0]);
});
