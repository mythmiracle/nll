(() => {
  'use strict';
  const bridge = window.parent.__storageBridge;
  if (!bridge?.initialized) throw new Error('실행기의 저장 준비가 끝나지 않았습니다.');
  Object.defineProperty(window, 'localStorage', { configurable: true, value: bridge.proxy });
  if (bridge.sessionStorageProxy) {
    Object.defineProperty(window, 'sessionStorage', { configurable: true, value: bridge.sessionStorageProxy });
  }
  const scopedIdb = bridge.createScopedIndexedDBForWindow?.(window);
  if (scopedIdb) {
    Object.defineProperty(window, 'indexedDB', { configurable: true, value: scopedIdb });
  }
  window.__storageBridge = bridge;
  window.addEventListener('error',event=>{bridge.gameErrors=bridge.gameErrors||[];if(bridge.gameErrors.length<10)bridge.gameErrors.push(event.message);bridge.showActionToast('게임 실행 오류: '+event.message,true);});
  window.addEventListener('unhandledrejection',event=>{bridge.gameErrors=bridge.gameErrors||[];const message=String(event.reason);if(bridge.gameErrors.length<10)bridge.gameErrors.push(message);bridge.showActionToast('게임 실행 오류: '+message,true);});
  // PWA registration is unnecessary in the native app; ordinary Workers remain available.
  if (navigator.serviceWorker) {
    try { navigator.serviceWorker.register = async () => ({ active: null, installing: null, waiting: null, scope: location.href, unregister: async () => true, update: async () => {}, addEventListener() {} }); } catch (_) {}
  }
  if (typeof window.open === 'function') {
    const origOpen = window.open;
    window.open = function (url, target, features) {
      const normalized = url === undefined || url === null || url === '' ? 'about:blank' : url;
      if (arguments.length <= 1) return origOpen.call(this, normalized);
      if (arguments.length === 2) return origOpen.call(this, normalized, target);
      return origOpen.apply(this, [normalized, target, features, ...Array.prototype.slice.call(arguments, 3)]);
    };
  }
  window.addEventListener('contextmenu', event => { if (!event.shiftKey) { event.preventDefault(); bridge.openMenu(event.clientX, event.clientY); } });
  window.addEventListener('pointerdown', () => { bridge.closeMenu?.(); });
  window.addEventListener('keydown', event => {
    if (event.key === 'Escape' && bridge.closeMenu?.()) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (event.key === 'F11') {
      event.preventDefault();
      event.stopPropagation();
      bridge.toggleFullscreen?.();
      return;
    }
    if ((event.ctrlKey || event.metaKey) && !event.altKey) {
      if (event.key === '=' || event.key === '+') {
        event.preventDefault();
        bridge.stepZoom?.(0.1);
      } else if (event.key === '-' || event.key === '_') {
        event.preventDefault();
        bridge.stepZoom?.(-0.1);
      } else if (event.key === '0') {
        event.preventDefault();
        bridge.stepZoom?.(0);
      }
    }
  }, true);

  function installAudioController() {
    const initial = bridge.getAudioState?.() || {};
    const clampUnit = v => {
      const n = Number(v);
      return Number.isFinite(n) ? Math.max(0, Math.min(1, n)) : 1;
    };
    let rawGain = clampUnit(typeof initial.volume === 'number' ? initial.volume / 100 : 1);
    let masterMuted = Boolean(initial.muted);

    const mediaLogical = new WeakMap();
    const mediaRouted = new WeakSet();
    const trackedMedia = new WeakSet();
    const mediaRefs = new Set();
    const ctxMasterGains = new WeakMap();
    const ctxRefs = new Set();

    const volDesc =
      typeof HTMLMediaElement !== 'undefined'
        ? Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, 'volume')
        : null;
    const muteDesc =
      typeof HTMLMediaElement !== 'undefined'
        ? Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, 'muted')
        : null;

    function trackMedia(el) {
      if (!el || typeof el !== 'object' || trackedMedia.has(el)) return;
      trackedMedia.add(el);
      if (typeof WeakRef === 'function') mediaRefs.add(new WeakRef(el));
    }

    function getLogicalMedia(el) {
      let state = mediaLogical.get(el);
      if (!state) {
        let initVol = 1;
        let initMute = false;
        try {
          if (volDesc?.get) initVol = clampUnit(volDesc.get.call(el));
          if (muteDesc?.get) initMute = Boolean(muteDesc.get.call(el));
        } catch (_) {}
        state = { volume: initVol, muted: initMute };
        mediaLogical.set(el, state);
      }
      trackMedia(el);
      return state;
    }

    function syncMedia(el) {
      if (!el || !volDesc?.set || !muteDesc?.set) return;
      const state = getLogicalMedia(el);
      try {
        if (mediaRouted.has(el)) {
          volDesc.set.call(el, state.volume);
          muteDesc.set.call(el, state.muted);
          return;
        }
        const effGain = masterMuted ? 0 : rawGain;
        volDesc.set.call(el, clampUnit(state.volume * effGain));
        muteDesc.set.call(el, Boolean(state.muted || masterMuted || effGain === 0));
      } catch (_) {}
    }

    if (typeof HTMLMediaElement !== 'undefined' && volDesc?.get && volDesc?.set && muteDesc?.get && muteDesc?.set) {
      try {
        Object.defineProperty(HTMLMediaElement.prototype, 'volume', {
          configurable: true,
          enumerable: volDesc.enumerable,
          get() {
            return getLogicalMedia(this).volume;
          },
          set(v) {
            const num = Number(v);
            if (!Number.isFinite(num) || num < 0 || num > 1) return volDesc.set.call(this, v);
            getLogicalMedia(this).volume = num;
            syncMedia(this);
          },
        });
        Object.defineProperty(HTMLMediaElement.prototype, 'muted', {
          configurable: true,
          enumerable: muteDesc.enumerable,
          get() {
            return getLogicalMedia(this).muted;
          },
          set(v) {
            getLogicalMedia(this).muted = Boolean(v);
            syncMedia(this);
          },
        });
        const origPlay = HTMLMediaElement.prototype.play;
        if (typeof origPlay === 'function') {
          HTMLMediaElement.prototype.play = function (...args) {
            syncMedia(this);
            return origPlay.apply(this, args);
          };
        }
      } catch (_) {}
    }

    if (typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
      const onMediaEvent = event => {
        const target = event?.target;
        if (typeof HTMLMediaElement !== 'undefined' && target instanceof HTMLMediaElement) {
          syncMedia(target);
        }
      };
      document.addEventListener('play', onMediaEvent, true);
      document.addEventListener('loadedmetadata', onMediaEvent, true);
    }

    const LiveAudioCtx = window.AudioContext || window.webkitAudioContext;
    const OfflineCtx = window.OfflineAudioContext || window.webkitOfflineAudioContext;
    const isLiveAudioContext = ctx => {
      if (!ctx || !LiveAudioCtx) return false;
      if (OfflineCtx && ctx instanceof OfflineCtx) return false;
      return ctx instanceof LiveAudioCtx;
    };

    if (typeof AudioNode !== 'undefined' && typeof AudioNode.prototype?.connect === 'function') {
      const origConnect = AudioNode.prototype.connect;
      const origDisconnect = AudioNode.prototype.disconnect;

      function getOrCreateMasterGain(ctx) {
        let gainNode = ctxMasterGains.get(ctx);
        if (!gainNode) {
          gainNode = ctx.createGain();
          gainNode.gain.value = masterMuted ? 0 : rawGain;
          origConnect.call(gainNode, ctx.destination);
          ctxMasterGains.set(ctx, gainNode);
          if (typeof WeakRef === 'function') ctxRefs.add(new WeakRef(ctx));
        }
        return gainNode;
      }

      AudioNode.prototype.connect = function (dest, ...rest) {
        if (dest && this.context && dest === this.context.destination && isLiveAudioContext(this.context)) {
          const master = getOrCreateMasterGain(this.context);
          if (this !== master) {
            origConnect.call(this, master, ...rest);
            return dest;
          }
        }
        return origConnect.call(this, dest, ...rest);
      };

      if (typeof origDisconnect === 'function') {
        AudioNode.prototype.disconnect = function (...args) {
          if (args.length > 0 && args[0] && this.context && args[0] === this.context.destination && isLiveAudioContext(this.context)) {
            const master = ctxMasterGains.get(this.context);
            if (master && this !== master) {
              return origDisconnect.call(this, master, ...args.slice(1));
            }
          }
          return origDisconnect.apply(this, args);
        };
      }
    }

    if (LiveAudioCtx?.prototype && typeof LiveAudioCtx.prototype.createMediaElementSource === 'function') {
      const origCreateMediaSource = LiveAudioCtx.prototype.createMediaElementSource;
      LiveAudioCtx.prototype.createMediaElementSource = function (mediaElement, ...rest) {
        const source = origCreateMediaSource.call(this, mediaElement, ...rest);
        if (mediaElement && typeof mediaElement === 'object') {
          mediaRouted.add(mediaElement);
          syncMedia(mediaElement);
        }
        return source;
      };
    }

    function apply(nextGain, nextMuted) {
      rawGain = clampUnit(nextGain);
      masterMuted = Boolean(nextMuted);
      const effectiveGain = masterMuted ? 0 : rawGain;

      for (const ref of [...ctxRefs]) {
        const ctx = ref.deref();
        if (!ctx) {
          ctxRefs.delete(ref);
          continue;
        }
        const node = ctxMasterGains.get(ctx);
        if (!node) continue;
        try {
          if (ctx.state === 'running' && typeof node.gain.setTargetAtTime === 'function') {
            const t = ctx.currentTime || 0;
            node.gain.cancelScheduledValues?.(t);
            node.gain.setTargetAtTime(effectiveGain, t, 0.012);
          } else {
            node.gain.value = effectiveGain;
          }
        } catch (_) {}
      }

      if (typeof document !== 'undefined' && typeof document.querySelectorAll === 'function') {
        try {
          document.querySelectorAll('audio, video').forEach(el => syncMedia(el));
        } catch (_) {}
      }
      for (const ref of [...mediaRefs]) {
        const el = ref.deref();
        if (!el) {
          mediaRefs.delete(ref);
          continue;
        }
        syncMedia(el);
      }
    }

    apply(rawGain, masterMuted);
    bridge.gameAudio = { apply };
  }

  installAudioController();

  function installWindowMetaSync() {
    if (typeof document === 'undefined' || typeof window.addEventListener !== 'function') return;
    let initialTitle = null;
    let timer = null;

    const findIconHref = () => {
      try {
        const links = document.querySelectorAll?.('link[rel]') || [];
        for (const link of links) {
          const rel = String(link.rel || '').toLowerCase();
          if (rel.split(/\s+/).some(t => t === 'icon' || t === 'shortcut' || t === 'apple-touch-icon')) {
            const raw = link.getAttribute?.('href') || link.href;
            if (!raw) continue;
            try {
              return new URL(raw, document.baseURI || location.href).href;
            } catch (_) {
              return String(raw);
            }
          }
        }
      } catch (_) {}
      return null;
    };

    const emit = allowTitle => {
      try {
        const currentTitle = typeof document.title === 'string' ? document.title.trim() : '';
        const titleChanged = allowTitle && initialTitle !== null && currentTitle !== '' && currentTitle !== initialTitle;
        bridge.onGameMetaChanged?.({
          title: currentTitle,
          iconHref: findIconHref(),
          titleChanged,
        });
      } catch (_) {}
    };

    const scheduleEmit = () => {
      clearTimeout(timer);
      timer = setTimeout(() => emit(true), 150);
    };

    window.addEventListener('load', () => {
      initialTitle = typeof document.title === 'string' ? document.title.trim() : '';
      emit(false);
      if (typeof MutationObserver === 'function' && document.head) {
        try {
          const observer = new MutationObserver(scheduleEmit);
          observer.observe(document.head, {
            childList: true,
            subtree: true,
            characterData: true,
            attributes: true,
            attributeFilter: ['href', 'rel'],
          });
        } catch (_) {}
      }
    });
  }

  installWindowMetaSync();

  const bind = () => {
    try { const engine = window.__WML__?.engine || window.__wmlE; if (engine) bridge.attachGameAutosave(engine); } catch (_) {}
  };
  window.addEventListener('load', bind);

  function installLocalHttpProxy() {
    if (typeof bridge.localProxy !== 'function') return;

    const LOOPBACK_HOSTS = new Set(['127.0.0.1', 'localhost', '[::1]', '::1']);
    const isLoopbackHttpUrl = rawUrl => {
      try {
        const base =
          (typeof document !== 'undefined' && document.baseURI) ||
          (typeof location !== 'undefined' && location.href) ||
          'http://tauri.localhost/';
        const parsed = new URL(String(rawUrl), base);
        if (parsed.protocol !== 'http:') return null;
        if (!LOOPBACK_HOSTS.has(parsed.hostname.toLowerCase())) return null;
        return parsed.href;
      } catch (_) {
        return null;
      }
    };

    const headersToPairs = headersLike => {
      const pairs = [];
      if (!headersLike) return pairs;
      try {
        const h = headersLike instanceof Headers ? headersLike : new Headers(headersLike);
        h.forEach((v, k) => pairs.push([k, v]));
      } catch (_) {
        if (Array.isArray(headersLike)) {
          for (const item of headersLike) {
            if (Array.isArray(item) && item.length >= 2) pairs.push([String(item[0]), String(item[1])]);
          }
        } else if (typeof headersLike === 'object') {
          for (const [k, v] of Object.entries(headersLike)) pairs.push([String(k), String(v)]);
        }
      }
      return pairs;
    };

    const serializeBody = async (rawBody, headerPairs) => {
      if (rawBody === undefined || rawBody === null) return null;
      const hasContentType = () => headerPairs.some(([k]) => k.toLowerCase() === 'content-type');
      const setContentTypeIfMissing = mime => {
        if (mime && !hasContentType()) headerPairs.push(['content-type', mime]);
      };
      if (typeof rawBody === 'string') {
        setContentTypeIfMissing('text/plain;charset=UTF-8');
        return new TextEncoder().encode(rawBody);
      }
      if (typeof URLSearchParams !== 'undefined' && rawBody instanceof URLSearchParams) {
        setContentTypeIfMissing('application/x-www-form-urlencoded;charset=UTF-8');
        return new TextEncoder().encode(rawBody.toString());
      }
      if (typeof FormData !== 'undefined' && rawBody instanceof FormData && typeof Response !== 'undefined') {
        const tmp = new Response(rawBody);
        setContentTypeIfMissing(tmp.headers.get('content-type'));
        return new Uint8Array(await tmp.arrayBuffer());
      }
      if (typeof Blob !== 'undefined' && rawBody instanceof Blob) {
        setContentTypeIfMissing(rawBody.type);
        return new Uint8Array(await rawBody.arrayBuffer());
      }
      if (rawBody instanceof ArrayBuffer) return new Uint8Array(rawBody);
      if (ArrayBuffer.isView(rawBody)) {
        return new Uint8Array(rawBody.buffer, rawBody.byteOffset, rawBody.byteLength);
      }
      if (
        typeof ReadableStream !== 'undefined' &&
        rawBody instanceof ReadableStream &&
        typeof Response !== 'undefined'
      ) {
        return new Uint8Array(await new Response(rawBody).arrayBuffer());
      }
      return new TextEncoder().encode(String(rawBody));
    };

    const makeAbortError = () => {
      try {
        return new DOMException('The user aborted a request.', 'AbortError');
      } catch (_) {
        const err = new Error('The user aborted a request.');
        err.name = 'AbortError';
        return err;
      }
    };

    if (typeof window.fetch === 'function') {
      const origFetch = window.fetch;
      window.fetch = async function (input, init = undefined) {
        const isReq = typeof Request !== 'undefined' && input instanceof Request;
        const targetUrl = isLoopbackHttpUrl(
          isReq ? input.url : input instanceof URL ? input.href : String(input)
        );
        if (!targetUrl) return origFetch.call(this, input, init);

        const signal = init?.signal !== undefined ? init.signal : isReq ? input.signal : undefined;
        if (signal?.aborted) throw makeAbortError();

        const method = String(init?.method || (isReq && input.method) || 'GET').toUpperCase();
        const headerSource =
          init?.headers !== undefined ? init.headers : isReq ? input.headers : undefined;
        const headers = headersToPairs(headerSource);

        let bodyBytes = null;
        if (method !== 'GET' && method !== 'HEAD') {
          if (init && Object.prototype.hasOwnProperty.call(init, 'body')) {
            bodyBytes = await serializeBody(init.body, headers);
          } else if (isReq && input.body !== null) {
            bodyBytes = new Uint8Array(await input.clone().arrayBuffer());
          }
        }

        let onAbort = null;
        let proxyResult;
        try {
          const proxyPromise = bridge.localProxy({
            url: targetUrl,
            method,
            headers,
            body: bodyBytes,
          });
          if (signal && typeof signal.addEventListener === 'function') {
            const abortPromise = new Promise((_, reject) => {
              onAbort = () => reject(makeAbortError());
              signal.addEventListener('abort', onAbort, { once: true });
            });
            proxyResult = await Promise.race([proxyPromise, abortPromise]);
          } else {
            proxyResult = await proxyPromise;
          }
        } catch (error) {
          if (error?.name === 'AbortError') throw error;
          const fetchErr = new TypeError('Failed to fetch');
          fetchErr.cause = error;
          throw fetchErr;
        } finally {
          if (signal && onAbort && typeof signal.removeEventListener === 'function') {
            signal.removeEventListener('abort', onAbort);
          }
        }

        const resHeaders = new Headers();
        for (const [k, v] of proxyResult.headers || []) {
          try {
            resHeaders.append(k, v);
          } catch (_) {}
        }
        const nullBodyStatus =
          proxyResult.status === 204 || proxyResult.status === 205 || proxyResult.status === 304;
        const response = new Response(nullBodyStatus ? null : proxyResult.body, {
          status: proxyResult.status,
          statusText: proxyResult.statusText || '',
          headers: resHeaders,
        });
        try {
          Object.defineProperty(response, 'url', { value: targetUrl, configurable: true });
        } catch (_) {}
        return response;
      };
    }

    if (typeof window.XMLHttpRequest === 'function') {
      const OrigXHR = window.XMLHttpRequest;
      const XHR_EVENTS = [
        'readystatechange',
        'loadstart',
        'progress',
        'load',
        'error',
        'abort',
        'timeout',
        'loadend',
      ];

      class ProxiedXMLHttpRequest {
        constructor() {
          this._native = new OrigXHR();
          this._listeners = new Map();
          this._onHandlers = {};
          this._isProxy = false;
          this._method = 'GET';
          this._url = '';
          this._headers = [];
          this._readyState = 0;
          this._status = 0;
          this._statusText = '';
          this._resHeaders = [];
          this._bodyBuffer = new ArrayBuffer(0);
          this._responseTextCache = null;
          this._overrideMime = '';
          this._responseType = '';
          this._timeout = 0;
          this._withCredentials = false;
          this._aborted = false;
          this._inFlight = false;
          this._timeoutId = null;

          for (const type of XHR_EVENTS) {
            this._native.addEventListener(type, ev => {
              if (!this._isProxy) this._emit(type, ev);
            });
          }
        }

        addEventListener(type, listener) {
          if (typeof listener !== 'function') return;
          if (!this._listeners.has(type)) this._listeners.set(type, new Set());
          this._listeners.get(type).add(listener);
        }

        removeEventListener(type, listener) {
          this._listeners.get(type)?.delete(listener);
        }

        _emit(type, rawEvent) {
          const event =
            rawEvent && typeof rawEvent === 'object'
              ? rawEvent
              : typeof Event === 'function'
                ? new Event(type)
                : { type, target: this, currentTarget: this };
          const handler = this._onHandlers[`on${type}`];
          if (typeof handler === 'function') {
            try {
              handler.call(this, event);
            } catch (_) {}
          }
          const set = this._listeners.get(type);
          if (set) {
            for (const fn of [...set]) {
              try {
                fn.call(this, event);
              } catch (_) {}
            }
          }
        }

        open(method, url, asyncFlag = true, user = null, password = null) {
          this._clearTimer();
          this._aborted = false;
          this._inFlight = false;
          this._headers = [];
          this._status = 0;
          this._statusText = '';
          this._resHeaders = [];
          this._bodyBuffer = new ArrayBuffer(0);
          this._responseTextCache = null;

          const targetUrl = asyncFlag !== false ? isLoopbackHttpUrl(url) : null;
          if (targetUrl) {
            this._isProxy = true;
            this._method = String(method || 'GET').toUpperCase();
            this._url = targetUrl;
            this._readyState = 1;
            this._emit('readystatechange');
            return;
          }

          this._isProxy = false;
          this._url = String(url);
          this._method = String(method || 'GET').toUpperCase();
          if (user !== null || password !== null) {
            return this._native.open(method, url, asyncFlag, user, password);
          }
          return this._native.open(method, url, asyncFlag);
        }

        setRequestHeader(name, value) {
          if (this._isProxy) {
            if (this._readyState !== 1) throw new Error('InvalidStateError');
            this._headers.push([String(name), String(value)]);
            return;
          }
          return this._native.setRequestHeader(name, value);
        }

        overrideMimeType(mime) {
          if (this._isProxy) {
            this._overrideMime = String(mime || '');
            return;
          }
          return this._native.overrideMimeType(mime);
        }

        getAllResponseHeaders() {
          if (!this._isProxy) return this._native.getAllResponseHeaders();
          if (this._readyState < 2 || !this._resHeaders.length) return '';
          return (
            this._resHeaders.map(([k, v]) => `${k.toLowerCase()}: ${v}`).join('\r\n') + '\r\n'
          );
        }

        getResponseHeader(name) {
          if (!this._isProxy) return this._native.getResponseHeader(name);
          if (this._readyState < 2) return null;
          const target = String(name || '').toLowerCase();
          const vals = this._resHeaders
            .filter(([k]) => k.toLowerCase() === target)
            .map(([, v]) => v);
          return vals.length ? vals.join(', ') : null;
        }

        _clearTimer() {
          if (this._timeoutId !== null) {
            clearTimeout(this._timeoutId);
            this._timeoutId = null;
          }
        }

        abort() {
          if (!this._isProxy) return this._native.abort();
          this._clearTimer();
          this._aborted = true;
          const wasRunning = this._inFlight;
          this._inFlight = false;
          this._status = 0;
          this._statusText = '';
          this._readyState = 4;
          if (wasRunning) {
            this._emit('readystatechange');
            this._emit('abort');
            this._emit('loadend');
          }
          this._readyState = 0;
        }

        async send(body = null) {
          if (!this._isProxy) return this._native.send(body);
          if (this._readyState !== 1 || this._inFlight) throw new Error('InvalidStateError');
          this._inFlight = true;
          this._aborted = false;
          let timedOut = false;
          this._emit('loadstart');

          const reqHeaders = [...this._headers];
          const reqTimeout = this._timeout > 0 ? this._timeout : 120000;
          let timeoutPromise = null;
          if (this._timeout > 0) {
            timeoutPromise = new Promise((_, reject) => {
              this._timeoutId = setTimeout(() => {
                timedOut = true;
                reject(new Error('Request timed out'));
              }, this._timeout);
            });
          }

          try {
            const payload =
              this._method === 'GET' || this._method === 'HEAD'
                ? null
                : await serializeBody(body, reqHeaders);
            if (this._aborted || timedOut) return;

            const proxyPromise = bridge.localProxy({
              url: this._url,
              method: this._method,
              headers: reqHeaders,
              body: payload,
              timeoutMs: reqTimeout,
            });
            const res = timeoutPromise
              ? await Promise.race([proxyPromise, timeoutPromise])
              : await proxyPromise;

            if (this._aborted || timedOut) return;
            this._clearTimer();
            this._inFlight = false;
            this._status = res.status;
            this._statusText = res.statusText || '';
            this._resHeaders = Array.isArray(res.headers) ? res.headers : [];
            this._bodyBuffer = res.body instanceof ArrayBuffer ? res.body : new ArrayBuffer(0);
            this._responseTextCache = null;

            this._readyState = 2;
            this._emit('readystatechange');
            if (this._aborted) return;
            this._readyState = 3;
            this._emit('readystatechange');
            if (this._aborted) return;
            this._readyState = 4;
            this._emit('readystatechange');
            this._emit('load');
            this._emit('loadend');
          } catch (_) {
            this._clearTimer();
            if (this._aborted) return;
            this._inFlight = false;
            this._status = 0;
            this._statusText = '';
            this._readyState = 4;
            this._emit('readystatechange');
            this._emit(timedOut ? 'timeout' : 'error');
            this._emit('loadend');
          }
        }

        _decodeText() {
          if (this._responseTextCache === null) {
            this._responseTextCache = new TextDecoder('utf-8').decode(this._bodyBuffer);
          }
          return this._responseTextCache;
        }

        get readyState() {
          return this._isProxy ? this._readyState : this._native.readyState;
        }
        get status() {
          return this._isProxy ? this._status : this._native.status;
        }
        get statusText() {
          return this._isProxy ? this._statusText : this._native.statusText;
        }
        get responseURL() {
          return this._isProxy ? (this._readyState >= 2 ? this._url : '') : this._native.responseURL;
        }
        get responseText() {
          if (!this._isProxy) return this._native.responseText;
          if (this._responseType !== '' && this._responseType !== 'text') {
            throw new Error('InvalidStateError');
          }
          return this._readyState >= 3 ? this._decodeText() : '';
        }
        get response() {
          if (!this._isProxy) return this._native.response;
          if (this._readyState !== 4 && this._responseType !== '' && this._responseType !== 'text') {
            return null;
          }
          switch (this._responseType) {
            case 'arraybuffer':
              return this._bodyBuffer;
            case 'blob': {
              const ct =
                this._overrideMime || this.getResponseHeader('content-type') || '';
              return new Blob([this._bodyBuffer], ct ? { type: ct } : undefined);
            }
            case 'json':
              try {
                return JSON.parse(this._decodeText());
              } catch (_) {
                return null;
              }
            default:
              return this._decodeText();
          }
        }
        get responseXML() {
          return this._isProxy ? null : this._native.responseXML;
        }
        get responseType() {
          return this._isProxy ? this._responseType : this._native.responseType;
        }
        set responseType(v) {
          this._responseType = String(v || '');
          this._native.responseType = v;
        }
        get timeout() {
          return this._isProxy ? this._timeout : this._native.timeout;
        }
        set timeout(v) {
          this._timeout = Math.max(0, Number(v) || 0);
          this._native.timeout = this._timeout;
        }
        get withCredentials() {
          return this._isProxy ? this._withCredentials : this._native.withCredentials;
        }
        set withCredentials(v) {
          this._withCredentials = Boolean(v);
          this._native.withCredentials = this._withCredentials;
        }
        get upload() {
          return this._native.upload;
        }
      }

      for (const evtName of XHR_EVENTS) {
        const prop = `on${evtName}`;
        Object.defineProperty(ProxiedXMLHttpRequest.prototype, prop, {
          configurable: true,
          enumerable: true,
          get() {
            return this._onHandlers[prop] || null;
          },
          set(fn) {
            this._onHandlers[prop] = typeof fn === 'function' ? fn : null;
          },
        });
      }
      ProxiedXMLHttpRequest.UNSENT = 0;
      ProxiedXMLHttpRequest.OPENED = 1;
      ProxiedXMLHttpRequest.HEADERS_RECEIVED = 2;
      ProxiedXMLHttpRequest.LOADING = 3;
      ProxiedXMLHttpRequest.DONE = 4;
      ProxiedXMLHttpRequest.prototype.UNSENT = 0;
      ProxiedXMLHttpRequest.prototype.OPENED = 1;
      ProxiedXMLHttpRequest.prototype.HEADERS_RECEIVED = 2;
      ProxiedXMLHttpRequest.prototype.LOADING = 3;
      ProxiedXMLHttpRequest.prototype.DONE = 4;

      window.XMLHttpRequest = ProxiedXMLHttpRequest;
    }
  }

  installLocalHttpProxy();
})();
