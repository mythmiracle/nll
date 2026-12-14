(() => {
  'use strict';

  const invoke = window.__TAURI__.core.invoke;
  const $ = id => document.getElementById(id);
  const SESSION_PREFIX = '__nll_session__:';
  const idbPrefixFor = id => (id ? `nll__${id}__` : '');

  const bridge = (window.__storageBridge = {
    config: { unifiedGameStorage: false },
    initialized: false,
    suspended: false,
    known: new Set(),
    catalog: new Map(),
    frame: null,
    autosaveStore: null,
    isNeutralinoConnected: () => true,
    wrapGameRender(engine, renderFn) {
      return function (...args) {
        bridge.attachGameAutosave(engine);
        return renderFn.apply(this, args);
      };
    },
    attachGameAutosave: engine => attachLauncherAutosave(bridge, engine),
    showActionToast: (text, failed) => toast(text, failed),
    async flushAll() {
      if (bridge.session) await bridge.session.flush();
    },
    async localProxy({ url, method = 'GET', headers = [], body = null, timeoutMs = 120000 }) {
      const metaBytes = new TextEncoder().encode(
        JSON.stringify({ url, method, headers, timeoutMs })
      );
      const bodyView =
        body instanceof Uint8Array
          ? body
          : body instanceof ArrayBuffer
            ? new Uint8Array(body)
            : ArrayBuffer.isView(body)
              ? new Uint8Array(body.buffer, body.byteOffset, body.byteLength)
              : new Uint8Array(0);
      const frame = new Uint8Array(4 + metaBytes.byteLength + bodyView.byteLength);
      new DataView(frame.buffer).setUint32(0, metaBytes.byteLength, true);
      frame.set(metaBytes, 4);
      if (bodyView.byteLength) frame.set(bodyView, 4 + metaBytes.byteLength);

      const resFrame = await invoke('app_local_proxy', frame.buffer);
      if (!(resFrame instanceof ArrayBuffer) || resFrame.byteLength < 4) {
        throw new Error('Invalid local proxy response frame');
      }
      const resMetaLen = new DataView(resFrame).getUint32(0, true);
      if (!resMetaLen || 4 + resMetaLen > resFrame.byteLength) {
        throw new Error('Invalid local proxy metadata length');
      }
      const resMeta = JSON.parse(
        new TextDecoder('utf-8', { fatal: true }).decode(
          new Uint8Array(resFrame, 4, resMetaLen)
        )
      );
      return {
        status: resMeta.status,
        statusText: resMeta.statusText || '',
        headers: Array.isArray(resMeta.headers) ? resMeta.headers : [],
        body: resFrame.slice(4 + resMetaLen),
      };
    },
  });
  bridge.gameStorage = createLauncherCompatibility(bridge);

  let nativeBackend = null;
  let info = null;
  let closing = false;
  let launching = false;
  let switching = false;
  let renderPending = false;
  let lastCloseError = null;
  let collectedAt = 0;
  let collectTimer = null;
  let activeTab = 'overview';
  let mobileShowDetail = false;
  let pendingDuplicatePick = null;
  let pendingZipChoice = null;
  let pendingBackupText = null;
  let lastAndroidUi = null;
  const isAndroid = () => Boolean(info?.isAndroid);
  const LAUNCHER_TITLE = 'NLL 실행기';
  const LAUNCHER_ICON_URL = 'vendor/nll-icon.png';
  const iconRgbaCache = new Map();
  let activeWindowIconUrl = null;
  let chromeApplySeq = 0;

  let debugUnlocked = false;
  let logoTapCount = 0;
  let logoTapTimer = null;
  let audioVolume = 100;
  let audioMuted = false;
  let audioSaveTimer = null;
  let activeGameZoom = 1.0;
  let boundsSaveTimer = null;
  let playStartedAt = null;
  let playGameId = null;
  let snapshotsCache = [];
  let snapshotsLoadedForId = null;
  let iconCacheBust = 0;
  let mcpStatus = null;
  let mcpTokenRevealed = false;
  let pendingUpdateManifest = null;
  let updateChecking = false;
  let updateApplying = false;
  const mcpDom = window.NllMcpAgent ? window.NllMcpAgent.createMcpDomController() : null;
  let idbSummaryCache = new Map();
  const recent = new Map();

  function esc(text) {
    return String(text ?? '')
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  function bytes(n) {
    const debug = info?.config?.debugMode;
    const unit = debug ? 1024 : 1000;
    if (n >= unit * unit) return (n / (unit * unit)).toFixed(2) + (debug ? ' MiB' : ' MB');
    if (n >= unit) return (n / unit).toFixed(1) + (debug ? ' KiB' : ' KB');
    return n + ' B';
  }

  function baseName(p) {
    return String(p || '').split(/[\\/]/).pop() || '';
  }

  function formatRelativeTime(tsSeconds) {
    if (!tsSeconds) return '기록 없음';
    const diff = Math.max(0, Math.floor(Date.now() / 1000) - tsSeconds);
    if (diff < 60) return '방금 전';
    if (diff < 3600) return `${Math.floor(diff / 60)}분 전`;
    if (diff < 86400) return `${Math.floor(diff / 3600)}시간 전`;
    return `${Math.floor(diff / 86400)}일 전`;
  }

  function formatPlayTime(secs) {
    const n = Math.floor(Number(secs) || 0);
    if (n < 60) return '';
    const hours = Math.floor(n / 3600);
    const mins = Math.floor((n % 3600) / 60);
    return hours > 0 ? `총 ${hours}시간 ${mins}분` : `총 ${mins}분`;
  }

  async function copyForUser(button, text) {
    const label = button.textContent;
    button.disabled = true;
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = '복사됨';
    } catch {
      button.textContent = '직접 선택해 주세요';
    }
    setTimeout(() => {
      button.textContent = label;
      button.disabled = false;
    }, 1800);
  }

  function renderFeedback(target, message, detail) {
    target.textContent = message;
    if (!detail || detail === message) return;
    const details = document.createElement('details');
    details.className = 'error-details';
    const summary = document.createElement('summary');
    summary.textContent = '오류 상세 정보';
    const original = document.createElement('pre');
    original.className = 'subtle-scroll';
    original.textContent = detail;
    const copy = document.createElement('button');
    copy.type = 'button';
    copy.className = 'btn-linear-secondary px-2 py-1 rounded-md';
    copy.textContent = '오류 내용 복사';
    copy.onclick = () => copyForUser(copy, detail);
    details.append(summary, original, copy);
    target.append(details);
  }

  function readableError(raw) {
    if (/__nllLibraryBackupVersion/.test(raw))
      return '모든 게임의 백업 파일을 선택해 주세요. 게임 하나만 복원하려면 세이브 관리에서 백업 불러오기를 선택하세요.';
    if (/__nllBackupVersion/.test(raw))
      return '지원하지 않는 백업 형식입니다. 최신 백업 도구로 다시 백업해 주세요.';
    if (/백업 (JSON|키|값|파서)|sessionStorage|localStorage|항목 형식이 올바르지|값이 문자열이 아닙니다/.test(raw))
      return '백업 데이터를 읽지 못했습니다. 올바른 백업 파일인지 확인해 주세요.';
    if (/^저장에 실패해 창을 유지합니다/.test(raw))
      return '저장에 실패해 창을 열어 두었습니다. 종료 버튼으로 다시 시도해 주세요.';
    if (/IndexedDB|SQLite|storage\.sqlite/i.test(raw))
      return '세이브를 처리하지 못했습니다. 저장 공간을 확인한 뒤 다시 시도해 주세요.';
    return raw;
  }

  function toast(text, failed = false, detail = '') {
    if (failed && !detail) {
      detail = String(text);
      text = readableError(detail);
    }
    const banner = $('status-banner');
    banner.classList.remove('hidden');
    renderFeedback($('status-banner-text'), text, detail);
    banner.style.color = failed ? 'var(--err)' : 'var(--ok)';
    banner.style.borderColor = failed ? 'rgba(229,72,77,0.35)' : 'rgba(76,183,130,0.35)';
    if (bridge.frame) {
      $('game-toast')?.remove();
      const el = document.createElement('div');
      el.id = 'game-toast';
      el.style.cssText =
        'position:fixed;bottom:16px;right:16px;max-width:460px;z-index:1004;background:#121316;color:#f7f8f8;padding:12px 14px;border:1px solid rgba(255,255,255,0.14);border-radius:10px;font-size:12px;box-shadow:0 16px 40px rgba(0,0,0,0.6);cursor:pointer;';
      el.style.borderColor = failed ? 'rgba(229,72,77,0.5)' : 'rgba(76,183,130,0.45)';
      el.textContent = text;
      el.onclick = () => el.remove();
      document.body.append(el);
      setTimeout(() => el.remove(), 4500);
    }
  }

  function overlay(text, sub = '잠시만 기다려 주세요.') {
    const el = $('__neu-saving-backdrop');
    el.hidden = !text;
    el.style.display = text ? 'flex' : 'none';
    $('__neu-saving-title').textContent = text || '';
    $('__neu-saving-sub').textContent = sub;
  }

  function currentKeys() {
    return [...bridge.known].filter(key => !key.startsWith('__import_') && !key.startsWith(SESSION_PREFIX));
  }

  function currentSessionKeys() {
    return [...bridge.known]
      .filter(key => key.startsWith(SESSION_PREFIX))
      .map(key => key.slice(SESSION_PREFIX.length));
  }

  async function refreshIdbSummary(gameId) {
    if (!gameId || !window.indexedDB?.databases) return;
    try {
      const prefix = idbPrefixFor(gameId);
      const list = await window.indexedDB.databases();
      const count = (list || []).filter(d => d?.name && d.name.startsWith(prefix)).length;
      if (idbSummaryCache.get(gameId) !== count) {
        idbSummaryCache.set(gameId, count);
        if (!bridge.frame) render();
      }
    } catch (_) {}
  }

  function selectedGame() {
    if (!info?.games?.length) return null;
    return info.games.find(g => g.id === info.activeGameId) || null;
  }

  function iconUrlForGame(game) {
    const raw = game?.faviconUrl;
    if (!raw) return null;
    if (iconCacheBust > 0 && raw.startsWith('/__favicon__/')) {
      return `${raw}${raw.includes('?') ? '&' : '?'}v=${iconCacheBust}`;
    }
    return raw;
  }

  function faviconHtml(game, sizePx, radiusClass) {
    const url = iconUrlForGame(game);
    if (url) {
      return `<img src="${esc(url)}" alt="" style="width:${sizePx}px;height:${sizePx}px;" class="${radiusClass} object-cover block" />`;
    }
    const ch = esc((String(game?.name || 'G').trim()[0] || 'G').toUpperCase());
    const fontSize = sizePx >= 40 ? '16px' : sizePx >= 24 ? '12px' : '10px';
    return `<div style="width:${sizePx}px;height:${sizePx}px;font-size:${fontSize};background:var(--accent-soft);color:var(--accent);" class="${radiusClass} flex items-center justify-center font-semibold select-none">${ch}</div>`;
  }

  function updateStatus(status) {
    if (status.phase === 'saved' && status.writes >= collectedAt + 64 && collectTimer === null) {
      collectedAt = status.writes;
      collectTimer = setTimeout(() => {
        collectTimer = null;
        invoke('app_collect').catch(e => console.warn('저장 정리 실패', e));
      }, 1000);
    }
    const labels = {
      saved: '저장됨',
      pending: '저장 대기',
      saving: '저장 중',
      error: '저장 실패 · 재시도 필요',
      closed: '저장 완료',
      restoring: '불러오는 중',
    };
    const label = labels[status.phase] || status.phase;
    $('sqlite-status-badge').textContent = label;
    const dot = $('sqlite-status-dot');
    const pill = $('sqlite-status-pill');
    if (status.phase === 'error') {
      dot.style.background = 'var(--err)';
      pill.style.background = 'var(--err-soft)';
      pill.style.color = 'var(--err)';
    } else if (status.phase === 'pending' || status.phase === 'saving' || status.phase === 'restoring') {
      dot.style.background = 'var(--warn)';
      pill.style.background = 'var(--warn-soft)';
      pill.style.color = 'var(--warn)';
    } else {
      dot.style.background = 'var(--ok)';
      pill.style.background = 'var(--ok-soft)';
      pill.style.color = 'var(--ok)';
    }
    const floating = $('game-save-status');
    if (floating) floating.textContent = label;
    const toolbarDot = $('game-toolbar-dot');
    if (toolbarDot) {
      toolbarDot.style.background =
        status.phase === 'error' ? '#e5484d' : status.phase === 'pending' || status.phase === 'saving' ? '#f2c94c' : '#4cb782';
    }
    if (status.error) toast(status.error, true);
    if (!bridge.frame && !renderPending) {
      renderPending = true;
      requestAnimationFrame(() => {
        renderPending = false;
        render();
      });
    }
  }

  async function refresh() {
    info = await invoke('app_info');
    if (info.config?.debugMode) debugUnlocked = true;
    if (info.config?.theme === 'light' || info.config?.theme === 'dark') {
      document.documentElement.dataset.theme = info.config.theme;
      syncAndroidUi();
    }
    syncAudioPrefsForSelection();
    bridge.catalog = new Map(
      (info.heads || [])
        .filter(v => v.request.mode === 'chunks' && !v.request.key.startsWith('__import_'))
        .map(v => [v.request.key, v.request.manifest])
    );
    bridge.known = new Set(bridge.catalog.keys());
  }

  function syncAudioPrefsForSelection() {
    const g = selectedGame();
    const rawVol = typeof g?.audioVolume === 'number' ? g.audioVolume : info?.config?.audioVolume;
    const rawMuted = typeof g?.audioMuted === 'boolean' ? g.audioMuted : info?.config?.audioMuted;
    audioVolume = typeof rawVol === 'number' ? Math.max(0, Math.min(100, Math.round(rawVol))) : 100;
    audioMuted = Boolean(rawMuted);
    if (bridge.frame) {
      try {
        bridge.gameAudio?.apply?.(audioVolume / 100, audioMuted);
      } catch (_) {}
    }
  }

  bridge.getAudioState = () => ({ volume: audioVolume, muted: audioMuted });

  function setAudioState(nextVolume, nextMuted, { immediate = false } = {}) {
    const parsedVol = Number(nextVolume);
    audioVolume = Math.max(0, Math.min(100, Math.round(Number.isFinite(parsedVol) ? parsedVol : audioVolume)));
    audioMuted = Boolean(nextMuted);
    const targetId = info?.activeGameId || null;
    const g = selectedGame();
    if (g) {
      g.audioVolume = audioVolume;
      g.audioMuted = audioMuted;
    }
    if (info?.config) {
      info.config.audioVolume = audioVolume;
      info.config.audioMuted = audioMuted;
    }
    try {
      bridge.gameAudio?.apply?.(audioVolume / 100, audioMuted);
    } catch (_) {}

    clearTimeout(audioSaveTimer);
    const volSnapshot = audioVolume;
    const muteSnapshot = audioMuted;
    const save = () => {
      const req = targetId
        ? invoke('app_set_game_preferences', {
            id: targetId,
            audioVolume: volSnapshot,
            audioMuted: muteSnapshot,
          })
        : invoke('app_set_preferences', {
            audioVolume: volSnapshot,
            audioMuted: muteSnapshot,
          });
      req.catch(e => console.warn('볼륨 설정 저장 실패', e));
    };
    if (immediate) {
      save();
    } else {
      audioSaveTimer = setTimeout(save, 200);
    }
  }

  bridge.toggleFullscreen = () =>
    invoke('app_toggle_fullscreen').catch(e => toast(e.message || String(e), true));

  function setGameZoom(nextZoom) {
    const clamped = Math.max(0.5, Math.min(2.0, Math.round(Number(nextZoom) * 100) / 100));
    if (!Number.isFinite(clamped)) return Promise.resolve(activeGameZoom);
    activeGameZoom = clamped;
    const g = selectedGame();
    if (g) g.zoom = clamped;
    return invoke('app_set_zoom', { id: g?.id || null, zoom: clamped }).catch(e => {
      toast(e.message || String(e), true);
      return activeGameZoom;
    });
  }

  bridge.stepZoom = delta => setGameZoom(delta === 0 ? 1.0 : activeGameZoom + delta);

  async function createSession() {
    bridge.initialized = false;
    collectedAt = 0;
    if (collectTimer !== null) {
      clearTimeout(collectTimer);
      collectTimer = null;
    }
    if (bridge.session) await bridge.session.close();
    bridge.session = null;
    if (nativeBackend?.dispose) await nativeBackend.dispose();
    nativeBackend = null;

    if (!info?.activeGameId) {
      recent.clear();
      bridge.initialized = true;
      return;
    }

    nativeBackend = createTauriStorageBackend({
      invoke: async (name, args, options) => {
        if (info?.testing && name === 'proto_commit' && bridge.testFailCommit) {
          bridge.testFailCommit = false;
          return invoke(name, { ...args, fail: true }, options);
        }
        return invoke(name, args, options);
      },
    });
    bridge.session = createMemoryStorageSession({ backend: nativeBackend });
    bridge.session.subscribe(updateStatus);
    const preload = [...bridge.catalog]
      .filter(
        ([key, manifest]) =>
          key === 'tavern-game' ||
          key.startsWith(SESSION_PREFIX) ||
          (manifest.bytes <= 65536 && !/^tavern-(slot-|auto-d)/.test(key))
      )
      .map(([key]) => key);
    await bridge.session.restore(preload);
    for (const key of preload) {
      const text = bridge.session.getItem(key);
      const plain = bridge.gameStorage.normalize(key, text);
      if (plain !== text) bridge.session.setItem(key, plain);
    }
    await bridge.session.flush();
    recent.clear();
    bridge.initialized = true;
    refreshIdbSummary(info.activeGameId);
    await refreshSnapshots();
  }

  function lazyRead(key) {
    if (!bridge.session) return null;
    if (bridge.session.isLoaded(key)) return bridge.session.getItem(key);
    if (!bridge.known.has(key)) return null;
    for (const old of recent.keys()) {
      if (old !== key && old !== 'tavern-game' && bridge.session.evict?.(old)) recent.delete(old);
    }
    const request = new XMLHttpRequest();
    request.open('GET', '/__value__?key=' + encodeURIComponent(key), false);
    request.send();
    if (request.status !== 200) throw new Error('저장 데이터를 읽지 못했습니다: ' + key);
    const value = JSON.parse(request.responseText);
    bridge.session.hydrate(key, value);
    recent.set(key, true);
    return bridge.session.getItem(key);
  }

  const storage = {
    getItem(raw) {
      const key = String(raw);
      const value = lazyRead(key);
      if (value === null) return null;
      const plain = bridge.gameStorage.normalize(key, value);
      if (plain !== value && !bridge.suspended && bridge.session) bridge.session.setItem(key, plain);
      return plain;
    },
    setItem(raw, value) {
      if (bridge.suspended || !bridge.session) return;
      const key = String(raw);
      if (key.startsWith('__import_')) throw new Error('Reserved storage key');
      const text = bridge.gameStorage.normalize(key, String(value));
      bridge.known.add(key);
      bridge.session.setItem(key, text);
    },
    removeItem(raw) {
      if (bridge.suspended || !bridge.session) return;
      const key = String(raw);
      bridge.session.removeItem(key);
      bridge.known.delete(key);
    },
    clear() {
      if (bridge.suspended || !bridge.session) return;
      for (const key of currentKeys()) bridge.session.removeItem(key);
      bridge.known.clear();
    },
    key(index) {
      return currentKeys()[Number(index)] ?? null;
    },
    toJSON() {
      return Object.fromEntries(currentKeys().map(key => [key, storage.getItem(key)]));
    },
  };

  bridge.proxy = new Proxy(Object.create(null), {
    get(_target, key) {
      if (key === 'length') return currentKeys().length;
      if (key === Symbol.toStringTag) return 'Storage';
      if (typeof key === 'symbol') return undefined;
      return Object.prototype.hasOwnProperty.call(storage, key) ? storage[key] : storage.getItem(key);
    },
    set(_target, key, value) {
      storage.setItem(key, value);
      return true;
    },
    deleteProperty(_target, key) {
      storage.removeItem(key);
      return true;
    },
    ownKeys: currentKeys,
    getOwnPropertyDescriptor(_target, key) {
      if (bridge.known.has(key) && !key.startsWith('__import_')) {
        return { enumerable: true, configurable: true, value: storage.getItem(key) };
      }
    },
  });

  bridge.sessionStorageProxy = new Proxy(Object.create(null), {
    get(_target, key) {
      if (key === 'length') return currentSessionKeys().length;
      if (key === Symbol.toStringTag) return 'Storage';
      if (typeof key === 'symbol') return undefined;
      if (key === 'getItem') return raw => (!bridge.session ? null : lazyRead(SESSION_PREFIX + String(raw)));
      if (key === 'setItem') {
        return (raw, value) => {
          if (bridge.suspended || !bridge.session) return;
          const k = SESSION_PREFIX + String(raw);
          bridge.known.add(k);
          bridge.session.setItem(k, String(value));
        };
      }
      if (key === 'removeItem') {
        return raw => {
          if (bridge.suspended || !bridge.session) return;
          const k = SESSION_PREFIX + String(raw);
          bridge.session.removeItem(k);
          bridge.known.delete(k);
        };
      }
      if (key === 'clear') {
        return () => {
          if (bridge.suspended || !bridge.session) return;
          for (const sKey of currentSessionKeys()) {
            const full = SESSION_PREFIX + sKey;
            bridge.session.removeItem(full);
            bridge.known.delete(full);
          }
        };
      }
      if (key === 'key') return idx => currentSessionKeys()[Number(idx)] ?? null;
      if (key === 'toJSON') {
        return () => Object.fromEntries(currentSessionKeys().map(k => [k, lazyRead(SESSION_PREFIX + k)]));
      }
      return !bridge.session ? null : lazyRead(SESSION_PREFIX + String(key));
    },
    set(_target, key, value) {
      if (bridge.suspended || !bridge.session) return true;
      const k = SESSION_PREFIX + String(key);
      bridge.known.add(k);
      bridge.session.setItem(k, String(value));
      return true;
    },
    deleteProperty(_target, key) {
      if (bridge.suspended || !bridge.session) return true;
      const k = SESSION_PREFIX + String(key);
      bridge.session.removeItem(k);
      bridge.known.delete(k);
      return true;
    },
    ownKeys: currentSessionKeys,
    getOwnPropertyDescriptor(_target, key) {
      const full = SESSION_PREFIX + String(key);
      if (bridge.known.has(full)) {
        return { enumerable: true, configurable: true, value: lazyRead(full) };
      }
    },
  });

  bridge.createScopedIndexedDBForWindow = win => {
    const prefix = idbPrefixFor(info?.activeGameId);
    if (!prefix || !win?.indexedDB || !window.NllStorageBundle?.createScopedIndexedDB) {
      return win?.indexedDB;
    }
    return window.NllStorageBundle.createScopedIndexedDB(win.indexedDB, prefix, win.IDBDatabase?.prototype);
  };

  const ALL_MODAL_IDS = [
    'modal-duplicate',
    'modal-pick-zip-html',
    'modal-duplicate-profile',
    'modal-rename',
    'modal-note',
    'modal-browser-tools',
    'modal-remove',
    'confirm-clear-modal',
    'modal-unresolved-markers',
    'modal-cmdk',
    'modal-app-settings',
    'modal-shortcut',
    'modal-update',
  ];

  function syncAndroidUi() {
    if (!isAndroid()) return;
    const anyModalOpen = ALL_MODAL_IDS.some(id => {
      const el = $(id);
      return el && !el.classList.contains('hidden');
    }) || !$('modal-guide')?.classList.contains('hidden');
    const menuOpen = Boolean($('game-menu') || $('game-confirm-modal'));
    const detailOpen = window.innerWidth < 768 && Boolean(selectedGame()) && mobileShowDetail;
    const enabled = Boolean(anyModalOpen || menuOpen || bridge.frame || detailOpen);
    const barStyle = bridge.frame ? 'game' : document.documentElement.dataset.theme === 'light' ? 'light' : 'dark';
    const state = { enabled, barStyle };
    if (lastAndroidUi?.enabled === enabled && lastAndroidUi.barStyle === barStyle) return;
    lastAndroidUi = state;
    invoke('app_set_android_ui', state).catch(() => {
      if (lastAndroidUi === state) lastAndroidUi = null;
    });
  }

  function applyPlatformUi() {
    const android = isAndroid();
    document.documentElement.dataset.platform = android ? 'android' : 'desktop';
    for (const id of [
      'row-create-shortcut',
      'row-open-game-folder',
      'settings-advanced-card',
      'btn-open-external-extractor',
      'btn-open-restore-tool',
      'btn-cmdk',
    ]) {
      $(id)?.classList.toggle('hidden', android);
    }
  }

  function closeAllModals() {
    closeVerification();
    for (const id of ALL_MODAL_IDS) {
      $(id)?.classList.add('hidden');
    }
    syncAndroidUi();
  }

  function renderResponsive() {
    const narrow = window.innerWidth < 768;
    if (!narrow) {
      $('sidebar-panel').classList.remove('hidden');
      $('detail-panel').classList.remove('hidden');
    } else {
      const hasGame = !!selectedGame();
      $('sidebar-panel').classList.toggle('hidden', hasGame && mobileShowDetail);
      $('detail-panel').classList.toggle('hidden', hasGame && !mobileShowDetail);
    }
    syncAndroidUi();
  }

  function renderMcpUi() {
    if (!info) return;
    if (info.mcpStatus) mcpStatus = info.mcpStatus;
    const adv = !!info.config?.advancedMode && !isAndroid();
    const swAdv = $('switch-advanced-mode');
    if (swAdv) {
      swAdv.dataset.on = String(adv);
      swAdv.setAttribute('aria-checked', String(adv));
    }
    const card = $('mcp-settings-card');
    if (card) card.classList.toggle('hidden', !adv);

    const active = !!mcpStatus?.active;
    const paused = !!mcpStatus?.paused;
    const headerBadge = $('header-mcp-badge');
    if (headerBadge) {
      headerBadge.classList.toggle('hidden', !active);
      headerBadge.classList.toggle('inline-flex', active);
      headerBadge.textContent = paused ? 'MCP 일시중지' : 'MCP';
      headerBadge.style.background = paused ? 'var(--warn-soft)' : 'rgba(34,211,238,0.14)';
      headerBadge.style.color = paused ? 'var(--warn)' : '#22d3ee';
    }
    const killPill = $('mcp-kill-pill');
    if (killPill) {
      killPill.classList.toggle('hidden', !active);
      killPill.classList.toggle('flex', active);
      $('mcp-kill-dot').style.background = paused ? '#f2c94c' : '#22d3ee';
      $('mcp-kill-label').textContent = paused ? 'MCP 일시중지됨 · 재개' : 'MCP 활성 · 일시중지';
    }

    if (!adv && !active) return;

    const statusDot = $('mcp-status-dot');
    const statusText = $('mcp-status-text');
    if (statusDot && statusText) {
      if (active) {
        const count = Array.isArray(mcpStatus.instances) ? mcpStatus.instances.length : 1;
        statusDot.style.background = paused ? '#f2c94c' : '#22d3ee';
        statusText.textContent =
          (mcpStatus.role === 'hub'
            ? `허브 실행 중 · 127.0.0.1:${mcpStatus.hubPort}`
            : `워커 연결됨 · 허브 :${mcpStatus.configuredPort}`) +
          ` · 창 ${count}개` +
          (paused ? ' (일시중지)' : '');
      } else {
        statusDot.style.background = 'var(--text-muted)';
        statusText.textContent = '대기 중 (현재 창 비활성)';
      }
    }

    const sessBtn = $('btn-mcp-session-toggle');
    if (sessBtn) sessBtn.textContent = active ? '지금 창에서 끄기' : '지금 창에서 켜기';
    const killBtn = $('btn-mcp-kill-toggle');
    if (killBtn) {
      killBtn.disabled = !active;
      killBtn.textContent = paused ? '재개' : '일시중지';
    }

    const mode = mcpStatus?.mode || info.config?.mcp?.mode || 'off';
    for (const [btnId, val] of [
      ['btn-mcp-mode-off', 'off'],
      ['btn-mcp-mode-shortcut', 'shortcut'],
      ['btn-mcp-mode-always', 'always'],
    ]) {
      const b = $(btnId);
      if (!b) continue;
      const on = mode === val;
      b.style.borderColor = on ? 'var(--accent)' : '';
      b.style.background = on ? 'var(--accent-soft)' : '';
      b.style.color = on ? 'var(--accent)' : '';
    }

    const portInput = $('input-mcp-port');
    if (portInput && document.activeElement !== portInput) {
      portInput.value = String(mcpStatus?.configuredPort || info.config?.mcp?.port || 39120);
    }
    const tokenInput = $('input-mcp-token');
    if (tokenInput) {
      tokenInput.value = mcpStatus?.token || info.config?.mcp?.token || '';
      tokenInput.type = mcpTokenRevealed ? 'text' : 'password';
    }
    const tokBtn = $('btn-mcp-toggle-token');
    if (tokBtn) tokBtn.textContent = mcpTokenRevealed ? '숨김' : '보기';

    const setSw = (id, val) => {
      const el = $(id);
      if (!el) return;
      el.dataset.on = String(!!val);
      el.setAttribute('aria-checked', String(!!val));
    };
    setSw('switch-mcp-auto-snapshot', mcpStatus?.autoSnapshotOnControl ?? info.config?.mcp?.autoSnapshotOnControl ?? true);
    setSw('switch-mcp-allow-eval', mcpStatus?.allowEval ?? info.config?.mcp?.allowEval ?? false);
    setSw('switch-mcp-allow-write', mcpStatus?.allowStorageWrite ?? info.config?.mcp?.allowStorageWrite ?? false);

    const gameScBtn = $('btn-mcp-shortcut-game');
    if (gameScBtn) gameScBtn.disabled = !selectedGame();
  }

  function render() {
    if (!info) return;
    applyPlatformUi();
    renderMcpUi();
    const dbg = !!info.config?.debugMode;
    if (dbg) debugUnlocked = true;
    const swDbg = $('switch-debug-mode');
    swDbg.dataset.on = String(dbg);
    swDbg.setAttribute('aria-checked', String(dbg));
    const footerBar = $('debug-footer-bar');
    if (footerBar) {
      footerBar.classList.toggle('hidden', !(debugUnlocked || dbg));
      footerBar.classList.toggle('flex', debugUnlocked || dbg);
    }
    $('header-debug-badge').classList.toggle('hidden', !dbg);
    $('header-debug-badge').classList.toggle('inline-flex', dbg);
    $('debug-root-footer').classList.toggle('hidden', !dbg);
    $('debug-root-footer').classList.toggle('flex', dbg);
    $('debug-hero-badges').classList.toggle('hidden', !dbg);
    $('debug-hero-badges').classList.toggle('flex', dbg);
    $('debug-properties-card').classList.toggle('hidden', !dbg);
    $('debug-metrics-bar').classList.toggle('hidden', !dbg);
    $('tab-btn-keys').classList.toggle('hidden', !dbg);
    $('storage-directory').textContent = info.directory || '';

    if (!dbg && activeTab === 'keys') activeTab = 'overview';

    // 사이드바 목록
    const q = $('input-game-search').value.trim().toLowerCase();
    const games = info.games || [];
    const filtered = games
      .filter(
        g =>
          g.name.toLowerCase().includes(q) ||
          String(g.htmlPath || '').toLowerCase().includes(q) ||
          String(g.note || '').toLowerCase().includes(q)
      )
      .sort((a, b) => (a.pinned === b.pinned ? 0 : a.pinned ? -1 : 1));
    $('sidebar-count').textContent = String(filtered.length);
    const list = $('game-list');
    list.replaceChildren();

    if (!filtered.length) {
      const empty = document.createElement('div');
      empty.className = 'py-6 text-center text-xs';
      empty.style.color = 'var(--text-muted)';
      empty.textContent = games.length ? '일치하는 게임이 없습니다' : '아직 추가된 게임이 없습니다';
      list.append(empty);
    } else {
      for (const g of filtered) {
        const isSelected = g.id === info.activeGameId;
        const isAuto = g.id === info.config?.autoLaunchGameId;
        const sizeVal = isSelected
          ? currentKeys().reduce((acc, k) => acc + (bridge.catalog.get(k)?.bytes || 0), 0)
          : g.totalBytes || 0;
        const countVal = isSelected ? currentKeys().length : g.keyCount || 0;
        const locked = !!g.runningElsewhere;
        const dotColor = locked
          ? 'var(--warn)'
          : !g.exists
            ? 'var(--err)'
            : countVal > 0
              ? 'var(--ok)'
              : 'var(--text-muted)';

        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = 'game-row w-full text-left px-2.5 py-2 flex items-center gap-2.5';
        btn.dataset.active = String(isSelected);
        btn.onclick = () => switchGame(g.id).catch(e => toast(e.message || String(e), true));

        const subLeft = locked
          ? '<span style="color:var(--warn);">다른 창 실행 중</span>'
          : !g.exists
            ? '<span style="color:var(--err);">파일 찾기 필요</span>'
            : dbg
              ? `<span class="font-mono">${esc(g.id)}</span>`
              : `<span>${countVal > 0 ? bytes(sizeVal) : '새 게임'}</span>`;

        btn.innerHTML = `
          <div class="relative shrink-0">
            <div class="rounded-[6px] overflow-hidden hairline" style="background:var(--bg-elevated);">
              ${faviconHtml(g, 28, 'rounded-[6px]')}
            </div>
            <span class="absolute -bottom-0.5 -right-0.5 w-2 h-2 rounded-full border" style="background:${dotColor};border-color:var(--bg-sidebar);"></span>
          </div>
          <div class="min-w-0 flex-1 space-y-0.5">
            <div class="flex items-center justify-between gap-1.5">
              <span class="text-xs font-medium truncate" style="color:${isSelected ? 'var(--text-primary)' : 'var(--text-secondary)'};">${esc(g.name)}</span>
              <span class="flex items-center gap-1 shrink-0">
                ${g.pinned ? '<svg class="w-3 h-3 shrink-0" style="color:#f2c94c;" viewBox="0 0 16 16" fill="currentColor" title="즐겨찾기 고정"><path d="M8 1.6l1.9 3.9 4.3.6-3.1 3 .7 4.3L8 11.4l-3.8 2 .7-4.3-3.1-3 4.3-.6L8 1.6z"/></svg>' : ''}
                ${isAuto ? '<span class="text-[10px] px-1 rounded font-medium" style="background:var(--accent-soft);color:var(--accent);">자동</span>' : ''}
              </span>
            </div>
            ${g.note ? `<div class="text-[11px] truncate" style="color:var(--text-muted);">${esc(g.note)}</div>` : ''}
            <div class="flex items-center justify-between gap-2 text-xs tabular-nums" style="color:var(--text-muted);">
              ${subLeft}
              <span>${g.lastPlayedAt ? formatRelativeTime(g.lastPlayedAt) : '미실행'}</span>
            </div>
          </div>
        `;
        list.append(btn);
      }
    }

    const g = selectedGame();
    $('empty-state').classList.toggle('hidden', !!g);
    $('selected-game-view').classList.toggle('hidden', !g);
    $('header-breadcrumb').textContent = g ? g.name : '라이브러리';

    if (!g) {
      $('sqlite-status-pill').classList.add('hidden');
      renderResponsive();
      return;
    }
    $('sqlite-status-pill').classList.remove('hidden');

    const keys = currentKeys();
    let total = 0;
    let large = 0;
    for (const key of keys) {
      const n = bridge.catalog.get(key)?.bytes || 0;
      total += n;
      if (n > 65536) large++;
    }

    $('detail-favicon-wrap').innerHTML = faviconHtml(g, 44, 'rounded-[10px]');
    $('detail-slot-id').textContent = g.id;
    $('detail-title').textContent = g.name;
    const pinBtn = $('btn-pin-game');
    if (pinBtn) {
      pinBtn.setAttribute('aria-pressed', String(!!g.pinned));
      pinBtn.style.color = g.pinned ? '#f2c94c' : 'var(--text-muted)';
      pinBtn.innerHTML = g.pinned
        ? '<svg class="w-3.5 h-3.5" viewBox="0 0 16 16" fill="currentColor"><path d="M8 1.6l1.9 3.9 4.3.6-3.1 3 .7 4.3L8 11.4l-3.8 2 .7-4.3-3.1-3 4.3-.6L8 1.6z"/></svg>'
        : '<svg class="w-3.5 h-3.5" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"><path d="M8 1.8l1.9 3.8 4.2.6-3 3 .7 4.2L8 11.4l-3.8 2 .7-4.2-3-3 4.2-.6L8 1.8z" stroke-linejoin="round"/></svg>';
    }
    const noteEl = $('detail-note-text');
    if (noteEl) {
      noteEl.textContent = g.note ? g.note : '메모 없음';
      noteEl.style.color = g.note ? 'var(--text-secondary)' : 'var(--text-muted)';
    }
    $('detail-path').textContent = g.htmlPath || '';
    $('detail-path').title = g.htmlPath || '';
    $('detail-db-path').textContent = g.dbPath || info.activeDbPath || '';
    $('detail-favicon-source').textContent = g.faviconSource || '없음';

    const isAutoLaunch = info.config?.autoLaunchGameId === g.id;
    $('detail-auto-pill').classList.toggle('hidden', !isAutoLaunch);
    const swAuto = $('switch-auto-launch');
    swAuto.dataset.on = String(isAutoLaunch);
    swAuto.setAttribute('aria-checked', String(isAutoLaunch));

    const lockedElsewhere = !!g.runningElsewhere;
    const summary = $('detail-user-summary');
    if (lockedElsewhere) {
      summary.style.color = 'var(--warn)';
      summary.textContent = '다른 창에서 이 프로필을 실행 중이라 변경할 수 없습니다.';
    } else if (!g.exists) {
      summary.style.color = 'var(--err)';
      summary.textContent = '게임 파일을 찾을 수 없습니다. 게임 설정에서 게임 파일 변경을 선택해 주세요.';
    } else {
      summary.style.color = 'var(--text-secondary)';
      const playedLabel = g.lastPlayedAt ? `최근 플레이: ${formatRelativeTime(g.lastPlayedAt)}` : '아직 플레이 기록 없음';
      const totalLabel = formatPlayTime(g.totalPlaySecs);
      summary.textContent = `${playedLabel}${totalLabel ? ` · ${totalLabel}` : ''} · ${keys.length ? `세이브 ${bytes(total)}` : '저장된 세이브 없음'}`;
    }

    const fileBadge = $('detail-file-badge');
    if (!g.exists) {
      fileBadge.style.background = 'var(--err-soft)';
      fileBadge.style.color = 'var(--err)';
      fileBadge.innerHTML = '<span class="w-1.5 h-1.5 rounded-full" style="background:var(--err);"></span>파일 누락';
    } else {
      fileBadge.style.background = 'var(--ok-soft)';
      fileBadge.style.color = 'var(--ok)';
      fileBadge.innerHTML = '<span class="w-1.5 h-1.5 rounded-full" style="background:var(--ok);"></span>원본 파일 유지';
    }

    const savePill = $('overview-save-pill');
    if (keys.length) {
      savePill.style.background = 'var(--ok-soft)';
      savePill.style.color = 'var(--ok)';
      savePill.innerHTML = `<span class="w-1.5 h-1.5 rounded-full" style="background:var(--ok);"></span>보관 중 · ${bytes(total)}`;
    } else {
      savePill.style.background = 'var(--bg-elevated)';
      savePill.style.color = 'var(--text-secondary)';
      savePill.innerHTML = '<span class="w-1.5 h-1.5 rounded-full" style="background:var(--text-muted);"></span>새 게임';
    }

    $('settings-file-label').textContent = dbg ? g.htmlPath : `현재 연결 파일: ${baseName(g.htmlPath)}`;
    $('btn-launch-game').disabled = !g.exists || !bridge.initialized || lockedElsewhere;
    $('btn-launch-game').title = lockedElsewhere ? '다른 실행기 창에서 이미 실행 중입니다' : '';
    for (const lockBtnId of [
      'btn-import-backup',
      'btn-browser-import-now',
      'btn-clear-storage',
      'btn-replace-html',
      'btn-remove-with-data',
      'btn-create-snapshot',
    ]) {
      const b = $(lockBtnId);
      if (b) {
        b.disabled = lockedElsewhere;
        b.title = lockedElsewhere ? '다른 창에서 실행 중에는 변경할 수 없습니다' : '';
      }
    }
    const browserTargetEl = $('browser-tools-target-game');
    if (browserTargetEl) browserTargetEl.textContent = g.name;
    const resetIconBtn = $('btn-reset-icon');
    if (resetIconBtn) {
      resetIconBtn.disabled = !g.hasCustomIcon;
    }
    renderSnapshots(g);

    $('metric-total-keys').textContent = `${keys.length}개`;
    $('metric-ext-keys').textContent = `${large}개`;
    $('metric-total-size').textContent = bytes(total);
    const idbCount = idbSummaryCache.get(g.id) ?? 0;
    const extraEl = $('metric-extra-storage');
    if (extraEl) extraEl.textContent = `session ${currentSessionKeys().length} · IDB ${idbCount}`;
    $('tab-keys-count').textContent = String(keys.length);

    document.querySelectorAll('.tab-item').forEach(t => {
      t.dataset.active = String(t.dataset.tab === activeTab);
    });
    ['overview', 'keys', 'settings'].forEach(t => {
      $(`tab-${t}`).classList.toggle('hidden', activeTab !== t);
    });

    const keySearch = $('input-launcher-key-search').value.toLowerCase();
    const matched = keys.filter(v => v.toLowerCase().includes(keySearch)).sort();
    const keyList = $('external-files-list');
    keyList.replaceChildren();
    if (!matched.length) {
      const empty = document.createElement('div');
      empty.className = 'py-8 text-center text-xs';
      empty.style.color = 'var(--text-muted)';
      empty.textContent = keys.length ? '일치하는 키가 없습니다.' : '저장된 데이터가 없는 깨끗한 독립 저장공간입니다.';
      keyList.append(empty);
    } else {
      for (const key of matched) {
        const size = bridge.catalog.get(key)?.bytes || 0;
        const row = document.createElement('div');
        row.className = 'px-4 py-2.5 flex items-center justify-between gap-3 text-xs';
        row.style.borderColor = 'var(--border-subtle)';
        row.innerHTML = `
          <div class="flex items-center gap-2.5 min-w-0">
            <span class="font-mono font-medium truncate">${esc(key)}</span>
            <span class="text-xs px-1.5 py-0.5 rounded shrink-0" style="background:var(--bg-elevated);color:var(--text-muted);border:1px solid var(--border-subtle);">${size > 65536 ? 'Chunk' : 'Inline'}</span>
          </div>
          <span class="font-mono tabular-nums shrink-0" style="color:var(--text-secondary);">${bytes(size)}</span>
        `;
        keyList.append(row);
      }
    }

    renderResponsive();
  }

  async function switchGame(id) {
    if (switching || !id || id === info?.activeGameId) {
      mobileShowDetail = true;
      renderResponsive();
      return;
    }
    switching = true;
    try {
      if (bridge.frame) await returnToLauncher();
      overlay('게임을 전환하는 중...');
      await bridge.flushAll();
      await invoke('app_select_game', { id });
      await refresh();
      await createSession();
      mobileShowDetail = true;
      render();
    } finally {
      switching = false;
      overlay(null);
    }
  }

  async function renderIconRgba(url, size = 64) {
    if (!url) return null;
    let resolved = String(url);
    try {
      resolved = new URL(url, location.href).href;
    } catch (_) {}
    if (iconRgbaCache.has(resolved)) return iconRgbaCache.get(resolved);
    try {
      const img = await new Promise((resolve, reject) => {
        const el = new Image();
        try {
          const u = new URL(resolved);
          if (u.protocol !== 'data:' && u.protocol !== 'blob:' && u.origin !== location.origin) {
            el.crossOrigin = 'anonymous';
          }
        } catch (_) {}
        el.onload = () => resolve(el);
        el.onerror = () => reject(new Error('icon load failed'));
        el.src = resolved;
      });
      const w = img.naturalWidth || size;
      const h = img.naturalHeight || size;
      const canvas = document.createElement('canvas');
      canvas.width = size;
      canvas.height = size;
      const ctx = canvas.getContext('2d');
      if (!ctx) return null;
      const scale = Math.min(size / w, size / h);
      const dw = Math.max(1, Math.round(w * scale));
      const dh = Math.max(1, Math.round(h * scale));
      const dx = Math.floor((size - dw) / 2);
      const dy = Math.floor((size - dh) / 2);
      ctx.clearRect(0, 0, size, size);
      ctx.drawImage(img, dx, dy, dw, dh);
      const result = {
        rgba: Array.from(ctx.getImageData(0, 0, size, size).data),
        width: size,
        height: size,
      };
      if (iconRgbaCache.size >= 16) {
        const oldest = iconRgbaCache.keys().next().value;
        iconRgbaCache.delete(oldest);
      }
      iconRgbaCache.set(resolved, result);
      return result;
    } catch (_) {
      return null;
    }
  }

  async function applyWindowChrome({ title, iconUrl } = {}) {
    const seq = ++chromeApplySeq;
    const payload = {};
    if (typeof title === 'string' && title.trim()) {
      payload.title = title.trim();
    }
    const targetIcon = iconUrl || null;
    if (targetIcon && targetIcon !== activeWindowIconUrl) {
      const rendered = await renderIconRgba(targetIcon);
      if (seq !== chromeApplySeq) return;
      if (rendered) {
        payload.iconRgba = rendered.rgba;
        payload.iconWidth = rendered.width;
        payload.iconHeight = rendered.height;
        activeWindowIconUrl = targetIcon;
      }
    }
    if (seq !== chromeApplySeq) return;
    if (!payload.title && !payload.iconRgba) return;
    await invoke('app_set_window_chrome', payload);
  }

  function restoreLauncherWindowChrome() {
    applyWindowChrome({ title: LAUNCHER_TITLE, iconUrl: LAUNCHER_ICON_URL }).catch(() => {});
  }

  bridge.onGameMetaChanged = ({ title, iconHref, titleChanged } = {}) => {
    if (!bridge.frame) return;
    const allowedIcon =
      typeof iconHref === 'string' &&
      (iconHref.startsWith('data:image/') ||
        iconHref.startsWith('blob:') ||
        iconHref.startsWith(location.origin + '/'));
    const nextTitle = titleChanged && typeof title === 'string' && title.trim() ? title.trim() : null;
    const nextIcon = allowedIcon && iconHref !== activeWindowIconUrl ? iconHref : null;
    if (nextTitle || nextIcon) {
      applyWindowChrome({ title: nextTitle, iconUrl: nextIcon }).catch(() => {});
      if (nextTitle) {
        const titleEl = $('game-menu')?.querySelector('.game-menu-title');
        if (titleEl) titleEl.textContent = nextTitle;
      }
    }
  };

  async function returnToLauncher() {
    overlay('변경된 데이터를 저장하는 중...');
    try {
      await recordPlayTime();
      await bridge.flushAll();
      bridge.suspended = true;
      if ($('game-guide').open) $('game-guide').close();
      bridge.frame?.remove();
      bridge.frame = null;
      syncAndroidUi();
      bridge.autosaveStore = null;
      bridge.resumeAutosave = null;
      bridge.gameAudio = null;
      $('game-confirm-modal')?.remove();
      closeGameMenu();
      activeGameZoom = 1.0;
      invoke('app_set_zoom', { zoom: 1.0 }).catch(() => {});
      restoreLauncherWindowChrome();
      await invoke('app_unmount_game').catch(() => {});
      await refresh();
      await refreshSnapshots();
      render();
      $('launcher-main-container').style.display = '';
      syncAndroidUi();
    } finally {
      bridge.suspended = false;
      overlay(null);
      syncAndroidUi();
    }
  }
  bridge.returnToLauncher = returnToLauncher;

  bridge.reloadStorage = async () => {
    if (bridge.frame) await returnToLauncher();
    await refresh();
    await createSession();
    render();
  };

  async function launch() {
    if (!bridge.initialized) throw new Error('저장소 준비가 완료되지 않았습니다.');
    if (!info?.activeGameId) throw new Error('실행할 게임을 먼저 선택해 주세요.');
    if (bridge.frame) return bridge.frame;
    if (launching) throw new Error('게임을 준비하고 있습니다.');
    launching = true;
    overlay('게임을 준비하는 중...');
    try {
      await bridge.flushAll();
      if (bridge.session?.status().error) throw new Error(bridge.session.status().error);
      try {
        await createAutoSnapshot('pre-launch', false);
      } catch (e) {
        console.warn('실행 전 자동 스냅샷 실패', e);
      }
      const meta = await invoke('app_game_runtime');
      let rewrittenRuntime = null;
      if (meta.runtime !== null && bridge.gameStorage.enabled()) {
        rewrittenRuntime = bridge.gameStorage.rewriteRuntime(meta.runtime);
      }
      const url = await invoke('app_prepare_game', {
        rewrittenRuntime,
        unifiedStorage: bridge.gameStorage.enabled(),
      });

      bridge.suspended = false;
      bridge._gameAutosaveSuspended = false;
      bridge.autosaveStore = null;

      const g = selectedGame();
      syncAudioPrefsForSelection();
      activeGameZoom = typeof g?.zoom === 'number' ? g.zoom : 1.0;
      invoke('app_set_zoom', { zoom: activeGameZoom }).catch(() => {});
      const frame = document.createElement('iframe');
      frame.id = 'game-frame';
      frame.title = g?.name || '게임';
      frame.allow = 'autoplay; fullscreen';
      frame.allowFullscreen = true;
      bridge.frame = frame;
      syncAndroidUi();
      applyWindowChrome({
        title: g?.name || '게임',
        iconUrl: iconUrlForGame(g) || LAUNCHER_ICON_URL,
      }).catch(() => {});

      $('launcher-main-container').style.display = 'none';
      document.body.append(frame);
      await new Promise((resolve, reject) => {
        frame.onload = resolve;
        frame.onerror = reject;
        frame.src = url;
      });
      playStartedAt = Date.now();
      playGameId = g?.id || info?.activeGameId || null;
      showGameGuide(true);
      syncAndroidUi();
      return frame;
    } finally {
      launching = false;
      overlay(null);
      syncAndroidUi();
    }
  }
  bridge.launchConfiguredGame = launch;

  async function refreshRunningGame() {
    if (!bridge.frame || launching) return;
    overlay('게임을 다시 불러오는 중...');
    try {
      await bridge.flushAll();
      bridge.autosaveStore = null;
      bridge.resumeAutosave = null;
      bridge.gameAudio = null;
      const meta = await invoke('app_game_runtime');
      let rewrittenRuntime = null;
      if (meta.runtime !== null && bridge.gameStorage.enabled()) {
        rewrittenRuntime = bridge.gameStorage.rewriteRuntime(meta.runtime);
      }
      const url = await invoke('app_prepare_game', {
        rewrittenRuntime,
        unifiedStorage: bridge.gameStorage.enabled(),
      });
      await new Promise((resolve, reject) => {
        bridge.frame.onload = resolve;
        bridge.frame.onerror = reject;
        bridge.frame.src = url;
      });
      toast('게임을 새로고침했습니다.');
    } finally {
      overlay(null);
    }
  }

  function showGameGuide(firstLaunch = false) {
    const guide = $('game-guide');
    if (!bridge.frame || guide.open) return;
    if (firstLaunch && (info.testing || info.config.inGameGuideSeen || $('game-menu'))) return;
    guide.showModal();
    guide.scrollTop = 0;
    $('game-guide-dismiss').focus({ preventScroll: true });
  }

  function dismissGameGuide(restoreFocus = true) {
    const guide = $('game-guide');
    if (!guide.open) return;
    guide.close();
    if (!info.config.inGameGuideSeen) {
      info.config.inGameGuideSeen = true;
      invoke('app_set_preferences', { inGameGuideSeen: true }).catch(err => {
        console.warn('게임 조작 안내 설정 저장 실패', err);
      });
    }
    if (restoreFocus) bridge.frame?.focus({ preventScroll: true });
  }

  function closeGameMenu(restoreFocus = false) {
    const menu = $('game-menu');
    const backdrop = $('game-menu-backdrop');
    if (!menu && !backdrop) return false;
    menu?.remove();
    backdrop?.remove();
    if (restoreFocus && !$('game-confirm-modal') && bridge.frame) {
      try {
        bridge.frame.focus({ preventScroll: true });
      } catch (_) {}
    }
    syncAndroidUi();
    return true;
  }
  bridge.closeMenu = () => closeGameMenu(true);

  function confirmGameAction({ title, message, confirmLabel, danger = false }) {
    $('game-confirm-modal')?.remove();
    return new Promise(resolve => {
      const modal = document.createElement('div');
      modal.id = 'game-confirm-modal';
      const card = document.createElement('div');
      card.className = 'game-confirm-card';
      card.setAttribute('role', 'dialog');
      card.setAttribute('aria-modal', 'true');

      const heading = document.createElement('h3');
      heading.className = 'game-confirm-title';
      heading.textContent = title;

      const body = document.createElement('p');
      body.className = 'game-confirm-message';
      body.textContent = message;

      const actions = document.createElement('div');
      actions.className = 'game-confirm-actions';

      const cancelBtn = document.createElement('button');
      cancelBtn.type = 'button';
      cancelBtn.className = 'game-confirm-cancel';
      cancelBtn.textContent = '계속 플레이';

      const okBtn = document.createElement('button');
      okBtn.type = 'button';
      okBtn.className = danger ? 'game-confirm-ok danger' : 'game-confirm-ok';
      okBtn.textContent = confirmLabel;

      const finish = accepted => {
        window.removeEventListener('keydown', onKeyDown, true);
        modal.remove();
        resolve(accepted);
      };
      const onKeyDown = e => {
        if (e.key === 'Escape') {
          e.preventDefault();
          e.stopPropagation();
          finish(false);
        }
      };

      cancelBtn.onclick = () => finish(false);
      okBtn.onclick = () => finish(true);
      modal.onclick = e => {
        if (e.target === modal) finish(false);
      };

      actions.append(cancelBtn, okBtn);
      card.append(heading, body, actions);
      modal.append(card);
      document.body.append(modal);
      window.addEventListener('keydown', onKeyDown, true);
      cancelBtn.focus();
    });
  }

  bridge.openMenu = (x, y) => {
    dismissGameGuide(false);
    closeGameMenu();
    const backdrop = document.createElement('div');
    backdrop.id = 'game-menu-backdrop';
    backdrop.addEventListener('pointerup', e => {
      if (e.button === 0) {
        e.preventDefault();
        e.stopPropagation();
        closeGameMenu(true);
      }
    });
    backdrop.addEventListener('click', e => {
      e.preventDefault();
      e.stopPropagation();
      closeGameMenu(true);
    });
    backdrop.addEventListener('contextmenu', e => {
      if (e.shiftKey) {
        closeGameMenu(true);
        return;
      }
      e.preventDefault();
      e.stopPropagation();
      bridge.openMenu(e.clientX, e.clientY);
    });

    const menu = document.createElement('div');
    menu.id = 'game-menu';
    menu.tabIndex = -1;

    const g = selectedGame();
    const header = document.createElement('div');
    header.className = 'game-menu-header';
    const nameSpan = document.createElement('span');
    nameSpan.className = 'game-menu-title';
    nameSpan.textContent = g?.name || '게임';

    const rightWrap = document.createElement('span');
    rightWrap.className = 'game-menu-right';
    const statusWrap = document.createElement('span');
    statusWrap.className = 'game-menu-status';
    const dot = document.createElement('span');
    dot.id = 'game-toolbar-dot';
    dot.className = 'game-menu-dot';
    dot.style.background = $('sqlite-status-dot')?.style.background || '#4cb782';
    const statusSpan = document.createElement('span');
    statusSpan.id = 'game-save-status';
    statusSpan.textContent = $('sqlite-status-badge')?.textContent || '저장됨';
    statusWrap.append(dot, statusSpan);

    const closeBtn = document.createElement('button');
    closeBtn.type = 'button';
    closeBtn.className = 'game-menu-close';
    closeBtn.setAttribute('aria-label', '메뉴 닫기');
    closeBtn.title = '닫기 (Esc)';
    closeBtn.textContent = '×';
    closeBtn.onclick = () => closeGameMenu(true);

    rightWrap.append(statusWrap, closeBtn);
    header.append(nameSpan, rightWrap);

    const divider = document.createElement('div');
    divider.className = 'game-menu-divider';

    const audioRow = document.createElement('div');
    audioRow.className = 'game-menu-audio';

    const muteBtn = document.createElement('button');
    muteBtn.type = 'button';
    muteBtn.className = 'game-menu-mute';

    const slider = document.createElement('input');
    slider.type = 'range';
    slider.min = '0';
    slider.max = '100';
    slider.step = '1';
    slider.className = 'game-menu-volume';
    slider.setAttribute('aria-label', '게임 볼륨');

    const volLabel = document.createElement('span');
    volLabel.className = 'game-menu-vol-label';

    const speakerSvg = level => {
      const base = '<path d="M2.5 6.2h2.6l3.4-2.8v9.2L5.1 9.8H2.5a.8.8 0 0 1-.8-.8V7a.8.8 0 0 1 .8-.8Z" fill="currentColor"/>';
      if (level === 'mute') {
        return `<svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">${base}<path d="m11 5.7 3.2 4.6m0-4.6L11 10.3" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>`;
      }
      if (level === 'low') {
        return `<svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">${base}<path d="M11 6a2.8 2.8 0 0 1 0 4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>`;
      }
      return `<svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">${base}<path d="M10.7 6a2.8 2.8 0 0 1 0 4m2.1-5.8a5.4 5.4 0 0 1 0 7.6" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>`;
    };

    const syncAudioUi = () => {
      const effectiveVol = audioMuted ? 0 : audioVolume;
      slider.value = String(audioVolume);
      slider.dataset.muted = String(audioMuted);
      slider.style.setProperty('--vol-pct', `${effectiveVol}%`);
      muteBtn.dataset.muted = String(audioMuted);
      muteBtn.title = audioMuted ? '음소거 해제' : '음소거';
      muteBtn.setAttribute('aria-label', audioMuted ? '음소거 해제' : '음소거');
      muteBtn.innerHTML = speakerSvg(
        audioMuted || audioVolume === 0 ? 'mute' : audioVolume <= 45 ? 'low' : 'high'
      );
      volLabel.textContent = audioMuted ? '음소거' : `${audioVolume}%`;
    };

    muteBtn.onclick = () => {
      if (audioMuted) {
        const restored = audioVolume > 0 ? audioVolume : 50;
        setAudioState(restored, false, { immediate: true });
      } else {
        setAudioState(audioVolume, true, { immediate: true });
      }
      syncAudioUi();
    };
    slider.addEventListener('input', () => {
      const v = Number(slider.value);
      setAudioState(v, v > 0 ? false : audioMuted);
      syncAudioUi();
    });
    slider.addEventListener('change', () => {
      const v = Number(slider.value);
      setAudioState(v, v > 0 ? false : audioMuted, { immediate: true });
      syncAudioUi();
    });
    syncAudioUi();

    audioRow.append(muteBtn, slider, volLabel);

    const zoomRow = document.createElement('div');
    zoomRow.className = 'game-menu-zoom';
    const zoomTag = document.createElement('span');
    zoomTag.className = 'game-menu-zoom-label';
    zoomTag.textContent = '배율';

    const zoomOutBtn = document.createElement('button');
    zoomOutBtn.type = 'button';
    zoomOutBtn.className = 'game-menu-zoom-btn';
    zoomOutBtn.textContent = '−';
    zoomOutBtn.title = '화면 축소 (Ctrl + -)';

    const zoomResetBtn = document.createElement('button');
    zoomResetBtn.type = 'button';
    zoomResetBtn.className = 'game-menu-zoom-reset';
    zoomResetBtn.title = '기본 배율 100%로 복원 (Ctrl + 0)';

    const zoomInBtn = document.createElement('button');
    zoomInBtn.type = 'button';
    zoomInBtn.className = 'game-menu-zoom-btn';
    zoomInBtn.textContent = '+';
    zoomInBtn.title = '화면 확대 (Ctrl + +)';

    const fsBtn = document.createElement('button');
    fsBtn.type = 'button';
    fsBtn.className = 'game-menu-zoom-btn game-menu-fs-btn';
    fsBtn.textContent = '전체화면';
    fsBtn.title = '전체화면 전환 (F11)';

    const syncZoomUi = () => {
      zoomResetBtn.textContent = `${Math.round(activeGameZoom * 100)}%`;
      zoomOutBtn.disabled = activeGameZoom <= 0.5;
      zoomInBtn.disabled = activeGameZoom >= 2.0;
    };
    zoomOutBtn.onclick = () => {
      bridge.stepZoom(-0.1).then(syncZoomUi);
    };
    zoomInBtn.onclick = () => {
      bridge.stepZoom(0.1).then(syncZoomUi);
    };
    zoomResetBtn.onclick = () => {
      bridge.stepZoom(0).then(syncZoomUi);
    };
    fsBtn.onclick = () => {
      closeGameMenu();
      bridge.toggleFullscreen();
    };
    syncZoomUi();
    zoomRow.append(zoomTag, zoomOutBtn, zoomResetBtn, zoomInBtn, fsBtn);

    const divider2 = document.createElement('div');
    divider2.className = 'game-menu-divider';
    if (isAndroid()) {
      menu.append(header, divider, audioRow, divider2);
    } else {
      menu.append(header, divider, audioRow, zoomRow, divider2);
    }

    const menuActions = [
      [
        'NLL 실행기로 돌아가기',
        async () => {
          const ok = await confirmGameAction({
            title: 'NLL 실행기로 돌아갈까요?',
            message: '게임 안에서 수동 저장이나 자동저장이 끝나지 않은 진행 내용은 사라질 수 있습니다. 대기 중인 저장 데이터는 안전하게 기록한 뒤 실행기로 돌아갑니다.',
            confirmLabel: '실행기로 돌아가기',
          });
          if (ok) await returnToLauncher();
        },
      ],
      [
        '이 게임 새로고침',
        async () => {
          const ok = await confirmGameAction({
            title: '게임을 새로고침할까요?',
            message: '게임 안에서 저장되지 않은 진행 내용은 사라질 수 있습니다. 대기 중인 저장 데이터를 기록한 뒤 게임 파일과 모드를 다시 불러옵니다.',
            confirmLabel: '새로고침',
          });
          if (ok) await refreshRunningGame();
        },
      ],
      ['이 게임 백업 저장', exportBackup],
      ['조작 안내', showGameGuide],
      ...(!isAndroid()
        ? [[
            '게임 폴더 열기',
            () => {
              const current = selectedGame();
              if (current) return invoke('app_open_game_folder', { id: current.id });
            },
          ]]
        : []),
      [
        '프로그램 종료',
        async () => {
          const ok = await confirmGameAction({
            title: '프로그램을 종료할까요?',
            message: '게임 안에서 수동 저장이나 자동저장이 끝나지 않은 진행 내용은 사라질 수 있습니다. 대기 중인 저장 데이터를 기록한 뒤 실행기를 종료합니다.',
            confirmLabel: '종료하기',
            danger: true,
          });
          if (ok) await invoke('app_request_close');
        },
      ],
    ];
    for (const [label, fn] of menuActions) {
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'game-menu-item';
      button.textContent = label;
      button.onclick = () => {
        closeGameMenu();
        Promise.resolve().then(fn).catch(e => toast(e.message, true));
      };
      menu.append(button);
    }
    document.body.append(backdrop, menu);
    const rect = menu.getBoundingClientRect();
    menu.style.left = Math.max(8, Math.min(x, window.innerWidth - rect.width - 8)) + 'px';
    menu.style.top = Math.max(8, Math.min(y, window.innerHeight - rect.height - 8)) + 'px';
    menu.focus({ preventScroll: true });
    syncAndroidUi();
  };

  async function captureCurrentIdbJson(gameId) {
    if (!gameId || !window.NllStorageBundle?.captureAllStorage) return '[]';
    try {
      const dumped = await window.NllStorageBundle.captureAllStorage(window, {
        idbPrefix: idbPrefixFor(gameId),
        skipWebStorage: true,
      });
      return JSON.stringify(dumped.indexedDB || []);
    } catch (_) {
      return '[]';
    }
  }

  async function refreshSnapshots() {
    const gid = info?.activeGameId;
    if (!gid) {
      snapshotsCache = [];
      snapshotsLoadedForId = null;
      return;
    }
    try {
      const items = await invoke('app_list_snapshots');
      snapshotsCache = Array.isArray(items) ? items : [];
      snapshotsLoadedForId = gid;
    } catch (e) {
      console.warn('스냅샷 목록 조회 실패', e);
    }
  }

  function renderSnapshots(g = selectedGame()) {
    const container = $('snapshots-list');
    if (!container) return;
    container.replaceChildren();
    if (!g) return;
    if (snapshotsLoadedForId !== g.id) {
      const loadingEl = document.createElement('div');
      loadingEl.className = 'p-4 text-xs';
      loadingEl.style.color = 'var(--text-muted)';
      loadingEl.textContent = '스냅샷을 확인하는 중...';
      container.append(loadingEl);
      return;
    }
    if (!snapshotsCache.length) {
      const emptyEl = document.createElement('div');
      emptyEl.className = 'p-4 text-xs';
      emptyEl.style.color = 'var(--text-muted)';
      emptyEl.textContent = '아직 생성된 스냅샷이 없습니다.';
      container.append(emptyEl);
      return;
    }
    const reasonLabels = {
      'pre-launch': '실행 전 자동',
      'pre-import': '복원 전 자동',
      'pre-clear': '초기화 전 자동',
      manual: '수동 스냅샷',
    };
    const locked = !!g.runningElsewhere;
    for (const s of snapshotsCache) {
      const row = document.createElement('div');
      row.className = 'px-4 py-2.5 flex items-center justify-between gap-3 text-xs';
      row.style.borderColor = 'var(--border-subtle)';
      const when = s.createdAt
        ? `${formatRelativeTime(s.createdAt)} · ${new Date(s.createdAt * 1000).toLocaleString('ko-KR', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' })}`
        : '기록';
      const label = reasonLabels[s.reason] || s.reason;
      const counts = info?.config?.debugMode ? ` · ${s.entryCount}개 + IDB ${s.idbCount || 0}개` : '';
      const metaText = `${when}${counts} · ${bytes(s.byteLen || 0)}`;
      row.innerHTML = `
        <div class="min-w-0 space-y-0.5">
          <div class="font-medium truncate">${esc(label)}</div>
          <div class="text-[11px] truncate" style="color:var(--text-muted);">${esc(metaText)}</div>
        </div>
        <div class="flex items-center gap-1.5 shrink-0"></div>
      `;
      const actions = row.lastElementChild;
      const restoreBtn = document.createElement('button');
      restoreBtn.type = 'button';
      restoreBtn.className = 'btn-linear-secondary h-7 px-2.5 rounded-md text-xs font-medium';
      restoreBtn.textContent = '복원';
      restoreBtn.disabled = locked;
      restoreBtn.onclick = () => restoreSnapshot(s.id).catch(e => { overlay(null); toast(e.message || String(e), true); });
      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.className = 'btn-linear-ghost h-7 px-2 rounded-md text-xs';
      delBtn.textContent = '삭제';
      delBtn.disabled = locked;
      delBtn.onclick = () => deleteSnapshot(s.id).catch(e => { overlay(null); toast(e.message || String(e), true); });
      actions.append(restoreBtn, delBtn);
      container.append(row);
    }
  }

  async function createAutoSnapshot(reason, force = false) {
    const g = selectedGame();
    if (!g || g.runningElsewhere) return { created: false, skipped: true };
    await bridge.flushAll();
    const indexedDbJson = await captureCurrentIdbJson(g.id);
    const res = await invoke('app_create_snapshot', { reason, indexedDbJson, force });
    if (res?.created) {
      await refreshSnapshots();
    }
    return res;
  }

  async function restoreSnapshot(snapshotId) {
    if (!info?.activeGameId || selectedGame()?.runningElsewhere) return;
    overlay('스냅샷을 복원하는 중...');
    try {
      const raw = await invoke('app_read_snapshot_bundle', { snapshotId });
      await importBackup(raw, { interactive: true });
      await refreshSnapshots();
      render();
    } finally {
      overlay(null);
    }
  }

  async function deleteSnapshot(snapshotId) {
    if (!info?.activeGameId || selectedGame()?.runningElsewhere) return;
    await invoke('app_delete_snapshot', { snapshotId });
    await refreshSnapshots();
    render();
    toast('스냅샷을 삭제했습니다.');
  }

  async function recordPlayTime() {
    if (!playStartedAt || !playGameId) return;
    const secs = Math.floor((Date.now() - playStartedAt) / 1000);
    const targetId = playGameId;
    playStartedAt = null;
    playGameId = null;
    if (secs > 0) {
      await invoke('app_record_play_time', { id: targetId, seconds: secs }).catch(() => {});
    }
  }

  async function exportLibraryBackup() {
    if (bridge.frame) await returnToLauncher();
    overlay('모든 게임의 세이브를 모으는 중...');
    try {
      await bridge.flushAll();
      const idbMap = {};
      if (window.NllStorageBundle?.captureAllStorage) {
        for (const g of info?.games || []) {
          try {
            const dumped = await window.NllStorageBundle.captureAllStorage(window, {
              idbPrefix: idbPrefixFor(g.id),
              skipWebStorage: true,
            });
            idbMap[g.id] = dumped.indexedDB || [];
          } catch (_) {
            idbMap[g.id] = [];
          }
        }
      }
      const res = await invoke('app_export_library', { indexedDbMapJson: JSON.stringify(idbMap) });
      if (!res.cancelled) {
        toast(`프로필 ${res.count}개의 세이브와 설정을 백업했습니다.` + (res.path && !isAndroid() ? ' ' + res.path : ''));
      }
    } finally {
      overlay(null);
    }
  }

  async function importLibraryBackup() {
    if (bridge.frame) await returnToLauncher();
    let picked;
    try {
      picked = await invoke('app_pick_library_bundle');
    } catch (err) {
      const raw = err?.message || String(err);
      const message = readableError(raw);
      toast(message === raw ? '백업을 열지 못했습니다. 모든 게임의 백업 파일인지 확인해 주세요.' : message, true, raw);
      return;
    }
    if (!picked || picked.cancelled) return;
    const entries = Array.isArray(picked.games) ? picked.games : [];
    if (!entries.length) {
      toast('백업 파일에 복원할 게임이 없습니다.', true);
      return;
    }
    const prevActiveId = info?.activeGameId || null;
    let importedCount = 0;
    let skippedCount = 0;
    overlay(`모든 게임을 복원하는 중 (0/${entries.length})...`);
    try {
      await bridge.flushAll();
      for (let i = 0; i < entries.length; i++) {
        const entry = entries[i];
        overlay(`모든 게임을 복원하는 중 (${i + 1}/${entries.length})...`, entry.name || entry.id || '');
        try {
          let target = (info?.games || []).find(g => g.id === entry.id);
          if (!target && entry.htmlPath) {
            const added = await invoke('app_add_game', { path: entry.htmlPath, name: entry.name || null });
            await refresh();
            target = (info?.games || []).find(g => g.id === added?.id) || added;
          }
          if (!target || target.runningElsewhere) {
            skippedCount++;
            continue;
          }
          await invoke('app_select_game', { id: target.id });
          await refresh();
          await createSession();
          await invoke('app_set_game_preferences', {
            id: target.id,
            audioVolume: typeof entry.audioVolume === 'number' ? entry.audioVolume : null,
            audioMuted: typeof entry.audioMuted === 'boolean' ? entry.audioMuted : null,
            zoom: typeof entry.zoom === 'number' ? entry.zoom : null,
            pinned: typeof entry.pinned === 'boolean' ? entry.pinned : false,
            note: typeof entry.note === 'string' ? entry.note : '',
          });
          if (entry.bundle) {
            await importBackup(JSON.stringify(entry.bundle), {
              interactive: false,
              skipUnresolvedMarkers: true,
              skipPreImportSnapshot: true,
            });
          }
          importedCount++;
        } catch (err) {
          console.warn('라이브러리 항목 복원 건너뜀:', entry?.name, err);
          skippedCount++;
        }
      }
      if (prevActiveId && (info?.games || []).some(g => g.id === prevActiveId)) {
        await invoke('app_select_game', { id: prevActiveId });
      }
      await refresh();
      await createSession();
      render();
      toast(`프로필 ${importedCount}개 복원 완료${skippedCount ? ` · ${skippedCount}개 건너뜀` : ''}`);
    } finally {
      overlay(null);
    }
  }

  async function exportBackup() {
    if (!info?.activeGameId) throw new Error('백업할 게임을 선택해 주세요.');
    overlay('세이브 백업을 준비하는 중...');
    bridge.suspended = true;
    try {
      await bridge.flushAll();
      const indexedDbJson = await captureCurrentIdbJson(info.activeGameId);
      const result = await invoke('app_export', { indexedDbJson });
      if (result.saved) toast('이 게임의 세이브를 백업했습니다.' + (result.path && !isAndroid() ? ' ' + result.path : ''));
    } finally {
      bridge.suspended = false;
      bridge.resumeAutosave?.();
      overlay(null);
    }
  }

  async function importBackup(raw, options = {}) {
    if (!info?.activeGameId) throw new Error('백업을 불러올 게임을 먼저 선택해 주세요.');
    if (!window.NllStorageBundle?.parseBundle) {
      throw new Error('백업 파서를 불러오지 못했습니다.');
    }
    const bundle = window.NllStorageBundle.parseBundle(raw);

    const entries = [];
    for (const [key, value] of Object.entries(bundle.localStorage)) {
      if (typeof value !== 'string') throw new Error('백업 값은 문자열이어야 합니다: ' + key);
      if (key.startsWith('__import_') || key.startsWith(SESSION_PREFIX) || new TextEncoder().encode(key).length > 210) {
        throw new Error('지원하지 않는 백업 키: ' + key);
      }
      entries.push([key, value]);
    }
    for (const [sKey, sVal] of Object.entries(bundle.sessionStorage || {})) {
      if (typeof sVal !== 'string') throw new Error('sessionStorage 값이 문자열이 아닙니다: ' + sKey);
      const fullKey = SESSION_PREFIX + sKey;
      if (new TextEncoder().encode(fullKey).length > 210) {
        throw new Error('지원하지 않는 sessionStorage 키: ' + sKey);
      }
      entries.push([fullKey, sVal]);
    }

    if (bridge.frame) await returnToLauncher();
    overlay('백업을 불러오는 중...');
    if (!options?.skipPreImportSnapshot) {
      try {
        await createAutoSnapshot('pre-import', false);
      } catch (e) {
        console.warn('복원 전 자동 스냅샷 실패', e);
      }
    }
    bridge.suspended = true;
    const prefix = '__import_' + crypto.randomUUID() + ':';
    try {
      if (bundle.indexedDB?.length && window.NllStorageBundle?.restoreIndexedDB && window.indexedDB) {
        await window.NllStorageBundle.restoreIndexedDB(window.indexedDB, bundle.indexedDB, {
          idbPrefix: idbPrefixFor(info.activeGameId),
        });
      }
      const staged = [];
      for (const [key, value] of entries) {
        const item = await nativeBackend.write(prefix + key, value, { revision: 1 });
        staged.push([key, item.id]);
      }
      await invoke('app_activate_import', { prefix, entries: staged, replace: false });
      await refresh();
      await createSession();
      render();
      const counts = info.config?.debugMode ? ` (항목 ${entries.length}개 · IndexedDB ${bundle.indexedDB?.length || 0}개)` : '';
      if (options.interactive !== false) toast('이 게임의 세이브를 복원했습니다.' + counts);
    } finally {
      bridge.suspended = false;
      overlay(null);
    }
  }
  bridge.importBackup = importBackup;

  function openZipHtmlPicker(opts) {
    pendingZipChoice = opts;
    const isAdd = opts.mode === 'add';
    $('zip-modal-title').textContent = isAdd ? '새 게임 HTML 선택' : '변경할 게임 HTML 선택';
    $('zip-name-field').classList.toggle('hidden', !isAdd);
    if (isAdd) {
      $('input-zip-game-name').value = opts.suggestedName || '새 게임';
    }
    $('btn-zip-confirm').textContent = isAdd ? '추가하기' : '변경하기';
    const list = $('zip-html-candidates');
    list.replaceChildren();
    (opts.htmlCandidates || []).forEach((rel, idx) => {
      const label = document.createElement('label');
      label.className =
        'flex items-center gap-2.5 p-2.5 rounded-lg hairline cursor-pointer hover:bg-[var(--bg-hover)] text-xs';
      label.style.background = 'var(--bg-app)';
      const radio = document.createElement('input');
      radio.type = 'radio';
      radio.name = 'zip-html-entry';
      radio.value = rel;
      radio.checked = idx === 0;
      const span = document.createElement('span');
      span.className = 'font-mono break-all';
      span.textContent = rel;
      label.append(radio, span);
      list.append(label);
    });
    $('modal-pick-zip-html').classList.remove('hidden');
  }

  async function addManagedGameEntry(stagingDir, entryRel, name) {
    overlay('새 게임을 준비하는 중...');
    try {
      await bridge.flushAll();
      await invoke('app_add_game', { stagingDir, entryRel, name });
      await refresh();
      await createSession();
      activeTab = 'overview';
      mobileShowDetail = true;
      render();
      toast(`'${name}' 게임을 추가했습니다.`);
    } finally {
      overlay(null);
    }
  }

  async function inspectAndAddPicked(picked) {
    if (!picked || picked.cancelled) return;
    if (picked.managed) {
      const candidates = Array.isArray(picked.htmlCandidates) ? picked.htmlCandidates : [];
      if (!candidates.length) {
        throw new Error('가져온 파일에서 실행 가능한 HTML을 찾지 못했습니다.');
      }
      if (candidates.length === 1) {
        await addManagedGameEntry(picked.stagingDir, candidates[0], picked.suggestedName || '새 게임');
      } else {
        openZipHtmlPicker({
          mode: 'add',
          stagingDir: picked.stagingDir,
          htmlCandidates: candidates,
          suggestedName: picked.suggestedName || '새 게임',
        });
      }
      return;
    }
    if (picked.duplicateOf) {
      pendingDuplicatePick = picked;
      $('dup-existing-name').textContent = picked.duplicateOf.name;
      $('modal-duplicate').classList.remove('hidden');
      return;
    }
    overlay('새 게임을 준비하는 중...');
    try {
      await bridge.flushAll();
      await invoke('app_add_game', { path: picked.path, name: picked.suggestedName });
      await refresh();
      await createSession();
      activeTab = 'overview';
      mobileShowDetail = true;
      render();
      toast(`'${picked.suggestedName}' 게임을 추가했습니다.`);
    } finally {
      overlay(null);
    }
  }

  async function addGameFlow() {
    if (bridge.frame) await returnToLauncher();
    const picked = await invoke('app_pick_add_game');
    await inspectAndAddPicked(picked);
  }

  async function handleDroppedFiles(paths) {
    if (!Array.isArray(paths) || !paths.length) return;
    if (bridge.frame || launching || switching || closing) return;
    const first = paths[0];
    const lower = String(first || '').toLowerCase();
    if (lower.endsWith('.html') || lower.endsWith('.htm')) {
      const picked = await invoke('app_inspect_game_path', { path: first });
      await inspectAndAddPicked(picked);
      return;
    }
    if (lower.endsWith('.json')) {
      if (!info?.activeGameId) throw new Error('백업을 복원할 게임을 먼저 선택하거나 추가해 주세요.');
      if (selectedGame()?.runningElsewhere) {
        throw new Error('다른 실행기 창에서 실행 중인 게임에는 백업을 복원할 수 없습니다.');
      }
      const raw = await invoke('app_read_text_file_for_drop', { path: first });
      await importBackup(raw, { interactive: true });
      return;
    }
    toast('HTML 게임(.html/.htm) 또는 JSON 백업(.json) 파일을 놓아 주세요.', true);
  }

  function dismissGuideModal() {
    $('modal-guide').classList.add('hidden');
    if (info?.config && !info.config.onboardingSeen) {
      info.config.onboardingSeen = true;
      invoke('app_set_preferences', { onboardingSeen: true }).catch(() => {});
    }
  }

  function renderCmdK() {
    const q = $('input-cmdk').value.trim().toLowerCase();
    const list = $('cmdk-list');
    list.replaceChildren();
    const items = [
      ...(info?.games || []).map(g => ({
        label: g.name,
        sub: info.config?.debugMode ? g.id : g.keyCount ? bytes(g.totalBytes || 0) : '새 게임',
        icon: faviconHtml(g, 18, 'rounded-[4px]'),
        action: () => {
          closeAllModals();
          switchGame(g.id).catch(e => toast(e.message, true));
        },
      })),
      {
        label: '새 게임 추가',
        sub: 'N',
        icon: null,
        action: () => {
          closeAllModals();
          addGameFlow().catch(e => toast(e.message, true));
        },
      },
      ...(debugUnlocked || info?.config?.debugMode
        ? [{
            label: info?.config?.debugMode ? '디버그 모드 끄기 (일반 사용자 화면)' : '디버그 모드 켜기 (상세 데이터·키 표시)',
            sub: 'Debug',
            icon: null,
            action: async () => {
              closeAllModals();
              await invoke('app_set_preferences', { debugMode: !info?.config?.debugMode });
              await refresh();
              render();
            },
          }]
        : []),
      {
        label: '브라우저 세이브 이어하기',
        sub: '도구',
        icon: null,
        action: () => {
          closeAllModals();
          openBrowserToolsModal();
        },
      },
      {
        label: '모든 게임 백업 내보내기',
        sub: '일괄',
        icon: null,
        action: () => {
          closeAllModals();
          exportLibraryBackup().catch(e => toast(e.message || String(e), true));
        },
      },
      {
        label: '모든 게임 백업 가져오기',
        sub: '일괄',
        icon: null,
        action: () => {
          closeAllModals();
          importLibraryBackup().catch(e => toast(e.message || String(e), true));
        },
      },
      {
        label: '실행기 설정 · MCP 고급 기능',
        sub: '설정',
        icon: null,
        action: async () => {
          closeAllModals();
          await openAppSettingsModal();
        },
      },
      {
        label: '실행기 업데이트 확인',
        sub: '업데이트',
        icon: null,
        action: () => {
          closeAllModals();
          checkForUpdates(true).catch(e => toast(e.message || String(e), true));
        },
      },
      {
        label: '사용 가이드 보기',
        sub: '?',
        icon: null,
        action: () => {
          closeAllModals();
          $('modal-guide').classList.remove('hidden');
        },
      },
      {
        label: '테마 전환 (다크 / 라이트)',
        sub: '보기',
        icon: null,
        action: async () => {
          closeAllModals();
          const next = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
          document.documentElement.dataset.theme = next;
          syncAndroidUi();
          await invoke('app_set_preferences', { theme: next });
          await refresh();
        },
      },
    ].filter(i => i.label.toLowerCase().includes(q) || i.sub.toLowerCase().includes(q));

    for (const item of items) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'w-full px-3 py-2 rounded-lg text-left text-xs flex items-center justify-between gap-2 hover:bg-[var(--bg-hover)] transition';
      btn.innerHTML = `
        <span class="flex items-center gap-2 min-w-0">
          ${item.icon ? `<span class="shrink-0">${item.icon}</span>` : ''}
          <span class="font-medium truncate">${esc(item.label)}</span>
        </span>
        <span class="font-mono text-xs shrink-0" style="color:var(--text-muted);">${esc(item.sub)}</span>
      `;
      btn.onclick = item.action;
      list.append(btn);
    }
  }

  async function close() {
    if (closing) return;
    dismissGameGuide(false);
    closing = true;
    bridge.suspended = true;
    overlay('종료 전에 저장을 확인하는 중...');
    try {
      await recordPlayTime();
      if (bridge.session) await bridge.session.close();
      if (bridge.onClosed) await bridge.onClosed();
      await invoke('app_exit');
    } catch (error) {
      lastCloseError = String(error);
      bridge.lastCloseError = lastCloseError;
      toast('저장에 실패해 창을 유지합니다. 종료 버튼으로 다시 시도할 수 있습니다. ' + error, true);
      overlay(null);
      bridge.suspended = false;
      closing = false;
    }
  }

  const action = (id, fn) => {
    const el = $(id);
    if (!el) return;
    el.addEventListener('click', () =>
      Promise.resolve()
        .then(fn)
        .catch(e => {
          overlay(null);
          toast(e.message || String(e), true);
        })
    );
  };

  const closeListener = window.__TAURI__.event.listen('launcher-close-requested', close);
  const mcpBridgeListener = window.__TAURI__.event.listen('mcp-bridge-request', event => {
    const payload = event?.payload || {};
    handleMcpBridgeRequest(payload);
  });
  const dragListener = window.__TAURI__.event.listen('launcher-file-drag', event => {
    const data = event?.payload || {};
    const dropEl = $('drop-overlay');
    if (bridge.frame || launching || switching || closing) {
      dropEl?.classList.add('hidden');
      return;
    }
    if (data.state === 'hover') {
      const hasActive = Boolean(info?.activeGameId);
      if (data.kind === 'html') {
        $('drop-overlay-title').textContent = '여기에 놓아 HTML 게임 추가';
        $('drop-overlay-sub').textContent = '기존 게임과 독립된 세이브 공간으로 라이브러리에 등록합니다.';
      } else if (data.kind === 'json') {
        $('drop-overlay-title').textContent = hasActive ? '여기에 놓아 현재 게임에 백업 복원' : '먼저 게임을 선택하거나 추가해 주세요';
        $('drop-overlay-sub').textContent = hasActive
          ? `'${selectedGame()?.name || '현재 게임'}'에 백업 파일을 복원합니다.`
          : '백업 파일을 복원할 게임 프로필이 필요합니다.';
      } else {
        $('drop-overlay-title').textContent = '지원하지 않는 파일 형식';
        $('drop-overlay-sub').textContent = '.html/.htm 게임 파일 또는 .json 백업 파일을 놓아 주세요.';
      }
      dropEl?.classList.remove('hidden');
      return;
    }
    dropEl?.classList.add('hidden');
    if (data.state === 'drop') {
      handleDroppedFiles(data.paths).catch(e => {
        overlay(null);
        toast(e.message || String(e), true);
      });
    }
  });

  // The keys are returned separately from the manifest by the native verifier.
  let verificationPinned = false;
  let verificationTimer;

  function setVerificationKeys(keys) {
    closeVerification();
    $('update-ml-key').value = keys?.mlDsa87PublicKeyBase64 || '';
    $('update-rsa-key').value = keys?.rsa4096PublicKeyPem || '';
    $('update-modal-badge').hidden = !($('update-ml-key').value && $('update-rsa-key').value);
  }

  function fitVerification() {
    const panel = $('update-verification');
    if (panel.hidden) return;
    const bottom = panel.closest('.update-card').getBoundingClientRect().bottom;
    panel.style.maxHeight = Math.max(0, bottom - panel.getBoundingClientRect().top - 8) + 'px';
  }

  function closeVerification(restoreFocus = false) {
    clearTimeout(verificationTimer);
    verificationPinned = false;
    const panel = $('update-verification');
    if (panel.hidden) return false;
    panel.hidden = true;
    const badge = $('update-modal-badge');
    badge.setAttribute('aria-expanded', 'false');
    if (restoreFocus) badge.focus({ preventScroll: true });
    return true;
  }

  function bindVerification() {
    const badge = $('update-modal-badge');
    const panel = $('update-verification');
    const inside = target => badge.contains(target) || panel.contains(target);
    const show = () => {
      clearTimeout(verificationTimer);
      if (!panel.hidden || badge.hidden) return;
      panel.hidden = false;
      panel.scrollTop = 0;
      badge.setAttribute('aria-expanded', 'true');
      fitVerification();
    };
    badge.addEventListener('click', () => {
      if (verificationPinned) return closeVerification(true);
      verificationPinned = true;
      show();
    });
    for (const el of [badge, panel]) {
      el.addEventListener('pointerenter', event => {
        if (event.pointerType === 'mouse') show();
      });
      el.addEventListener('pointerleave', event => {
        if (event.pointerType === 'mouse' && !verificationPinned) {
          verificationTimer = setTimeout(() => closeVerification(), 180);
        }
      });
    }
    panel.addEventListener('focusin', () => {
      clearTimeout(verificationTimer);
      verificationPinned = true;
    });
    $('close-verification').onclick = () => closeVerification(true);
    for (const button of panel.querySelectorAll('[data-copy-key]')) {
      button.onclick = () => copyForUser(button, $(button.dataset.copyKey).value);
    }
    for (const event of ['pointerdown', 'focusin']) {
      document.addEventListener(event, e => {
        if (!panel.hidden && !inside(e.target)) closeVerification();
      });
    }
    window.addEventListener('resize', fitVerification);
  }

  function updateErrorText(raw, installing) {
    if (/공개키가 (아직 )?설정되지/.test(raw))
      return '이 실행기에서는 자동 업데이트를 사용할 수 없습니다.';
    if (/공개키|서명 알고리즘|서명 검증|서명 (Base64|길이)|ML-DSA|RSA-|허용되지 않은 다운로드|허용된 저장소|HTTPS만/.test(raw))
      return '공식 업데이트인지 확인할 수 없어 업데이트를 중단했습니다.';
    if (/SHA-256|무결성|다운로드.*(?:크기|유효한)|검증된 APK/.test(raw))
      return '다운로드한 파일이 올바르지 않습니다. 다시 시도해 주세요.';
    if (/매니페스트|업데이트 정보|버전 형식/.test(raw))
      return '업데이트 정보를 읽지 못했습니다. 잠시 후 다시 시도해 주세요.';
    if (/쓰기 권한/.test(raw))
      return '실행기 폴더에 파일을 저장할 수 없습니다. 배포 페이지에서 새 버전을 직접 내려받아 주세요.';
    if (/앱 설치 권한|설치 창/.test(raw))
      return '설치 화면을 열지 못했습니다. 설정에서 이 실행기의 앱 설치 권한을 확인해 주세요.';
    if (/HTTP \d+/.test(raw)) return '업데이트 서버가 요청을 처리하지 못했습니다. 잠시 후 다시 시도해 주세요.';
    if (/연결 실패|연결에 실패|수신 실패|network|timed out/i.test(raw))
      return '업데이트 서버에 연결하지 못했습니다. 인터넷 연결을 확인한 뒤 다시 시도해 주세요.';
    if (/재시작에 실패/.test(raw)) return '실행기를 다시 시작하지 못했습니다. 실행기를 닫고 다시 열어 주세요.';
    return installing
      ? '업데이트를 설치하지 못했습니다. 다시 시도해 주세요.'
      : '새 버전을 확인하지 못했습니다. 잠시 후 다시 시도해 주세요.';
  }

  function showCheckError(raw) {
    const message = updateErrorText(raw, false);
    if (!$('modal-app-settings').classList.contains('hidden')) {
      renderFeedback($('update-check-feedback'), message, raw);
    } else {
      toast(message, true, raw);
    }
  }

  function applyUpdateProgressUi(p) {
    const wrap = $('update-progress-wrap');
    if (wrap) wrap.classList.remove('hidden');
    const pct = Math.max(0, Math.min(100, Number(p?.percent || 0)));
    if ($('update-progress-bar')) $('update-progress-bar').style.width = `${pct}%`;
    if ($('update-progress-pct')) $('update-progress-pct').textContent = `${pct}%`;
    const labels = {
      connecting: '업데이트를 준비하는 중...',
      downloading: `업데이트 다운로드 중 (${bytes(p?.downloaded || 0)} / ${bytes(p?.total || 0)})`,
      verifying: '다운로드한 파일을 확인하는 중...',
      applying: '새 버전을 적용하는 중...',
    };
    if ($('update-progress-text')) {
      $('update-progress-text').textContent = labels[p?.phase] || '업데이트 처리 중...';
    }
  }

  const updateProgressListener = window.__TAURI__.event.listen('launcher-update-progress', event => {
    applyUpdateProgressUi(event?.payload || {});
  });

  window.addEventListener('nll-android-download-progress', event => {
    const d = event?.detail || {};
    applyUpdateProgressUi({
      phase: 'downloading',
      downloaded: d.downloaded || 0,
      total: d.total || 0,
      percent: d.percent || 0,
    });
  });

  function renderUpdateSettingsUi() {
    if (!info) return;
    const verEl = $('settings-app-version');
    if (verEl) verEl.textContent = 'v' + (info.appVersion || '0.10.0');
    const stEl = $('settings-updater-status');
    if (stEl) {
      if (!info.updaterConfigured) {
        stEl.textContent = '이 실행기에서는 자동 업데이트를 사용할 수 없습니다.';
      } else if (pendingUpdateManifest) {
        stEl.textContent = `새 버전 v${pendingUpdateManifest.version}을 사용할 수 있습니다.`;
      } else {
        stEl.textContent = '';
      }
      stEl.hidden = !stEl.textContent;
    }
    const swAuto = $('switch-auto-update');
    if (swAuto) {
      const enabled = info.config?.autoCheckUpdates !== false;
      swAuto.dataset.on = String(enabled);
      swAuto.setAttribute('aria-checked', String(enabled));
    }
    const badge = $('header-update-badge');
    if (badge) {
      const show = Boolean(pendingUpdateManifest);
      badge.classList.toggle('hidden', !show);
      badge.classList.toggle('inline-flex', show);
      if (show) badge.textContent = `업데이트 v${pendingUpdateManifest.version}`;
    }
  }

  function showUpdateBanner(manifest) {
    const banner = $('update-banner');
    const textEl = $('update-banner-text');
    if (!banner || !textEl || !manifest) return;
    textEl.textContent = `NLL 실행기 v${manifest.version}으로 업데이트할 수 있습니다.`;
    banner.classList.remove('hidden');
  }

  function openUpdateModal(manifest = pendingUpdateManifest) {
    if (!manifest) return;
    closeVerification();
    pendingUpdateManifest = manifest;
    $('update-version-pair').textContent = `v${info?.appVersion || '0.10.0'} → v${manifest.version}`;
    $('update-asset-size').textContent = bytes(manifest.size || 0);
    $('update-published-at').textContent = String(manifest.publishedAt || '').slice(0, 10) || '-';
    $('update-release-notes').textContent = (manifest.notes || '').trim() || '등록된 변경 사항이 없습니다.';
    $('update-progress-wrap').classList.add('hidden');
    $('update-error-box').classList.add('hidden');
    $('update-error-box').textContent = '';
    $('btn-update-install').textContent = isAndroid() ? '지금 다운로드 및 업데이트' : '지금 업데이트 및 재시작';
    $('btn-update-install').disabled = updateApplying;
    $('btn-update-skip').disabled = updateApplying;
    $('btn-update-later').disabled = updateApplying;
    $('modal-update').classList.remove('hidden');
    $('modal-update').querySelector('.update-body').scrollTop = 0;
  }

  async function checkForUpdates(manual = false) {
    if (updateChecking) return null;
    updateChecking = true;
    const btn = $('btn-check-update');
    const fb = $('update-check-feedback');
    if (btn && manual) {
      btn.disabled = true;
      btn.textContent = '확인 중...';
    }
    if (fb && manual) {
      fb.classList.remove('hidden');
      fb.textContent = '새 버전을 확인하는 중...';
    }
    try {
      const res = await invoke('app_check_update', { manual });
      if (!res?.configured) {
        if (manual) showCheckError(res?.error || '릴리스 서명 공개키가 아직 설정되지 않았습니다.');
        renderUpdateSettingsUi();
        return res;
      }
      if (!res.ok) {
        if (manual) showCheckError(res.error || '업데이트 확인에 실패했습니다.');
        return res;
      }
      if (res.available && res.manifest) {
        pendingUpdateManifest = res.manifest;
        setVerificationKeys(res.verificationKeys);
        renderUpdateSettingsUi();
        if (manual || !res.skipped) {
          showUpdateBanner(res.manifest);
          if (manual) {
            closeAllModals();
            openUpdateModal(res.manifest);
          }
        }
        if (fb) fb.classList.add('hidden');
      } else {
        pendingUpdateManifest = null;
        setVerificationKeys(null);
        $('update-banner')?.classList.add('hidden');
        renderUpdateSettingsUi();
        if (manual) {
          const msg = `현재 최신 버전(v${res.currentVersion || info?.appVersion || '0.10.0'})을 사용 중입니다.`;
          if (fb) fb.textContent = msg;
          toast(msg);
        }
      }
      return res;
    } catch (err) {
      if (manual) showCheckError(err?.message || String(err));
      return null;
    } finally {
      updateChecking = false;
      if (btn) {
        btn.disabled = false;
        btn.textContent = '지금 업데이트 확인';
      }
    }
  }

  async function installPendingUpdate() {
    if (!pendingUpdateManifest || updateApplying) return;
    if (bridge.frame) {
      toast('게임 실행 중에는 업데이트를 적용할 수 없습니다. 게임을 먼저 종료해 주세요.', true);
      return;
    }
    updateApplying = true;
    const errBox = $('update-error-box');
    const progWrap = $('update-progress-wrap');
    errBox.classList.add('hidden');
    errBox.textContent = '';
    progWrap.classList.remove('hidden');
    $('update-progress-bar').style.width = '0%';
    $('update-progress-pct').textContent = '0%';
    $('update-progress-text').textContent = '세이브를 안전하게 저장하는 중...';
    progWrap.scrollIntoView?.({ block: 'nearest' });
    $('btn-update-install').disabled = true;
    $('btn-update-install').textContent = '업데이트 중...';
    $('btn-update-skip').disabled = true;
    $('btn-update-later').disabled = true;
    $('btn-update-close-x').disabled = true;
    try {
      await bridge.flushAll();
      if (isAndroid()) {
        $('update-progress-text').textContent = '앱 설치 권한을 확인하고 있습니다. 설정에서 허용하고 돌아오면 다운로드가 시작됩니다.';
      }
      const applyRes = await invoke('app_download_and_apply_update', { manifest: pendingUpdateManifest });
      if (applyRes?.androidInstaller) {
        updateApplying = false;
        $('btn-update-install').disabled = false;
        $('btn-update-skip').disabled = false;
        $('btn-update-later').disabled = false;
        $('btn-update-close-x').disabled = false;
        if (applyRes.needsPermission) {
          $('btn-update-install').textContent = '다시 시도';
          progWrap.classList.add('hidden');
          const msg = '앱 설치 권한이 없어 업데이트를 중단했습니다. 다시 시도할 때 설정에서 이 앱의 설치 권한을 허용해 주세요.';
          errBox.textContent = msg;
          errBox.classList.remove('hidden');
          errBox.scrollIntoView?.({ block: 'nearest' });
        } else {
          $('btn-update-install').textContent = '지금 다운로드 및 업데이트';
          $('update-progress-text').textContent = '안드로이드 업데이트 설치 창을 열었습니다.';
          toast('설치 화면에서 업데이트를 완료해 주세요.');
        }
      }
    } catch (err) {
      updateApplying = false;
      $('btn-update-install').disabled = false;
      $('btn-update-skip').disabled = false;
      $('btn-update-later').disabled = false;
      $('btn-update-close-x').disabled = false;
      $('btn-update-install').textContent = '다시 시도';
      progWrap.classList.add('hidden');
      const raw = err?.message || String(err);
      renderFeedback(errBox, updateErrorText(raw, true), raw);
      errBox.classList.remove('hidden');
      errBox.scrollIntoView({ block: 'nearest' });
    }
  }

  async function refreshMcpStatus() {
    mcpStatus = await invoke('app_mcp_status');
    renderMcpUi();
    return mcpStatus;
  }

  function openBrowserToolsModal() {
    const g = selectedGame();
    const targetEl = $('browser-tools-target-game');
    if (targetEl) targetEl.textContent = g ? g.name : '선택된 게임 없음';
    const importBtn = $('btn-browser-import-now');
    if (importBtn) {
      const lockedElsewhere = !!g?.runningElsewhere;
      importBtn.disabled = !g || lockedElsewhere;
      importBtn.title = !g
        ? '백업을 불러올 게임을 먼저 선택해 주세요'
        : lockedElsewhere
          ? '다른 창에서 실행 중에는 변경할 수 없습니다'
          : '';
    }
    $('modal-browser-tools').classList.remove('hidden');
  }

  async function openAppSettingsModal() {
    await refreshMcpStatus().catch(() => {});
    renderUpdateSettingsUi();
    $('modal-app-settings').classList.remove('hidden');
  }

  async function createShortcutFlow(gameId, mcpMode) {
    const g = gameId ? (info?.games || []).find(item => item.id === gameId) : null;
    const iconUrl = g ? iconUrlForGame(g) || LAUNCHER_ICON_URL : LAUNCHER_ICON_URL;
    let frames = null;
    if (window.NllMcpAgent?.renderShortcutIconFrames) {
      try {
        const out = await window.NllMcpAgent.renderShortcutIconFrames(iconUrl, Boolean(mcpMode));
        frames = out?.frames || null;
      } catch (e) {
        console.warn('바로가기 아이콘 합성 건너뜀', e);
      }
    }
    const res = await invoke('app_create_shortcut', {
      id: gameId || null,
      mcpMode: Boolean(mcpMode),
      iconPngFrames: frames,
    });
    if (res?.created) {
      toast((mcpMode ? 'MCP 모드 바탕화면 바로가기를 만들었습니다: ' : '바탕화면 바로가기를 만들었습니다: ') + res.path);
    }
    return res;
  }

  async function openShortcutModal(g) {
    if (!g) return;
    const iconUrl = iconUrlForGame(g) || LAUNCHER_ICON_URL;
    $('shortcut-target-subtitle').textContent = `'${g.name}' 프로필의 바로가기 방식을 선택하세요.`;
    if (window.NllMcpAgent?.renderShortcutIconFrames) {
      try {
        const [normalPrev, mcpPrev] = await Promise.all([
          window.NllMcpAgent.renderShortcutIconFrames(iconUrl, false),
          window.NllMcpAgent.renderShortcutIconFrames(iconUrl, true),
        ]);
        if (normalPrev?.previewDataUrl) $('preview-shortcut-normal').src = normalPrev.previewDataUrl;
        if (mcpPrev?.previewDataUrl) $('preview-shortcut-mcp').src = mcpPrev.previewDataUrl;
      } catch (_) {}
    }
    $('modal-shortcut').classList.remove('hidden');
  }

  async function handleMcpBridgeRequest({ reqId, method, params = {} }) {
    if (!reqId) return;
    const reply = (ok, result = null, err = null) =>
      invoke('app_mcp_bridge_reply', { reqId, ok, result, err }).catch(() => {});

    const requireGameDom = () => {
      if (!mcpDom) throw new Error('MCP DOM 제어기가 초기화되지 않았습니다.');
      const win = bridge.frame?.contentWindow;
      const doc = bridge.frame?.contentDocument;
      if (!bridge.frame || !win || !doc) {
        throw new Error('실행 중인 게임 화면이 없습니다. 먼저 launcher_launch_game을 호출해 주세요.');
      }
      return { doc, win };
    };

    const maybeObserveAfter = async (doc, win, p) => {
      if (!p?.observeAfter) return null;
      await mcpDom.waitFor(doc, win, { idleMs: 180, timeoutMs: 2500 }).catch(() => {});
      return {
        ...mcpDom.observe(doc, win, { diffOnly: true }),
        gameErrors: Array.isArray(bridge.gameErrors) ? bridge.gameErrors.slice(-10) : [],
      };
    };

    try {
      let out = null;
      switch (method) {
        case 'launcher_status': {
          out = {
            running: Boolean(bridge.frame),
            activeTab,
            zoom: activeGameZoom,
            audio: { volume: audioVolume, muted: audioMuted },
            fullscreen: document.fullscreenElement != null,
          };
          break;
        }
        case 'launcher_select_game': {
          await switchGame(String(params.gameId || ''));
          out = { activeGameId: info?.activeGameId || null };
          break;
        }
        case 'launcher_launch_game': {
          if (params.gameId && params.gameId !== info?.activeGameId) {
            await switchGame(String(params.gameId));
          }
          if (!bridge.frame) {
            await launch();
          }
          out = { running: true, activeGameId: info?.activeGameId || null };
          break;
        }
        case 'launcher_refresh_game': {
          if (!bridge.frame) throw new Error('실행 중인 게임이 없습니다.');
          await refreshRunningGame();
          out = { refreshed: true };
          break;
        }
        case 'launcher_return_to_launcher': {
          if (bridge.frame) await returnToLauncher();
          out = { running: false };
          break;
        }
        case 'launcher_set_audio': {
          setAudioState(
            typeof params.volume === 'number' ? params.volume : audioVolume,
            typeof params.muted === 'boolean' ? params.muted : audioMuted,
            { immediate: true }
          );
          out = { volume: audioVolume, muted: audioMuted };
          break;
        }
        case 'launcher_set_display': {
          if (typeof params.zoom === 'number') {
            await setGameZoom(params.zoom);
          }
          if (typeof params.fullscreen === 'boolean') {
            await bridge.toggleFullscreen();
          }
          out = { zoom: activeGameZoom };
          break;
        }
        case 'launcher_snapshot': {
          const act = String(params.action || 'list');
          if (act === 'list') {
            const list = await invoke('app_list_snapshots');
            out = { snapshots: list };
          } else if (act === 'create') {
            out = await createAutoSnapshot('manual', true);
            render();
          } else if (act === 'restore') {
            if (!params.snapshotId) throw new Error('snapshotId가 필요합니다.');
            await restoreSnapshot(String(params.snapshotId));
            out = { restored: true, snapshotId: params.snapshotId };
          } else {
            throw new Error(`알 수 없는 snapshot action: ${act}`);
          }
          break;
        }
        case 'ensure_mcp_snapshot': {
          out = await createAutoSnapshot('pre-launch', false);
          render();
          break;
        }
        case 'game_viewport_meta': {
          const win = bridge.frame?.contentWindow || window;
          out = {
            running: Boolean(bridge.frame),
            cssWidth: win.innerWidth || window.innerWidth,
            cssHeight: win.innerHeight || window.innerHeight,
            windowWidth: window.innerWidth,
            windowHeight: window.innerHeight,
            dpr: win.devicePixelRatio || window.devicePixelRatio || 1,
            zoom: activeGameZoom,
            title: bridge.frame?.contentDocument?.title || document.title,
          };
          break;
        }
        case 'game_observe': {
          const { doc, win } = requireGameDom();
          out = {
            ...mcpDom.observe(doc, win, params),
            gameErrors: Array.isArray(bridge.gameErrors) ? bridge.gameErrors.slice(-10) : [],
          };
          break;
        }
        case 'game_wait': {
          const { doc, win } = requireGameDom();
          out = await mcpDom.waitFor(doc, win, params);
          break;
        }
        case 'game_click': {
          const { doc, win } = requireGameDom();
          const res = mcpDom.click(doc, win, params);
          const obs = await maybeObserveAfter(doc, win, params);
          out = obs ? { ...res, observe: obs } : res;
          break;
        }
        case 'game_click_xy': {
          const { doc, win } = requireGameDom();
          const res = mcpDom.clickAt(doc, win, params);
          const obs = await maybeObserveAfter(doc, win, params);
          out = obs ? { ...res, observe: obs } : res;
          break;
        }
        case 'game_type': {
          const { doc, win } = requireGameDom();
          const res = mcpDom.typeText(doc, win, params);
          const obs = await maybeObserveAfter(doc, win, params);
          out = obs ? { ...res, observe: obs } : res;
          break;
        }
        case 'game_select': {
          const { doc, win } = requireGameDom();
          const res = mcpDom.selectOption(doc, win, params);
          const obs = await maybeObserveAfter(doc, win, params);
          out = obs ? { ...res, observe: obs } : res;
          break;
        }
        case 'game_press_key': {
          const { doc, win } = requireGameDom();
          const res = mcpDom.pressKey(doc, win, params);
          const obs = await maybeObserveAfter(doc, win, params);
          out = obs ? { ...res, observe: obs } : res;
          break;
        }
        case 'game_scroll': {
          const { doc, win } = requireGameDom();
          out = mcpDom.scroll(doc, win, params);
          break;
        }
        case 'game_eval': {
          const { win } = requireGameDom();
          out = await mcpDom.evalScript(win, params.script);
          break;
        }
        case 'storage_list_keys': {
          if (!info?.activeGameId) throw new Error('선택된 게임이 없습니다.');
          const prefix = String(params.prefix || '');
          const local = currentKeys()
            .filter(k => k.startsWith(prefix))
            .sort()
            .map(k => ({ key: k, bytes: bridge.catalog.get(k)?.bytes || 0 }));
          const session = currentSessionKeys()
            .filter(k => k.startsWith(prefix))
            .sort()
            .map(k => ({ key: k, bytes: bridge.catalog.get(SESSION_PREFIX + k)?.bytes || 0 }));
          out = { gameId: info.activeGameId, local, session };
          break;
        }
        case 'storage_read_key': {
          if (!info?.activeGameId) throw new Error('선택된 게임이 없습니다.');
          const key = String(params.key || '');
          const area = params.storage === 'session' ? 'session' : 'local';
          const rawVal = area === 'session' ? bridge.sessionStorageProxy[key] : storage.getItem(key);
          if (rawVal === null || rawVal === undefined) {
            out = { found: false, key, storage: area, value: null };
          } else {
            const str = String(rawVal);
            const offset = Math.max(0, Number(params.offset) || 0);
            const limit = Math.max(1, Math.min(200000, Number(params.limit) || 100000));
            const slice = str.slice(offset, offset + limit);
            out = {
              found: true,
              key,
              storage: area,
              totalLength: str.length,
              offset,
              truncated: offset + slice.length < str.length,
              value: slice,
            };
          }
          break;
        }
        case 'storage_write_key': {
          if (!info?.activeGameId) throw new Error('선택된 게임이 없습니다.');
          const key = String(params.key || '');
          const area = params.storage === 'session' ? 'session' : 'local';
          const val = String(params.value ?? '');
          if (area === 'session') bridge.sessionStorageProxy[key] = val;
          else storage.setItem(key, val);
          await bridge.flushAll();
          await refresh();
          render();
          out = { written: true, key, storage: area, bytes: new TextEncoder().encode(val).length };
          break;
        }
        case 'storage_delete_key': {
          if (!info?.activeGameId) throw new Error('선택된 게임이 없습니다.');
          const key = String(params.key || '');
          const area = params.storage === 'session' ? 'session' : 'local';
          if (area === 'session') delete bridge.sessionStorageProxy[key];
          else storage.removeItem(key);
          await bridge.flushAll();
          await refresh();
          render();
          out = { deleted: true, key, storage: area };
          break;
        }
        default:
          throw new Error(`지원하지 않는 MCP 브릿지 메서드: ${method}`);
      }
      await reply(true, out, null);
    } catch (e) {
      await reply(false, null, e?.message || String(e));
    }
  }

  async function boot() {
    await closeListener;
    await mcpBridgeListener;
    await dragListener;
    await updateProgressListener;
    await refresh();
    await createSession();
    Object.defineProperty(window, 'localStorage', { configurable: true, value: bridge.proxy });

    action('btn-add-game', addGameFlow);
    action('btn-empty-add', addGameFlow);
    action('btn-launch-game', launch);
    action('btn-exit-app', () => invoke('app_request_close'));
    action('btn-export-backup', exportBackup);
    async function pickAndImportBackupFlow() {
      if (!info?.activeGameId) throw new Error('백업을 불러올 게임을 먼저 선택해 주세요.');
      if (isAndroid()) {
        const picked = await invoke('app_pick_backup_text');
        if (!picked?.cancelled && picked?.text) {
          await importBackup(picked.text, { interactive: true });
        }
        return;
      }
      $('fallback-backup-input').click();
    }

    action('btn-import-backup', pickAndImportBackupFlow);

    $('fallback-backup-input').addEventListener('change', async event => {
      const file = event.target.files[0];
      if (file) {
        try {
          await importBackup(await file.text(), { interactive: true });
        } catch (e) {
          toast(e.message || String(e), true);
          overlay(null);
        }
      }
      event.target.value = '';
    });

    action('btn-unresolved-cancel', () => {
      pendingBackupText = null;
      $('modal-unresolved-markers').classList.add('hidden');
    });

    action('btn-unresolved-skip', async () => {
      const raw = pendingBackupText;
      pendingBackupText = null;
      $('modal-unresolved-markers').classList.add('hidden');
      if (raw) await importBackup(raw, { interactive: true, skipUnresolvedMarkers: true });
    });

    action('btn-browser-import-now', async () => {
      if (!info?.activeGameId) throw new Error('백업을 불러올 게임을 먼저 선택해 주세요.');
      $('modal-browser-tools').classList.add('hidden');
      await pickAndImportBackupFlow();
    });

    $('form-pick-zip-html')?.addEventListener('submit', async e => {
      e.preventDefault();
      const choice = pendingZipChoice;
      if (!choice) return;
      const pickedRadio = $('zip-html-candidates')?.querySelector('input[name="zip-html-entry"]:checked');
      const entryRel = pickedRadio?.value || choice.htmlCandidates?.[0];
      if (!entryRel) return;
      pendingZipChoice = null;
      $('modal-pick-zip-html').classList.add('hidden');
      try {
        if (choice.mode === 'add') {
          const name = $('input-zip-game-name').value.trim() || choice.suggestedName || '새 게임';
          await addManagedGameEntry(choice.stagingDir, entryRel, name);
        } else {
          overlay('게임 파일을 변경하는 중...');
          try {
            await invoke('app_apply_managed_replace', {
              id: choice.gameId,
              stagingDir: choice.stagingDir,
              entryRel,
            });
            await refresh();
            render();
            toast('게임 파일을 변경했습니다. 기존 세이브는 그대로 유지됩니다.');
          } finally {
            overlay(null);
          }
        }
      } catch (err) {
        toast(err?.message || String(err), true);
      }
    });

    action('btn-dup-goto', async () => {
      const targetId = pendingDuplicatePick?.duplicateOf?.id;
      pendingDuplicatePick = null;
      closeAllModals();
      if (targetId) await switchGame(targetId);
    });

    action('btn-dup-create', async () => {
      const picked = pendingDuplicatePick;
      pendingDuplicatePick = null;
      closeAllModals();
      if (!picked) return;
      overlay('새 세이브 프로필을 생성하는 중...');
      try {
        await bridge.flushAll();
        await invoke('app_add_game', { path: picked.path, name: `${picked.suggestedName} (새 프로필)` });
        await refresh();
        await createSession();
        activeTab = 'overview';
        mobileShowDetail = true;
        render();
        toast('같은 게임에 새 세이브 프로필을 추가했습니다.');
      } finally {
        overlay(null);
      }
    });

    action('btn-rename-game', () => {
      const g = selectedGame();
      if (!g) return;
      $('input-rename').value = g.name;
      $('modal-rename').classList.remove('hidden');
      $('input-rename').focus();
      $('input-rename').select();
    });

    $('form-rename').addEventListener('submit', async e => {
      e.preventDefault();
      const g = selectedGame();
      if (!g) return;
      try {
        await invoke('app_rename_game', { id: g.id, name: $('input-rename').value });
        closeAllModals();
        await refresh();
        render();
        toast('게임 이름을 변경했습니다.');
      } catch (err) {
        toast(err.message || String(err), true);
      }
    });

    action('switch-auto-launch', async () => {
      const g = selectedGame();
      if (!g) return;
      const next = info.config?.autoLaunchGameId === g.id ? null : g.id;
      await invoke('app_set_auto_launch', { id: next });
      await refresh();
      render();
      toast(next ? `'${g.name}' 시작 시 바로 실행을 켰습니다.` : '바로 실행을 껐습니다.');
    });

    async function toggleDebugModeWithUnlock() {
      debugUnlocked = true;
      const next = !info?.config?.debugMode;
      await invoke('app_set_preferences', { debugMode: next });
      await refresh();
      render();
      toast(next ? '디버그 모드를 켰습니다.' : '디버그 모드를 껐습니다.');
    }

    action('switch-debug-mode', async () => {
      const next = !info?.config?.debugMode;
      await invoke('app_set_preferences', { debugMode: next });
      await refresh();
      render();
    });

    $('brand-debug-trigger')?.addEventListener('click', () => {
      logoTapCount++;
      clearTimeout(logoTapTimer);
      logoTapTimer = setTimeout(() => { logoTapCount = 0; }, 1500);
      if (logoTapCount >= 5) {
        logoTapCount = 0;
        clearTimeout(logoTapTimer);
        toggleDebugModeWithUnlock().catch(e => toast(e.message || String(e), true));
      }
    });

    action('btn-toggle-theme', async () => {
      const next = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
      document.documentElement.dataset.theme = next;
      syncAndroidUi();
      await invoke('app_set_preferences', { theme: next });
      await refresh();
    });

    action('btn-replace-html', async () => {
      const g = selectedGame();
      if (!g) return;
      if (bridge.frame) await returnToLauncher();
      const res = await invoke('app_pick_replace_html', { id: g.id });
      if (!res || res.cancelled) return;
      if (res.needsHtmlChoice) {
        openZipHtmlPicker({
          mode: 'replace',
          gameId: g.id,
          stagingDir: res.stagingDir,
          htmlCandidates: res.htmlCandidates || [],
        });
        return;
      }
      await refresh();
      render();
      toast('게임 파일을 변경했습니다. 기존 세이브는 그대로 유지됩니다.');
    });

    action('btn-create-snapshot', async () => {
      const g = selectedGame();
      if (!g) return;
      overlay('수동 스냅샷을 저장하는 중...');
      try {
        const res = await createAutoSnapshot('manual', true);
        render();
        toast(res?.created ? '현재 세이브 스냅샷을 저장했습니다.' : '저장할 세이브 데이터가 없습니다.');
      } finally {
        overlay(null);
      }
    });

    const doDuplicateProfile = async copySaves => {
      const g = selectedGame();
      if (!g) return;
      closeAllModals();
      overlay(copySaves ? '현재 세이브를 복제해 새 프로필을 만드는 중...' : '빈 세이브 프로필을 생성하는 중...');
      try {
        await bridge.flushAll();
        const created = await invoke('app_duplicate_profile', { id: g.id, copySaves });
        if (copySaves && created?.id && window.NllStorageBundle?.duplicateIndexedDBPrefix && window.indexedDB) {
          await window.NllStorageBundle.duplicateIndexedDBPrefix(
            window.indexedDB,
            idbPrefixFor(g.id),
            idbPrefixFor(created.id)
          );
        }
        await refresh();
        await createSession();
        activeTab = 'overview';
        render();
        toast(copySaves ? '현재 세이브를 복제한 분기 프로필을 만들었습니다.' : '새 독립 세이브 프로필을 추가했습니다.');
      } finally {
        overlay(null);
      }
    };

    action('btn-duplicate-profile', () => {
      const g = selectedGame();
      if (!g) return;
      const copyBtn = $('btn-dup-profile-copy');
      if (copyBtn) copyBtn.disabled = !!g.runningElsewhere;
      $('modal-duplicate-profile').classList.remove('hidden');
    });
    action('btn-dup-profile-empty', () => doDuplicateProfile(false));
    action('btn-dup-profile-copy', () => doDuplicateProfile(true));

    action('btn-pin-game', async () => {
      const g = selectedGame();
      if (!g) return;
      await invoke('app_set_game_preferences', { id: g.id, pinned: !g.pinned });
      await refresh();
      render();
      toast(!g.pinned ? '즐겨찾기에 고정했습니다.' : '즐겨찾기 고정을 해제했습니다.');
    });

    action('btn-edit-note', () => {
      const g = selectedGame();
      if (!g) return;
      $('input-note').value = g.note || '';
      $('modal-note').classList.remove('hidden');
      $('input-note').focus();
    });
    $('form-note').addEventListener('submit', async e => {
      e.preventDefault();
      const g = selectedGame();
      if (!g) return;
      try {
        await invoke('app_set_game_preferences', { id: g.id, note: $('input-note').value });
        closeAllModals();
        await refresh();
        render();
        toast('프로필 메모를 저장했습니다.');
      } catch (err) {
        toast(err.message || String(err), true);
      }
    });

    const pickOrClearIcon = async clear => {
      const g = selectedGame();
      if (!g) return;
      const res = await invoke('app_pick_custom_icon', { id: g.id, clear });
      if (!res?.cancelled) {
        iconRgbaCache.clear();
        iconCacheBust++;
        await refresh();
        render();
        toast(clear ? '기본 아이콘으로 복원했습니다.' : '사용자 지정 게임 아이콘을 적용했습니다.');
      }
    };
    action('detail-favicon-wrap', () => pickOrClearIcon(false));
    action('btn-custom-icon', () => pickOrClearIcon(false));
    action('btn-reset-icon', () => pickOrClearIcon(true));

    action('btn-create-shortcut', async () => {
      const g = selectedGame();
      if (!g) return;
      if (info?.config?.advancedMode) {
        await openShortcutModal(g);
      } else {
        await createShortcutFlow(g.id, false);
      }
    });
    action('btn-shortcut-normal', async () => {
      const g = selectedGame();
      closeAllModals();
      if (g) await createShortcutFlow(g.id, false);
    });
    action('btn-shortcut-mcp', async () => {
      const g = selectedGame();
      closeAllModals();
      if (g) await createShortcutFlow(g.id, true);
    });

    const toggleTheme = async () => {
      const next = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
      document.documentElement.dataset.theme = next;
      syncAndroidUi();
      await invoke('app_set_preferences', { theme: next });
      await refresh();
      renderMcpUi();
    };
    action('btn-app-settings', openAppSettingsModal);
    bindVerification();
    action('header-mcp-badge', openAppSettingsModal);
    action('header-update-badge', () => openUpdateModal());
    action('btn-update-banner-open', () => openUpdateModal());
    action('btn-update-banner-close', () => $('update-banner')?.classList.add('hidden'));
    action('btn-check-update', () => checkForUpdates(true));
    action('switch-auto-update', async () => {
      const next = !(info?.config?.autoCheckUpdates !== false);
      const res = await invoke('app_set_update_preferences', { autoCheckUpdates: next });
      if (info?.config) info.config.autoCheckUpdates = !!res.autoCheckUpdates;
      renderUpdateSettingsUi();
      toast(res.autoCheckUpdates ? '실행 시 자동 업데이트 확인을 켰습니다.' : '실행 시 자동 업데이트 확인을 껐습니다.');
    });
    action('btn-update-skip', async () => {
      if (!pendingUpdateManifest) return;
      const ver = pendingUpdateManifest.version;
      await invoke('app_set_update_preferences', { skippedUpdateVersion: ver });
      if (info?.config) info.config.skippedUpdateVersion = ver;
      pendingUpdateManifest = null;
      setVerificationKeys(null);
      $('update-banner')?.classList.add('hidden');
      $('modal-update')?.classList.add('hidden');
      renderUpdateSettingsUi();
      toast(`v${ver} 버전 알림을 건너뛰었습니다.`);
    });
    action('btn-update-open-release', () =>
      invoke('app_open_release_url', { url: pendingUpdateManifest?.releaseUrl || null })
    );
    action('btn-update-install', installPendingUpdate);
    action('btn-settings-theme', toggleTheme);

    const updateMcpCfg = async patch => {
      mcpStatus = await invoke('app_set_mcp_config', patch);
      if (info?.config) {
        info.config.advancedMode = !!mcpStatus.advancedMode;
        info.config.mcp = {
          mode: mcpStatus.mode,
          port: mcpStatus.configuredPort,
          token: mcpStatus.token,
          allowEval: mcpStatus.allowEval,
          allowStorageWrite: mcpStatus.allowStorageWrite,
          autoSnapshotOnControl: mcpStatus.autoSnapshotOnControl,
        };
      }
      info.mcpStatus = mcpStatus;
      renderMcpUi();
      return mcpStatus;
    };

    action('switch-advanced-mode', async () => {
      const next = !info?.config?.advancedMode;
      await updateMcpCfg({ advancedMode: next });
      toast(next ? '고급 설정을 표시합니다.' : '고급 설정을 숨겼습니다.');
    });
    action('btn-mcp-session-toggle', async () => {
      mcpStatus = await invoke('app_mcp_toggle_session', { active: !mcpStatus?.active });
      info.mcpStatus = mcpStatus;
      renderMcpUi();
      toast(mcpStatus.active ? `현재 창 MCP 제어 활성화 (포트 ${mcpStatus.hubPort || mcpStatus.configuredPort})` : '현재 창 MCP 제어를 껐습니다.');
    });
    const toggleKillSwitch = async () => {
      if (!mcpStatus?.active) return;
      mcpStatus = await invoke('app_mcp_set_paused', { paused: !mcpStatus.paused });
      info.mcpStatus = mcpStatus;
      renderMcpUi();
      toast(mcpStatus.paused ? 'MCP 외부 제어를 일시중지했습니다.' : 'MCP 외부 제어를 재개했습니다.');
    };
    action('btn-mcp-kill-toggle', toggleKillSwitch);
    action('mcp-kill-pill', toggleKillSwitch);

    action('btn-mcp-mode-off', () => updateMcpCfg({ mode: 'off' }).then(() => toast('MCP 실행 방식: 사용 안 함')));
    action('btn-mcp-mode-shortcut', () => updateMcpCfg({ mode: 'shortcut' }).then(() => toast('MCP 실행 방식: MCP 바로가기만')));
    action('btn-mcp-mode-always', () => updateMcpCfg({ mode: 'always' }).then(() => toast('MCP 실행 방식: 항상 자동 시작')));

    action('btn-mcp-save-port', async () => {
      const p = Number($('input-mcp-port').value);
      if (!Number.isInteger(p) || p < 1024 || p > 65535) {
        throw new Error('포트 번호는 1024~65535 사이여야 합니다.');
      }
      await updateMcpCfg({ port: p });
      toast(`MCP 허브 포트를 ${p}번으로 적용했습니다.`);
    });
    action('btn-mcp-toggle-token', () => {
      mcpTokenRevealed = !mcpTokenRevealed;
      renderMcpUi();
    });
    action('btn-mcp-copy-token', async () => {
      const tok = mcpStatus?.token || info?.config?.mcp?.token || '';
      if (!tok) throw new Error('토큰이 아직 생성되지 않았습니다.');
      await navigator.clipboard.writeText(tok);
      toast('MCP 접속 토큰을 복사했습니다.');
    });
    action('btn-mcp-regen-token', async () => {
      await updateMcpCfg({ regenerateToken: true });
      toast('새 MCP 접속 토큰을 발급했습니다. 클라이언트 설정을 다시 복사해 주세요.');
    });
    action('btn-mcp-copy-http', async () => {
      const s = await refreshMcpStatus();
      const port = s.hubPort || s.configuredPort || 39120;
      const cfg = {
        mcpServers: {
          'nll-launcher': {
            url: `http://127.0.0.1:${port}/mcp`,
            headers: {
              Authorization: `Bearer ${s.token}`,
            },
          },
        },
      };
      await navigator.clipboard.writeText(JSON.stringify(cfg, null, 2));
      toast('Streamable HTTP MCP 클라이언트 설정 JSON을 복사했습니다.');
    });
    action('btn-mcp-copy-stdio', async () => {
      const s = await refreshMcpStatus();
      const cfg = {
        mcpServers: {
          'nll-launcher': {
            command: s.exePath || 'nll-launcher.exe',
            args: ['--mcp-stdio', '--auto-launch'],
          },
        },
      };
      await navigator.clipboard.writeText(JSON.stringify(cfg, null, 2));
      toast('stdio 브릿지 MCP 클라이언트 설정 JSON을 복사했습니다.');
    });
    action('switch-mcp-auto-snapshot', () =>
      updateMcpCfg({ autoSnapshotOnControl: !(mcpStatus?.autoSnapshotOnControl ?? true) })
    );
    action('switch-mcp-allow-eval', () =>
      updateMcpCfg({ allowEval: !(mcpStatus?.allowEval ?? false) })
    );
    action('switch-mcp-allow-write', () =>
      updateMcpCfg({ allowStorageWrite: !(mcpStatus?.allowStorageWrite ?? false) })
    );
    action('btn-mcp-shortcut-launcher', () => createShortcutFlow(null, true));
    action('btn-mcp-shortcut-game', async () => {
      const g = selectedGame();
      if (!g) throw new Error('선택된 게임이 없습니다.');
      await createShortcutFlow(g.id, true);
    });

    action('btn-export-library', () => {
      closeAllModals();
      return exportLibraryBackup();
    });
    action('btn-import-library', () => {
      closeAllModals();
      return importLibraryBackup();
    });

    action('btn-open-game-folder', async () => {
      const g = selectedGame();
      if (g) await invoke('app_open_game_folder', { id: g.id });
    });

    action('btn-remove-game', () => {
      const g = selectedGame();
      if (!g) return;
      $('remove-target-name').textContent = g.name;
      $('modal-remove').classList.remove('hidden');
    });

    const removeGame = async deleteData => {
      const g = selectedGame();
      if (!g) return;
      closeAllModals();
      overlay(deleteData ? '게임과 세이브를 삭제하는 중...' : '목록에서 제거하는 중...');
      try {
        if (bridge.frame) await returnToLauncher();
        await bridge.flushAll();
        const removedName = g.name;
        if (deleteData && window.NllStorageBundle?.clearIndexedDBByPrefix && window.indexedDB) {
          await window.NllStorageBundle.clearIndexedDBByPrefix(window.indexedDB, idbPrefixFor(g.id));
          idbSummaryCache.delete(g.id);
        }
        await invoke('app_remove_game', { id: g.id, deleteData });
        await refresh();
        await createSession();
        mobileShowDetail = false;
        render();
        toast(deleteData ? `'${removedName}'과 세이브 데이터를 삭제했습니다.` : `'${removedName}'을 목록에서 제거했습니다.`);
      } finally {
        overlay(null);
      }
    };
    action('btn-remove-list-only', () => removeGame(false));
    action('btn-remove-with-data', () => removeGame(true));

    action('btn-clear-storage', () => {
      const g = selectedGame();
      if (!g) return;
      $('clear-target-name').textContent = g.name;
      $('confirm-clear-modal').classList.remove('hidden');
    });
    action('btn-cancel-clear', () => $('confirm-clear-modal').classList.add('hidden'));
    action('btn-confirm-clear', async () => {
      $('confirm-clear-modal').classList.add('hidden');
      if (bridge.frame) await returnToLauncher();
      overlay('세이브를 초기화하는 중...');
      try {
        try {
          await createAutoSnapshot('pre-clear', false);
        } catch (e) {
          console.warn('초기화 전 자동 스냅샷 실패', e);
        }
        const targetId = info?.activeGameId;
        storage.clear();
        bridge.sessionStorageProxy.clear();
        if (targetId && window.NllStorageBundle?.clearIndexedDBByPrefix && window.indexedDB) {
          await window.NllStorageBundle.clearIndexedDBByPrefix(window.indexedDB, idbPrefixFor(targetId));
          idbSummaryCache.set(targetId, 0);
        }
        await bridge.flushAll();
        await invoke('app_collect');
        await refresh();
        await refreshSnapshots();
        render();
        toast('선택한 게임의 세이브와 설정을 비웠습니다.');
      } finally {
        overlay(null);
      }
    });

    for (const id of ['btn-open-external-extractor', 'btn-open-restore-tool']) {
      action(id, () => invoke('app_open_restore_tool'));
    }
    action('btn-copy-console-oneliner', async () => {
      const cmd = window.NllStorageBundle?.consoleFullExportCommand
        ? window.NllStorageBundle.consoleFullExportCommand()
        : "(()=>{const a=document.createElement('a');a.href=URL.createObjectURL(new Blob([JSON.stringify(localStorage)],{type:'application/json'}));a.download='localstorage-backup.json';a.click()})()";
      await navigator.clipboard.writeText(cmd);
      toast('브라우저 세이브 백업 명령어를 복사했습니다.');
    });
    action('btn-copy-restore-command', async () => {
      await navigator.clipboard.writeText(BrowserStorageRestore.consoleCommand());
      toast('게임 탭 복원 명령어를 복사했습니다.');
    });
    action('btn-copy-root', async () => {
      if (info?.directory) {
        await navigator.clipboard.writeText(info.directory);
        toast('데이터 루트 경로를 복사했습니다.');
      }
    });

    action('btn-open-browser-tools', openBrowserToolsModal);
    action('btn-open-guide', () => $('modal-guide').classList.remove('hidden'));
    action('btn-close-guide', dismissGuideModal);
    action('btn-close-guide-x', dismissGuideModal);
    const gameGuide = $('game-guide');
    $('game-guide-dismiss').onclick = $('game-guide-close').onclick = () => dismissGameGuide();
    gameGuide.addEventListener('contextmenu', e => {
      if (e.shiftKey || isAndroid()) return;
      e.preventDefault();
      bridge.openMenu(e.clientX, e.clientY);
    });
    gameGuide.addEventListener('cancel', e => {
      e.preventDefault();
      if (isAndroid()) bridge.openMenu(window.innerWidth / 2, window.innerHeight / 2);
      else dismissGameGuide();
    });
    action('btn-cmdk', () => {
      $('input-cmdk').value = '';
      renderCmdK();
      $('modal-cmdk').classList.remove('hidden');
      $('input-cmdk').focus();
    });
    action('btn-mobile-back', () => {
      mobileShowDetail = false;
      renderResponsive();
    });
    action('btn-close-banner', () => $('status-banner').classList.add('hidden'));

    $('input-game-search').addEventListener('input', render);
    $('input-launcher-key-search').addEventListener('input', render);
    $('input-cmdk').addEventListener('input', renderCmdK);

    document.querySelectorAll('.tab-item').forEach(btn => {
      btn.addEventListener('click', () => {
        activeTab = btn.dataset.tab;
        render();
      });
    });

    document.querySelectorAll('[data-close-modal]').forEach(btn => {
      btn.addEventListener('click', () => $(btn.dataset.closeModal).classList.add('hidden'));
    });
    for (const id of [
      'modal-duplicate',
      'modal-pick-zip-html',
      'modal-duplicate-profile',
      'modal-rename',
      'modal-note',
      'modal-browser-tools',
      'modal-remove',
      'confirm-clear-modal',
      'modal-unresolved-markers',
      'modal-cmdk',
      'modal-app-settings',
      'modal-shortcut',
    ]) {
      $(id).addEventListener('click', e => {
        if (e.target.id === id) {
          $(id).classList.add('hidden');
          syncAndroidUi();
        }
      });
    }
    if (typeof MutationObserver === 'function') {
      const modalObs = new MutationObserver(() => syncAndroidUi());
      for (const id of [...ALL_MODAL_IDS, 'modal-guide']) {
        const el = $(id);
        if (el) modalObs.observe(el, { attributes: true, attributeFilter: ['class'] });
      }
    }
    window.addEventListener('nll-android-back', () => {
      if (!isAndroid()) return;
      if (closeVerification(true)) return;
      if (gameGuide.open) {
        bridge.openMenu(window.innerWidth / 2, window.innerHeight / 2);
        return;
      }
      if (!$('modal-guide')?.classList.contains('hidden')) {
        dismissGuideModal();
        syncAndroidUi();
        return;
      }
      const hasModal = ALL_MODAL_IDS.some(id => {
        const el = $(id);
        return el && !el.classList.contains('hidden');
      });
      if (hasModal) {
        closeAllModals();
        return;
      }
      if ($('game-confirm-modal')) {
        const cancel = $('game-confirm-modal').querySelector('.game-confirm-cancel');
        if (cancel) cancel.click();
        else $('game-confirm-modal').remove();
        syncAndroidUi();
        return;
      }
      if ($('game-menu')) {
        closeGameMenu(true);
        return;
      }
      if (bridge.frame) {
        bridge.openMenu(Math.round(window.innerWidth / 2), Math.round(window.innerHeight / 2));
        return;
      }
      if (window.innerWidth < 768 && mobileShowDetail) {
        mobileShowDetail = false;
        renderResponsive();
      }
    });
    $('modal-update')?.addEventListener('click', e => {
      if (e.target.id === 'modal-update' && !updateApplying) {
        $('modal-update').classList.add('hidden');
      }
    });
    $('modal-guide').addEventListener('click', e => {
      if (e.target.id === 'modal-guide') dismissGuideModal();
    });

    window.addEventListener('resize', () => {
      renderResponsive();
      if (!info?.testing) {
        clearTimeout(boundsSaveTimer);
        boundsSaveTimer = setTimeout(() => {
          invoke('app_save_window_bounds').catch(() => {});
        }, 500);
      }
    });
    let lastFocusSync = 0;
    window.addEventListener('focus', () => {
      if (bridge.frame || launching || switching || closing) return;
      const now = Date.now();
      if (now - lastFocusSync < 500) return;
      lastFocusSync = now;
      refresh().then(() => render()).catch(() => {});
    });
    window.addEventListener('blur', () => closeGameMenu());
    window.addEventListener('pointerdown', event => {
      if (!event.target.closest('#game-menu')) closeGameMenu();
    });
    window.addEventListener('keydown', e => {
      if (e.ctrlKey && e.shiftKey && (e.key === 'Pause' || e.code === 'Pause')) {
        if (mcpStatus?.active) {
          e.preventDefault();
          invoke('app_mcp_set_paused', { paused: !mcpStatus.paused })
            .then(s => {
              mcpStatus = s;
              if (info) info.mcpStatus = s;
              renderMcpUi();
              toast(s.paused ? 'MCP 외부 제어를 일시중지했습니다.' : 'MCP 외부 제어를 재개했습니다.');
            })
            .catch(() => {});
          return;
        }
      }
      if (gameGuide.open) return;
      if (e.key === 'F11') {
        e.preventDefault();
        bridge.toggleFullscreen();
        return;
      }
      if (bridge.frame && (e.metaKey || e.ctrlKey) && !e.altKey) {
        if (e.key === '=' || e.key === '+') {
          e.preventDefault();
          bridge.stepZoom(0.1);
          return;
        }
        if (e.key === '-' || e.key === '_') {
          e.preventDefault();
          bridge.stepZoom(-0.1);
          return;
        }
        if (e.key === '0') {
          e.preventDefault();
          bridge.stepZoom(0);
          return;
        }
      }
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === 'd') {
        e.preventDefault();
        toggleDebugModeWithUnlock().catch(err => toast(err.message || String(err), true));
        return;
      }
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        $('btn-cmdk').click();
        return;
      }
      if (e.key === 'Escape') {
        if (closeVerification(true)) {
          e.preventDefault();
          return;
        }
        if (closeGameMenu(true)) {
          e.preventDefault();
          return;
        }
        if (!$('modal-guide').classList.contains('hidden')) {
          dismissGuideModal();
          return;
        }
        closeAllModals();
        return;
      }
      if (document.activeElement && ['INPUT', 'TEXTAREA'].includes(document.activeElement.tagName)) return;
      if (e.key === '/') {
        e.preventDefault();
        $('input-game-search').focus();
      } else if (e.key.toLowerCase() === 'n') {
        e.preventDefault();
        addGameFlow().catch(err => toast(err.message || String(err), true));
      }
    });

    $('launcher-main-container').style.display = '';
    render();
    renderUpdateSettingsUi();
    syncAndroidUi();
    overlay(null);
    restoreLauncherWindowChrome();

    if (info.testing) {
      if (info.control?.autoLaunch && info.config?.autoLaunch) await launch();
      const script = document.createElement('script');
      script.src = '/test-driver.js';
      document.head.append(script);
    } else if ((info.cliAutoLaunch || info.config?.autoLaunch) && info.config?.gameHtmlPath) {
      await launch();
    } else {
      if (!info.config?.onboardingSeen) {
        $('modal-guide').classList.remove('hidden');
      }
      if (info.config?.autoCheckUpdates !== false && info.updaterConfigured) {
        checkForUpdates(false).catch(() => {});
      }
    }
  }

  bridge.ready = boot().catch(async error => {
    $('launcher-main-container').style.display = '';
    toast('실행기 준비 실패: ' + error, true);
    overlay(null);
    if (info?.testing) {
      await invoke('app_test_report', { report: { complete: false, error: String(error.stack || error) } });
      await invoke('app_exit');
    }
    throw error;
  });
})();
