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
})();
