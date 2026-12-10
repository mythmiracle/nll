const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { makeBridge, backend } = require('./storage-recovery.cjs');
const { createGameStorageCompatibility } = require('../storage-game-compat.js');
const root = path.join(__dirname, '../.tmp/game-storage-compat');
fs.mkdirSync(root, { recursive: true });
const auto = JSON.stringify({ state: { day: 7, text: 'synthetic' }, version: 59 });
const manual = '{"state":{"day":7,"text":"한글😀 synthetic","empty":""},"version":59}';
const packed = '\u0002wwlz1ᯡࡓ䁼ࢁՑÙ 䨤穀瘠桧\\ቂွ⬀Z惜෠\u009b(懀໢6塀ঀᣤ⻐א\u0090䃠䈤O圠ᯌGᢖĖڨŸř抠 ';
const marker = '\u0002wml-saves1';

function readonlyIndexedDB(databases) {
  const opened = [];
  return { opened, databases: async () => Object.keys(databases).map(name => ({ name })),
    open(name) {
      opened.push(name);
      const request = {};
      queueMicrotask(() => {
        const rows = databases[name];
        request.result = { objectStoreNames: { contains: key => key === 'saves' }, close() {},
          transaction(store, mode) {
            assert.equal(store, 'saves'); assert.equal(mode, 'readonly', 'migration must never mutate the source database');
            let pending = 0, failed = false;
            const tx = { error: null, abort() { failed = true; queueMicrotask(() => tx.onabort()); }, objectStore() {
              const execute = value => {
                pending++; const r = {};
                queueMicrotask(() => {
                  r.result = value; if (r.onsuccess) r.onsuccess(); pending--;
                  queueMicrotask(() => { if (!pending && !failed) tx.oncomplete(); });
                });
                return r;
              };
              return { getAllKeys: () => execute([...rows.keys()]), get: key => execute(rows.get(key)) };
            } };
            return tx;
          },
        };
        request.onsuccess();
      });
      return request;
    },
  };
}
async function fixture(native = {}, databases = {}, chunkStorage = true) {
  const dir = fs.mkdtempSync(path.join(root, 'test-'));
  const pair = makeBridge(dir), b = pair.bridge;
  Object.assign(b.config, { chunkStorage, unifiedGameStorage: false });
  b.config.customFs.writeFile = (file, value) => fs.promises.writeFile(file, value);
  await b.init();
  for (const [key, value] of Object.entries(native)) b._setInternal(key, value, false);
  await b.flushAll();
  b.config.unifiedGameStorage = true;
  pair.globalStub.indexedDB = readonlyIndexedDB(databases);
  return { ...pair, dir, db: path.join(dir, 'storage.sqlite') };
}
async function test() {
  const c = createGameStorageCompatibility({ config: {}, isNeutralinoConnected: () => true }, {});
  assert.equal(c.normalize('tavern-slot-0', packed), manual);
  assert.equal(c.normalize('unrelated', packed), packed);
  assert.equal(c.normalize('tavern-game', auto), auto);
  assert.throws(() => c.normalize('tavern-slot-0', '\u0002wwlz1broken'));
  assert.throws(() => c.normalize('tavern-game', marker), /참조 표식/);
  assert(c.blockedMod('save-compress'));
  assert(c.blockedMod('custom-save-format', { roles: ['save-format'] }));
  assert(!c.blockedMod('unrelated', { roles: ['content'] }));
  console.log('PASS known compressed saves normalize losslessly; markers and corrupt compressed data are rejected; unrelated keys remain opaque');

  for (const chunkStorage of [false, true]) {
    const source = new Map([['tavern-game', auto], ['tavern-slot-0', packed], ['recovered|1|outside|tavern-game', 'preserved recovery']]);
    const old = new Map([['tavern-auto-d7', { key: 'tavern-auto-d7', value: auto }]]);
    const f = await fixture({ 'tavern-game': marker, 'tavern-slot-0': marker, settings: 'keep' }, { 'wml-saves': source, 'wayward-wml-saves-v1': old }, chunkStorage);
    const result = await f.bridge.gameStorage.prepare();
    assert.equal(result.migrated, 3);
    const committed = backend(f.db, 'exportAll');
    assert.equal(committed.data['tavern-game'], auto);
    assert.equal(committed.data['tavern-slot-0'], manual);
    assert.equal(committed.data['tavern-auto-d7'], auto);
    assert.equal(committed.data.settings, 'keep');
    assert.equal(source.get('tavern-slot-0'), packed);
    assert.equal(source.get('recovered|1|outside|tavern-game'), 'preserved recovery');
    const archive = JSON.parse(fs.readFileSync(result.archivePath, 'utf8'));
    assert.equal(archive.nativeValues['tavern-game'], marker);
    assert(fs.existsSync(path.join(f.dir, 'native-game-storage-v1.json')));
    // Completing migration must not resurrect an intentionally deleted save.
    f.bridge._removeInternal('tavern-slot-0', false); await f.bridge.flushAll();
    const reopened = makeBridge(f.dir);
    reopened.bridge.config.customFs.writeFile = (file, value) => fs.promises.writeFile(file, value);
    reopened.globalStub.indexedDB = readonlyIndexedDB({ 'wml-saves': source });
    await reopened.bridge.gameStorage.prepare();
    assert(!reopened.bridge.storageKeys().includes('tavern-slot-0'));
    assert.equal(reopened.globalStub.indexedDB.opened.length, 0);
    reopened.bridge._clearInternal(false); await reopened.bridge.flushAll();
    const cleared = makeBridge(f.dir);
    cleared.bridge.config.customFs.writeFile = (file, value) => fs.promises.writeFile(file, value);
    cleared.globalStub.indexedDB = readonlyIndexedDB({ 'wml-saves': source });
    await cleared.bridge.gameStorage.prepare();
    assert.equal(cleared.bridge.storageKeys().length, 0);
  }
  console.log('PASS real SQLite raw/chunk migration, exact reread, retained source/recoveries and no resurrection after delete, reopen or clear');

  const conflict = await fixture({ 'tavern-game': auto }, { 'wml-saves': new Map([['tavern-game', manual]]) });
  const conflictResult = await conflict.bridge.gameStorage.prepare();
  assert.equal(conflictResult.conflicts, 1);
  assert.equal(JSON.parse(fs.readFileSync(conflictResult.archivePath, 'utf8')).conflictValues[0].value, manual);
  assert.equal(backend(conflict.db, 'exportAll').data['tavern-game'], auto);
  const corruptConflict = await fixture({ 'tavern-game': auto }, { 'wml-saves': new Map([['tavern-game', '\u0002wwlz1broken']]) });
  assert.equal((await corruptConflict.bridge.gameStorage.prepare()).conflicts, 1);
  assert.equal(backend(corruptConflict.db, 'exportAll').data['tavern-game'], auto);
  console.log('PASS an existing native save wins conflicts while the original IndexedDB copy remains intact');

  for (const failure of ['missing', 'archive', 'commit']) {
    const source = failure === 'missing' ? new Map() : new Map([['tavern-game', auto]]);
    const f = await fixture({ 'tavern-game': marker }, { 'wml-saves': source });
    const before = backend(f.db, 'exportMeta').saveCommit.id;
    if (failure === 'archive') f.bridge.config.customFs.writeFile = async () => { throw new Error('injected archive failure'); };
    if (failure === 'commit') {
      const original = f.bridge.customSqliteStore;
      f.bridge.customSqliteStore = (action, payload) => action === 'commitChunkSave' ? Promise.resolve({ ok: false, error: 'injected commit failure' }) : original(action, payload);
    }
    await assert.rejects(f.bridge.gameStorage.prepare());
    assert.equal(backend(f.db, 'exportMeta').saveCommit.id, before);
    assert.equal(backend(f.db, 'exportAll').data['tavern-game'], marker);
    assert.equal(await f.bridge.safeExitApplication(), false);
    assert.equal(f.globalStub.exitCount, 0);
    assert(!fs.existsSync(path.join(f.dir, 'native-game-storage-v1.json')));
  }
  console.log('PASS missing bodies, archive failures and failed commits preserve the old save and prevent a successful exit');

  const rejected = await fixture({ 'tavern-game': auto });
  await assert.rejects(rejected.bridge.importDump({ 'tavern-slot-0': marker }, true), /참조 표식/);
  assert.equal(rejected.bridge.memory.get('tavern-game'), auto);
  console.log('PASS a marker-only backup is rejected before clearing the current save');

  const importing = await fixture({ 'tavern-game': auto });
  const ticket = importing.bridge.gameStorage.beginImport(['tavern-game'], { 'tavern-game': manual });
  assert(importing.bridge._gameAutosaveSuspended);
  importing.bridge._setInternal('tavern-game', manual, false);
  await ticket.finish(Promise.resolve());
  assert.equal(backend(importing.db, 'exportAll').data['tavern-game'], manual);
  let reloaded = 0;
  importing.globalStub.location = { reload() { reloaded++; } };
  importing.bridge._setInternal('settings', 'committed before reload', false);
  await importing.bridge.gameStorage.reload();
  assert.equal(reloaded, 1);
  assert.equal(backend(importing.db, 'exportAll').data.settings, 'committed before reload');
  assert.throws(() => importing.bridge.gameStorage.beginImport(['tavern-game'], { 'tavern-game': marker }), /참조 표식/);
  console.log('PASS WML imports suspend stale autosaves and their done promise and reload wait for a verified native commit');

  const runtime = `'use strict';\nconst defs=new Map(),toggles=()=>({}),state={defaultOff:[]};\nconst isOn = (id, t = toggles()) => (Object.prototype.hasOwnProperty.call(t, id) ? !!t[id] : !state.defaultOff.includes(id));\nconst SAVE_DB = 'wml-saves';let saves={want:true,ready:false};saves.on = saves.want && typeof indexedDB !== 'undefined';\nasync function savesBoot() { throw new Error('WML own boot must not run'); }\nasync function recLoad() { throw new Error('WML recovery DB must not open'); }\nfunction savesSection(win) { throw new Error('WML storage switch must not run'); }\nglobalThis.test={saves,isOn,savesBoot,recLoad};`;
  const f = await fixture({ 'tavern-game': auto });
  const context = { __storageBridge: f.bridge, indexedDB: {}, console };
  vm.runInNewContext(f.bridge.gameStorage.rewriteRuntime(runtime), context);
  assert.equal(context.test.saves.on, false);
  await context.test.savesBoot(); await context.test.recLoad();
  assert.equal(context.test.saves.ready, true);
  assert.equal(context.test.isOn('save-compress'), false);
  assert.equal(context.test.isOn('normal-mod'), true);
  const html = `<script src="wml/runtime/wml-core.js"></script><script type="module">const keys=['tavern-game','tavern-slot-'];</script>`;
  const patched = await f.bridge.gameStorage.rewriteHtml(html, async () => runtime);
  assert(!patched.includes('src="wml/runtime/wml-core.js"'));
  assert(patched.includes('await globalThis.__storageBridge.gameStorage.prepare();'));
  assert.equal(await f.bridge.gameStorage.rewriteHtml('<html>unrelated</html>', () => { throw new Error('must not read'); }), '<html>unrelated</html>');
  assert.throws(() => f.bridge.gameStorage.rewriteRuntime('unknown runtime'), /지원하지 않는/);
  const backupRuntime = runtime + '\nfunction importState(obj, want = {}) {\n    let written = 0;\n    const failed = [];\nreturn { written, failed, mods: mods.length, external: external.length, gameDbs: gameDbs.length, done };\n}\nasync function exportState(want = {}) {}';
  const patchedBackup = f.bridge.gameStorage.rewriteRuntime(backupRuntime);
  assert(patchedBackup.includes('gameDbs: gameDbs.length,'), 'newer WML backup metadata must survive rewriting');
  assert(patchedBackup.includes('done: nativeImport ? nativeImport.finish(done) : done'), 'newer WML imports must still wait for native persistence');
  console.log('PASS WML save boot/timers and storage-format mods are bypassed; content mods and unknown game HTML remain unchanged');

  const appRoot = f.dir.replace(/\\/g, '/'), runtimePath = path.join(f.dir, 'wml/runtime/wml-core.js');
  fs.mkdirSync(path.dirname(runtimePath), { recursive: true });
  fs.writeFileSync(runtimePath, runtime + '\n/*a*/');
  fs.writeFileSync(path.join(f.dir, 'game.html'), '<html><head></head><body>' + html + '</body></html>');
  Object.assign(f.context, { stripBridgedPrefix: value => value, getAppRootDir: () => appRoot,
    normalizeSlashes: value => value.replace(/\\/g, '/'), dirname: value => path.posix.dirname(value), basename: value => path.posix.basename(value),
    inferOsFromNavigator: () => 'windows', isLocalNeutralinoUrl: () => true, initNeutralinoStorageBridgeV9: function () {} });
  Object.assign(f.globalStub, { NL_OS: 'windows', NL_TOKEN: 'synthetic-test-token', NL_PORT: 49284 });
  f.bridge.config.customFs = null;
  let copies = 0, refuseCopy = false;
  Object.defineProperty(f.bridge, 'fs', { get: () => ({
    readFile: file => fs.promises.readFile(file, 'utf8'),
    getStats: async file => { const st = await fs.promises.stat(file); return { isFile: st.isFile(), size: st.size }; },
    writeFile: async (file, value) => { if (refuseCopy) throw new Error('injected execution copy failure'); copies++; await fs.promises.writeFile(file, value); },
  }) });
  f.bridge.saveLauncherConfig = async value => (f.bridge.launcherConfig = { ...f.bridge.launcherConfig, ...value });
  await f.bridge.prepareBridgedGameHtml(appRoot + '/game.html');
  const execution = fs.readFileSync(path.join(f.dir, '__neu_bridged_game.html'), 'utf8');
  assert(execution.indexOf('<meta charset="UTF-8">') < 1024);
  assert(!execution.includes('synthetic-test-token'));
  await f.bridge.prepareBridgedGameHtml(appRoot + '/game.html');
  assert.equal(copies, 1, 'unchanged runtime reuses its execution copy');
  fs.writeFileSync(runtimePath, runtime + '\n/*b*/');
  await f.bridge.prepareBridgedGameHtml(appRoot + '/game.html');
  assert.equal(copies, 2, 'runtime-only changes invalidate the copy even at the same file size');
  fs.writeFileSync(runtimePath, runtime + '\n/*c*/'); refuseCopy = true;
  await assert.rejects(f.bridge.prepareBridgedGameHtml(appRoot + '/game.html'), /실행을 중단/);
  console.log('PASS execution copies refresh when only WML changes, declare UTF-8 early, omit session tokens and fail closed when unwritable');
}
if (require.main === module) test().catch(error => { console.error(error.stack); process.exitCode = 1; });
module.exports = { readonlyIndexedDB, packed, manual, auto };
