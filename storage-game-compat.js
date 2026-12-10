// Shared save boundary for ordinary Wayward builds and WML execution copies.
function createGameStorageCompatibility(bridge, env) {
  const checkpointKey = '__neu_game_storage_v1__';
  const markers = new Map([
    ['\u0002wml-saves1', 'wml-saves'],
    ['\u0002wml-large-save-storage-v1', 'wayward-wml-saves-v1'],
    ['\u0002wml-opfs-v1', 'wayward-wml-saves-v1'],
  ]);
  const blockedMods = new Set(['large-save-storage', 'save-compress', 'ww_imagepromptenhancedmod_savecompressaddon']);
  const isSaveKey = key => key === 'tavern-game' || /^tavern-(slot-\d+|auto-d\d+)$/.test(key);
  const markerDatabase = value => typeof value === 'string' && value.charCodeAt(0) === 2 && value.length < 64 ? markers.get(value) : undefined;
  let preparation = null, pending = false, ready = false, result = null;
  const enabled = () => bridge.config.unifiedGameStorage !== false && bridge.isNeutralinoConnected();

  // LZ-String UTF-16 decoding (MIT, Pieroxy); WML's wwLZ envelope only.
  function unpack(value) {
    const input = value.slice(6), dictionary = [0, 1, 2], output = [];
    if (!input.length) throw new Error('압축 세이브의 본문이 비어 있습니다.');
    let index = 1, current = input.charCodeAt(0) - 32, bit = 16384;
    let remaining = 4, size = 4, width = 3, previous;
    function read(count) {
      let bits = 0;
      for (let power = 0; power < count; power++) {
        if (index > input.length + 1) throw new Error('압축 세이브가 잘렸습니다.');
        if (current & bit) bits += Math.pow(2, power);
        bit >>= 1;
        if (!bit) { bit = 16384; current = input.charCodeAt(index++) - 32; }
      }
      return bits;
    }
    const first = read(2);
    if (first > 1) throw new Error('압축 세이브의 시작 형식이 잘못되었습니다.');
    previous = String.fromCharCode(read(first === 0 ? 8 : 16));
    dictionary[3] = previous; output.push(previous);
    for (;;) {
      if (index > input.length) throw new Error('압축 세이브를 끝까지 읽지 못했습니다.');
      let code = read(width);
      if (code === 2) break;
      if (code < 2) { dictionary[size++] = String.fromCharCode(read(code === 0 ? 8 : 16)); code = size - 1; remaining--; }
      if (!remaining) { remaining = Math.pow(2, width++); }
      const entry = dictionary[code] || (code === size ? previous + previous.charAt(0) : null);
      if (entry === null) throw new Error('압축 세이브의 사전이 잘못되었습니다.');
      output.push(entry); dictionary[size++] = previous + entry.charAt(0); remaining--; previous = entry;
      if (!remaining) { remaining = Math.pow(2, width++); }
    }
    const plain = output.join('');
    JSON.parse(plain); // A recognized compressed save must decode to a complete JSON value.
    return plain;
  }
  function normalize(key, value) {
    if (!enabled() || !isSaveKey(key) || typeof value !== 'string') return value;
    if (value.charCodeAt(0) !== 2) return value;
    if (markerDatabase(value)) throw new Error(`${key}: 실제 세이브가 없는 WML 참조 표식입니다. 실행기의 세이브 이전을 먼저 완료해 주세요.`);
    return value.startsWith('\u0002wwlz1') ? unpack(value) : value;
  }
  function blockedMod(id, definition) {
    return enabled() && (blockedMods.has(id) || Array.isArray(definition && definition.roles) && definition.roles.includes('save-format'));
  }

  async function readDatabase(name) {
    const api = env.indexedDB;
    if (!api) return { available: false, values: new Map(), keys: [] };
    if (typeof api.databases === 'function' && !(await api.databases()).some(db => db.name === name))
      return { available: true, values: new Map(), keys: [] };
    let created = false, stopped = false;
    const db = await new Promise((resolve, reject) => {
      const request = api.open(name);
      request.onupgradeneeded = () => { created = true; request.transaction.abort(); };
      request.onsuccess = () => stopped ? request.result.close() : resolve(request.result);
      request.onerror = () => created ? resolve(null) : reject(request.error || new Error(`${name}: 열기 실패`));
      request.onblocked = () => { stopped = true; reject(new Error(`${name}: 다른 창이 데이터베이스를 사용하고 있습니다.`)); };
    });
    if (!db) return { available: true, values: new Map(), keys: [] };
    try {
      if (!db.objectStoreNames.contains('saves')) return { available: true, values: new Map(), keys: [] };
      return await new Promise((resolve, reject) => {
        const tx = db.transaction('saves', 'readonly'), store = tx.objectStore('saves'), values = new Map();
        let keys = [];
        const request = store.getAllKeys();
        request.onsuccess = () => {
          keys = request.result;
          for (const key of keys) if (typeof key === 'string' && isSaveKey(key)) {
            const row = store.get(key);
            row.onsuccess = () => {
              const value = name === 'wml-saves' ? row.result : row.result && row.result.value;
              if (typeof value !== 'string') { tx.abort(); return; }
              values.set(key, value);
            };
          }
        };
        tx.oncomplete = () => resolve({ available: true, values, keys });
        tx.onerror = tx.onabort = () => reject(tx.error || new Error(`${name}: 세이브 읽기 실패`));
      });
    } finally { db.close(); }
  }

  async function verifyCommitted(changed) {
    const meta = await bridge.callSqliteExtension('exportMeta', {}, 60000);
    if (!meta || !meta.ok || !meta.saveCommit || meta.saveCommit.id !== bridge._sqliteBaseId || !meta.saveCommit.verified)
      throw new Error('공통 저장소의 이전 커밋을 확인하지 못했습니다.');
    let values;
    if (meta.saveCommit.format === 22) {
      const subset = { ...meta, values: Object.fromEntries([...changed.keys()].map(key => [key, meta.values[key]])) };
      values = await bridge.loadChunkValues(subset);
    } else {
      const all = await bridge.callSqliteExtension('exportAll', {}, 60000);
      values = new Map(Object.entries(all && all.data || {}));
    }
    for (const [key, value] of changed) if (values.get(key) !== value) throw new Error(`${key}: 공통 저장소 재읽기 검증에 실패했습니다.`);
  }
  async function migrate() {
    await bridge.init();
    const keys = bridge.storageKeys().filter(isSaveKey);
    const unresolved = keys.filter(key => markerDatabase(bridge.memory.get(key)));
    let completed = false;
    try { completed = JSON.parse(bridge.memory.get(checkpointKey) || 'null')?.version === 1; } catch (_) {}
    const statusPath = `${bridge.storageDir}/native-game-storage-v1.json`;
    if (!completed) {
      try { completed = JSON.parse(await bridge.fs.readFile(statusPath)).version === 1; } catch (_) {}
    }
    if (completed && !unresolved.length) return { migrated: 0, conflicts: 0, alreadyPrepared: true };
    const databases = new Map();
    for (const name of new Set(markers.values())) {
      let timer;
      try { databases.set(name, await Promise.race([readDatabase(name), new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(`${name}: 세이브 읽기 시간이 초과되었습니다.`)), 15000); })])); }
      finally { clearTimeout(timer); }
    }
    const originals = new Map(), selected = new Map(), changed = new Map();
    const conflictValues = [];
    let conflicts = 0;
    for (const key of keys) {
      const raw = bridge.readStorageValueSync(key);
      originals.set(key, raw);
      if (markerDatabase(raw)) {
        const source = databases.get(markerDatabase(raw));
        if (!source || !source.values.has(key)) throw new Error(`${key}: WML 데이터베이스에서 참조 표식의 본문을 찾지 못했습니다. 원본은 보존됩니다.`);
        selected.set(key, normalize(key, source.values.get(key)));
      } else selected.set(key, normalize(key, raw));
    }
    if (!completed) for (const [database, source] of databases) for (const [key, value] of source.values) {
      let plain;
      try { plain = normalize(key, value); }
      catch (error) {
        if (!selected.has(key)) throw error;
        conflicts++; conflictValues.push({ database, key, value, error: error.message });
        continue;
      }
      if (!selected.has(key)) selected.set(key, plain);
      else if (selected.get(key) !== plain) { conflicts++; conflictValues.push({ database, key, value }); }
    }
    for (const [key, value] of selected) if (!originals.has(key) || originals.get(key) !== value) changed.set(key, value);
    const discovered = [...databases].map(([name, db]) => ({ name, keys: db.keys, readable: db.available }));
    let archivePath = null;
    if (changed.size || conflicts) {
      archivePath = `${bridge.storageDir}/native-game-storage-backup-${env.crypto.randomUUID()}.json`;
      const archive = JSON.stringify({ version: 1, at: Date.now(), baseId: bridge._sqliteBaseId, nativeValues: Object.fromEntries([...originals].filter(([key]) => changed.has(key))), conflictValues, preservedDatabases: discovered });
      await bridge.fs.writeFile(archivePath, archive);
      if (await bridge.fs.readFile(archivePath) !== archive) throw new Error('세이브 이전 원본 백업을 다시 읽어 확인하지 못했습니다.');
    }
    const checkpoint = JSON.stringify({ version: 1, at: Date.now(), archivePath, conflicts });
    changed.set(checkpointKey, checkpoint);
    for (const [key, value] of changed) bridge._setInternal(key, value, false);
    await bridge.flushAll({ gameStorageMigration: true });
    await verifyCommitted(changed);
    // A file also suppresses stale IndexedDB imports after localStorage.clear().
    await bridge.fs.writeFile(statusPath, JSON.stringify({ version: 1, commitId: bridge._sqliteBaseId, archivePath }));
    return { migrated: changed.size - 1, conflicts, archivePath, preservedDatabases: discovered };
  }
  function prepare() {
    if (!enabled()) return Promise.resolve(null);
    if (preparation) return preparation;
    pending = true;
    preparation = migrate().then(value => {
      ready = true; result = value;
      if (value.conflicts) bridge.showActionToast(`내용이 다른 WML 세이브 ${value.conflicts}개를 이전 백업에 보관했습니다. 기존 실행기 세이브를 사용합니다.`);
      return value;
    }).catch(error => {
      bridge._storageLoadError = error; bridge.lastSaveError = error.message; throw error;
    }).finally(() => { pending = false; });
    return preparation;
  }

  function beginImport(keys, storage) {
    for (const key of keys) normalize(key, storage[key]);
    if (keys.includes('tavern-game')) {
      bridge.cancelPendingGameAutosave();
      bridge._gameAutosaveSuspended = true;
    }
    return { finish: done => Promise.resolve(done).then(() => bridge.flushAll({ checkpoint: true })) };
  }
  async function reload() {
    try { await bridge.flushAll({ checkpoint: true }); env.location.reload(); }
    catch (error) { bridge.showActionToast(error.message, true); throw error; }
  }

  function rewriteRuntime(source) {
    const active = 'globalThis.__storageBridge && globalThis.__storageBridge.gameStorage && globalThis.__storageBridge.gameStorage.enabled()';
    const edits = [];
    const isOn = /(const isOn = \(id, t = toggles\(\)\) => )(\([^;\n]+\));/g;
    if ([...source.matchAll(isOn)].length !== 1) throw new Error('지원하지 않는 WML 모드 선택 코드입니다. 원본 게임은 변경하지 않았습니다.');
    edits.push([isOn, (_all, head, expression) => `${head}(!(${active}) || !globalThis.__storageBridge.gameStorage.blockedMod(id, defs.get(id))) && ${expression};`]);
    if (source.includes('function importState(obj, want = {}) {')) {
      const start = /(    let written = 0;\s+const failed = \[\];)/g;
      const finish = /return \{ written, failed, mods: mods\.length,((?: external: external\.length,)?(?: gameDbs: gameDbs\.length,)?) done \};/g;
      const exportStart = 'async function exportState(want = {}) {';
      if ([...source.matchAll(start)].length !== 1 || [...source.matchAll(finish)].length !== 1 || source.split(exportStart).length !== 2)
        throw new Error('지원하지 않는 WML 백업 코드입니다. 원본 게임은 변경하지 않았습니다.');
      edits.push([start, `$1\n    const nativeImport = (${active}) ? globalThis.__storageBridge.gameStorage.beginImport(keys, obj.storage) : null;`]);
      edits.push([finish, (_all, external = '') => `return { written, failed, mods: mods.length,${external} done: nativeImport ? nativeImport.finish(done) : done };`]);
      edits.push([exportStart, `${exportStart}\n    if (${active}) await globalThis.__storageBridge.flushAll();`]);
      edits.push([/\blocation\.reload\(\)/g, `(${active} ? globalThis.__storageBridge.gameStorage.reload() : location.reload())`]);
    }
    if (source.includes("const SAVE_DB = 'wml-saves'")) {
      for (const [anchor, replacement] of [
        ["saves.on = saves.want && typeof indexedDB !== 'undefined';", `saves.on = saves.want && typeof indexedDB !== 'undefined' && !(${active});`],
        ['async function savesBoot() {', `async function savesBoot() {\n    if (${active}) { await globalThis.__storageBridge.gameStorage.prepare(); saves.ready = true; return; }`],
        ['async function recLoad() {', `async function recLoad() {\n    if (${active}) return;`],
        ['function savesSection(win) {', `function savesSection(win) {\n    if (${active}) return el('div', { class: 'wml-section' }, el('h4', null, L('세이브 저장 위치', 'Where saves are kept')), el('div', { class: 'wml-small' }, L('세이브는 실행기가 관리합니다. 백업과 복원은 실행기에서 이용하세요.', 'The launcher manages saves. Use the launcher to back up and restore them.')));`],
      ]) {
        if (source.split(anchor).length !== 2) throw new Error('지원하지 않는 WML 저장 코드입니다. 원본 게임은 변경하지 않았습니다.');
        edits.push([anchor, replacement]);
      }
    }
    for (const [pattern, replacement] of edits) source = source.replace(pattern, replacement);
    return source;
  }
  async function rewriteHtml(html, readRuntime) {
    if (!enabled()) return html;
    const scripts = [...html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script\s*>/gi)];
    const game = scripts.filter(match => /\btype\s*=\s*["']module["']/i.test(match[1]) && !/\bsrc\s*=/i.test(match[1]) && match[2].includes('tavern-game') && match[2].includes('tavern-slot-'));
    if (game.length !== 1) return html;
    const runtimes = scripts.filter(match => /\bsrc\s*=\s*["'](?:\.\/)?wml\/runtime\/wml-core\.js(?:\?[^"']*)?["']/i.test(match[1]));
    if (runtimes.length > 1) throw new Error('WML 실행 코드가 중복되어 저장 처리를 연결할 수 없습니다.');
    const replacements = [];
    if (runtimes.length) {
      const runtime = rewriteRuntime(await readRuntime('wml/runtime/wml-core.js'));
      replacements.push({ start: runtimes[0].index, end: runtimes[0].index + runtimes[0][0].length, text: '<script>\n' + runtime.replace(/<\/script/gi, '<\\/script') + '\n\x3c/script>' });
    }
    const current = game[0];
    replacements.push({ start: current.index, end: current.index + current[0].length, text: `<script${current[1]}>\nif (globalThis.__storageBridge && globalThis.__storageBridge.gameStorage && globalThis.__storageBridge.gameStorage.enabled()) await globalThis.__storageBridge.gameStorage.prepare();\n${current[2]}\x3c/script>` });
    for (const replacement of replacements.sort((a, b) => b.start - a.start)) html = html.slice(0, replacement.start) + replacement.text + html.slice(replacement.end);
    return html;
  }
  return { enabled, isSaveKey, normalize, blockedMod, prepare, beginImport, reload, rewriteRuntime, rewriteHtml,
    get pending() { return pending; }, get preparation() { return preparation; },
    status: () => ({ enabled: enabled(), pending, ready, ...result }) };
}
if (typeof module !== 'undefined') module.exports = { createGameStorageCompatibility };
