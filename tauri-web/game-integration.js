function createLauncherCompatibility(bridge) {
  const shared = createGameStorageCompatibility(bridge, window);
  return { ...shared, prepare: async () => { if(!bridge.initialized)throw new Error('실행기 저장소 준비가 끝나지 않았습니다.'); },
    beginImport(keys, storage) {
      for (const key of keys) shared.normalize(key, storage[key]);
      bridge._gameAutosaveSuspended = true;
      return { finish: done => Promise.resolve(done).then(() => bridge.flushAll()) };
    },
    async reload() { await bridge.flushAll(); if (bridge.frame) bridge.frame.contentWindow.location.reload(); },
  };
}
async function rewriteLauncherGame(bridge, html, runtime) {
  html = await bridge.gameStorage.rewriteHtml(html, () => {
    if (runtime === null) throw new Error('WML 실행 파일을 읽지 못했습니다.');
    return Promise.resolve(runtime);
  });
  const hook = /(engine:\s*__wmlE\s*,\s*render:\s*)(__wmlRender)(?=\s*\})/g;
  const count = [...html.matchAll(hook)].length;
  if (count > 1) throw new Error('자동저장 연결 지점을 하나로 확인하지 못했습니다.');
  if (count === 1) html = html.replace(hook, '$1globalThis.__storageBridge.wrapGameRender(__wmlE, $2)');
  const script = '<script src="/game-host.js"></' + 'script>';
  return /<head\b[^>]*>/i.test(html) ? html.replace(/<head\b[^>]*>/i, match => match + script) : script + html;
}
function attachLauncherAutosave(bridge, engine) {
  for (const store of Object.values(engine || {})) {
    if (!store?.persist?.getOptions || !store.persist.setOptions || typeof store.getState !== 'function') continue;
    const options = store.persist.getOptions(), base = options.storage;
    if (options.name !== 'tavern-game' || !base?.setItem || !base.getItem || base.setItem.constructor?.name === 'AsyncFunction') continue;
    if (bridge.autosaveStore === store) return true;
    let latest;
    store.persist.setOptions({ storage: { ...base,
      getItem(name, ...args) { const result = base.getItem(name, ...args); if (name === options.name) bridge._gameAutosaveSuspended = false; return result; },
      setItem(name, value, ...args) {
        if (name !== options.name || !value || typeof value !== 'object' || !Object.prototype.hasOwnProperty.call(value, 'state')) return base.setItem(name, value, ...args);
        if (bridge.suspended || bridge._gameAutosaveSuspended) return;
        latest = value; bridge.known.add(name);
        bridge.session.requestJSON(name, () => {
          const current = store.persist.getOptions(), state = { ...store.getState() };
          return { ...latest, state: typeof current.partialize === 'function' ? current.partialize(state) : state, version: current.version };
        });
      },
      removeItem(name, ...args) { return base.removeItem(name, ...args); },
    } });
    bridge.autosaveStore = store;
    bridge.resumeAutosave=()=>store.persist.getOptions().storage.setItem(options.name,{state:store.getState(),version:store.persist.getOptions().version});
    return true;
  }
  return false;
}
if (typeof module !== 'undefined') module.exports = { rewriteLauncherGame, attachLauncherAutosave };
