const { test } = require('node:test');
const assert = require('node:assert/strict');
globalThis.crypto ||= require('node:crypto').webcrypto;
const { createMemoryStorageSession } = require('../tauri-web/storage-session.js');
const { createTauriStorageBackend } = require('../tauri-web/tauri-storage-backend.js');

const deferred = () => { let resolve, reject; const promise = new Promise((a, b) => { resolve = a; reject = b; }); return { promise, resolve, reject }; };
const tick = () => new Promise(resolve => setImmediate(resolve));
function clock() {
  let now = 0, next = 0; const timers = new Map();
  return { now: () => now, setTimeout(fn, delay) { const id = ++next; timers.set(id, { fn, at: now + delay }); return id; }, clearTimeout(id) { timers.delete(id); },
    advance(delay) { const end = now + delay; for (;;) { const item = [...timers].filter(([, t]) => t.at <= end).sort((a, b) => a[1].at - b[1].at)[0]; if (!item) break; now = item[1].at; timers.delete(item[0]); item[1].fn(); } now = end; },
  };
}
function setup(write, load = async () => null) {
  const writes = [], fakeClock = clock();
  const backend = { load, async write(key, text, receipt) { writes.push({ key, text, ...receipt }); return write ? write(key, text, receipt) : { key, ...receipt, verified: true }; } };
  return { session: createMemoryStorageSession({ backend, clock: fakeClock, debounceMs: 100, maxWaitMs: 300 }), writes, clock: fakeClock };
}

test('memory accepts immediately; completion waits for the matching disk acknowledgement', async () => {
  const gate = deferred(), started = deferred();
  const { session, writes } = setup(async (key, text, receipt) => { started.resolve(); await gate.promise; return { key, ...receipt, verified: true }; });
  const receipt = session.setItem('auto', 'latest'); let saved = false;
  const completed = session.whenSaved(receipt).then(() => { saved = true; });
  assert.equal(session.getItem('auto'), 'latest'); assert.equal(writes.length, 0); assert.equal(session.status().phase, 'pending');
  const flushing = session.flush(); await started.promise;
  assert.equal(saved, false); assert.equal(session.status().phase, 'saving');
  gate.resolve(); const finished = await flushing; await completed;
  assert.equal(finished.phase, 'saved'); assert.equal(finished.running, false);
  assert.equal(session.status().phase, 'saved'); assert.equal(saved, true);
});

test('ten object changes serialize once and superseded receipts resolve to the newest value', async () => {
  const { session, writes } = setup(); let state, first;
  for (let i = 0; i < 10; i++) { state = { turn: i }; const receipt = session.requestJSON('auto', () => state); first ||= receipt; }
  assert.equal(session.status().serializations, 0);
  const saved = session.whenSaved(first); await session.flush();
  assert.equal(session.status().serializations, 1); assert.equal(writes.length, 1); assert.equal(writes[0].text, '{"turn":9}');
  assert.equal((await saved).superseded, true);
});

test('changes during a disk write remain dirty and reach a second commit', async () => {
  const a = deferred(), b = deferred(), startedA = deferred(), startedB = deferred(); let count = 0;
  const { session, writes } = setup(async (key, text, receipt) => { count++; (count === 1 ? startedA : startedB).resolve(); await (count === 1 ? a : b).promise; return { key, ...receipt, verified: true }; });
  let state = { turn: 1 }; session.requestJSON('auto', () => state);
  const flushing = session.flush(); await startedA.promise;
  state.turn = 2; const latest = session.requestJSON('auto', () => state); let saved = false;
  const completed = session.whenSaved(latest).then(() => { saved = true; });
  a.resolve(); await startedB.promise;
  assert.equal(saved, false); assert.equal(session.status().dirty, true);
  assert.deepEqual(writes.map(row => row.text), ['{"turn":1}', '{"turn":2}']);
  b.resolve(); await flushing; await completed; assert.equal(session.status().dirty, false);
});

test('a newer revision on one key cannot satisfy another key receipt', async () => {
  const first = deferred(), second = deferred(), started = deferred(), startedSecond = deferred(); let count = 0;
  const { session } = setup(async (key, text, receipt) => { count++; (count === 1 ? started : startedSecond).resolve(); await (count === 1 ? first : second).promise; return { key, ...receipt, verified: true }; });
  session.setItem('a', 'old'); const receiptB = session.setItem('b', 'b'); session.setItem('a', 'newer');
  let savedB = false; const completed = session.whenSaved(receiptB).then(() => { savedB = true; });
  const flushing = session.flush(); await started.promise; first.resolve(); await startedSecond.promise;
  assert.equal(savedB, false); assert.deepEqual(session.status().dirtyKeys, ['b']);
  second.resolve(); await flushing; await completed;
});

test('other keys get a turn while a frequently changing key is saving', async () => {
  const gate = deferred(), started = deferred(); let count = 0;
  const { session, writes } = setup(async (key, text, receipt) => { if (++count === 1) { started.resolve(); await gate.promise; } return { key, ...receipt, verified: true }; });
  session.setItem('auto', '1'); session.setItem('manual', 'slot'); const flushing = session.flush(); await started.promise;
  for (let i = 2; i <= 10; i++) session.setItem('auto', String(i));
  gate.resolve(); await flushing; assert.deepEqual(writes.map(v => [v.key, v.text]), [['auto', '1'], ['manual', 'slot'], ['auto', '10']]);
});

test('failed close retains the latest memory value, rejects waiters, and permits retry', async () => {
  let fail = true;
  const { session, writes } = setup(async (key, text, receipt) => { if (fail) throw new Error('disk failure'); return { key, ...receipt, verified: true }; });
  const receipt = session.setItem('auto', 'unsaved'); const waiting = assert.rejects(session.whenSaved(receipt), /disk failure/);
  await assert.rejects(session.close(), /disk failure/); await waiting;
  assert.equal(session.status().closed, false); assert.equal(session.status().dirty, true); assert.equal(session.getItem('auto'), 'unsaved');
  session.setItem('auto', 'newest'); fail = false; await session.close();
  assert.equal(writes.at(-1).text, 'newest'); assert.equal(session.status().closed, true); assert.equal(session.status().closing, false);
  assert.throws(() => session.setItem('auto', 'late'), /closing/);
});

test('malformed acknowledgements never mark memory data saved', async () => {
  const { session } = setup(async (key, text, receipt) => ({ key, revision: receipt.revision + 1, verified: true }));
  session.setItem('auto', 'value'); await assert.rejects(session.flush(), /acknowledgement/);
  assert.equal(session.status().dirty, true); assert.equal(session.status().phase, 'error');
});

test('serialization failure leaves the save pending and never calls the backend', async () => {
  const { session, writes } = setup(); const cyclic = {}; cyclic.self = cyclic;
  session.requestJSON('auto', () => cyclic); await assert.rejects(session.flush(), /circular/i);
  assert.equal(writes.length, 0); assert.equal(session.status().dirty, true);
  session.requestJSON('auto', () => ({ repaired: true })); await session.flush();
  assert.equal(session.getItem('auto'), '{"repaired":true}');
});

test('continuous requests respect the maximum queue delay', async () => {
  const { session, clock, writes } = setup(); session.setItem('auto', '0');
  for (let i = 1; i <= 3; i++) { clock.advance(80); session.setItem('auto', String(i)); }
  clock.advance(59); await tick(); assert.equal(writes.length, 0);
  clock.advance(1); await tick(); assert.equal(writes.length, 1); assert.equal(writes[0].text, '3'); assert.equal(session.status().dirty, false);
});

test('background failures are visible and do not cause an endless retry loop', async () => {
  let fail = true;
  const { session, clock, writes } = setup(async (key, text, receipt) => { if (fail) throw new Error('offline'); return { key, ...receipt, verified: true }; });
  session.setItem('auto', 'value'); clock.advance(100); await tick();
  assert.equal(session.status().phase, 'error'); clock.advance(10000); await tick(); assert.equal(writes.length, 1);
  fail = false; await session.flush(); assert.equal(session.status().phase, 'saved');
});

test('restore is atomic and cannot overwrite dirty values', async () => {
  let fail = false;
  const { session } = setup(null, async key => { if (fail && key === 'b') throw new Error('corrupt restore'); return { text: fail ? 'replacement' : 'original', revision: 7, verified: true }; });
  await session.restore(['a']); fail = true; await assert.rejects(session.restore(['a', 'b']), /corrupt restore/);
  assert.equal(session.getItem('a'), 'original'); assert.equal(session.getItem('b'), null);
  session.setItem('a', 'pending'); await assert.rejects(session.restore(['a']), /pending changes/);
  assert.equal(session.getItem('a'), 'pending'); await session.flush();
});

test('synchronous JSON reads materialize once per revision and reuse that text on flush', async () => {
  const { session } = setup(); let state = { turn: 1 }; session.requestJSON('auto', () => state);
  assert.equal(session.getItem('auto'), '{"turn":1}'); assert.equal(session.getItem('auto'), '{"turn":1}');
  state = { turn: 2 }; session.requestJSON('auto', () => state);
  assert.equal(session.getItem('auto'), '{"turn":2}'); await session.flush(); assert.equal(session.status().serializations, 2);
});

test('observer errors and reentrant updates cannot turn a commit into data loss', async () => {
  const { session, writes } = setup(); let requested = false;
  session.subscribe(() => { throw new Error('broken observer'); });
  session.subscribe(state => { if (state.writes === 1 && !requested) { requested = true; session.setItem('auto', 'newer'); } });
  session.setItem('auto', 'first'); await session.flush();
  assert.deepEqual(writes.map(row => row.text), ['first', 'newer']); assert.equal(session.status().dirty, false);
});

test('restored reads stay in memory and do not repeat backend loads', async () => {
  let loads = 0;
  const { session } = setup(null, async () => { loads++; return { text: '한글😀', revision: 42, id: 'saved', verified: true }; });
  await session.restore(['auto', 'auto']); for (let i = 0; i < 100; i++) assert.equal(session.getItem('auto'), '한글😀');
  assert.equal(loads, 1); assert.equal(session.setItem('auto', 'changed').revision, 43); await session.flush();
});

test('native snapshot adapter rejects truncated metadata before decoding or caching it', async () => {
  const bytes = new ArrayBuffer(8); new DataView(bytes).setUint32(0, 100, true);
  let decodes = 0; const backend = createTauriStorageBackend({ invoke: async () => bytes, worker: { worker: true, call: async () => { decodes++; } } });
  await assert.rejects(backend.load('auto'), /metadata length/); assert.equal(decodes, 0);
});

// A small inline-only native protocol double exercises transport failures.
// Real SQLite, binary chunks and process recovery are covered by run.cjs.
function protocol() {
  const { createStorageChunkCodec } = require('../storage-chunks.js');
  const codec = createStorageChunkCodec(), heads = new Map(), prepared = new Map(), commits = new Map();
  const control = { dropReply: false, dropDeleteReply: false, failHeadAfterCommit: false, failHead: 0, failCommit: false, commitCalls: 0, uniqueCommits: 0 };
  async function seed(key, text, revision) {
    const request = { id: crypto.randomUUID(), base_id: heads.get(key)?.request.id || '', key, mode: 'chunks', revision, manifest: (await codec.encode(text)).manifest };
    const commit = { request, verified: true }; heads.set(key, commit); commits.set(request.id, commit); return commit;
  }
  const worker = { worker: true, async call(action, payload) {
    if (action === 'encode') return codec.encode(payload.text);
    if (action === 'release') return true;
    if (action === 'decode') return codec.decode(new Uint8Array(payload.bytes), payload.manifest);
    throw new Error('Unexpected worker action');
  } };
  const invoke = async (name, args) => {
    if (name === 'proto_head') { if (control.failHead) { control.failHead--; throw new Error('head unavailable'); } return heads.get(args.key) || null; }
    if (name === 'proto_prepare') {
      const request = args.request;
      if (commits.has(request.id)) return { missing: [], already_committed: true };
      assert.equal(request.base_id, heads.get(request.key)?.request.id || '');
      prepared.set(request.id, request); return { missing: [], already_committed: false };
    }
    if (name === 'proto_commit') {
      control.commitCalls++;
      if (control.failCommit) throw new Error('injected failure');
      let commit = commits.get(args.id);
      if (!commit) { commit = { request: prepared.get(args.id), verified: true }; commits.set(args.id, commit); heads.set(commit.request.key, commit); control.uniqueCommits++; }
      if (control.dropReply) { control.dropReply = false; if (control.failHeadAfterCommit) control.failHead = 1; throw new Error('lost response'); }
      return { commit };
    }
    if (name === 'proto_abort') { prepared.delete(args.id); return; }
    if (name === 'proto_remove_many') {
      for (const [key, base] of args.entries) if (heads.has(key) && heads.get(key).request.id !== base) throw new Error('stale delete');
      for (const [key] of args.entries) heads.delete(key);
      if (control.dropDeleteReply) { control.dropDeleteReply = false; throw new Error('lost delete response'); }
      return;
    }
    if (name === 'proto_snapshot') {
      const head = heads.get(args.key); if (!head) return new ArrayBuffer(4);
      const metadata = new TextEncoder().encode(JSON.stringify(head)), bytes = new TextEncoder().encode(head.request.manifest.inline);
      const frame = new Uint8Array(4 + metadata.length + bytes.length); new DataView(frame.buffer).setUint32(0, metadata.length, true); frame.set(metadata, 4); frame.set(bytes, 4 + metadata.length); return frame.buffer;
    }
    throw new Error('Unexpected native command');
  };
  return { backend: createTauriStorageBackend({ invoke, worker }), control, seed, heads };
}

test('a commit response lost with an unavailable head retries the original ID', async () => {
  const { backend, control } = protocol();
  control.dropReply = true; control.failHeadAfterCommit = true;
  await assert.rejects(backend.write('auto', 'value', { revision: 1 }), /lost response/);
  const saved = await backend.write('auto', 'value', { revision: 1 });
  assert.equal(saved.verified, true); assert.equal(control.uniqueCommits, 1); assert.equal(control.commitCalls, 2);
  assert.equal((await backend.load('auto')).text, 'value');
});

test('replacing a failed pending write cannot silently overwrite another writer', async () => {
  const { backend, control, seed, heads } = protocol(); await seed('auto', 'old', 1); await backend.load('auto');
  control.failCommit = true; await assert.rejects(backend.write('auto', 'pending', { revision: 2 }), /injected failure/);
  const external = await seed('auto', 'external', 2); control.failCommit = false;
  await assert.rejects(backend.write('auto', 'newer', { revision: 3 }), /conflict/);
  assert.equal(heads.get('auto').request.id, external.request.id); assert.equal(control.uniqueCommits, 0);
});

test('local queue revisions remain distinct from an existing native revision', async () => {
  const { backend, seed } = protocol(); await seed('auto', 'old', 40);
  const session = createMemoryStorageSession({ backend, clock: clock() });
  const ticket = session.setItem('auto', 'new'); assert.equal(ticket.revision, 1); await session.flush();
  const saved = await session.whenSaved(ticket); assert.equal(saved.revision, 1); assert.equal(saved.databaseRevision, 41);
  assert.equal((await backend.load('auto')).revision, 41);
});

test('lazy hydration refuses dirty replacement; eviction retains confirmed receipts', async () => {
  const { session } = setup();
  session.hydrate('manual', { text: 'saved', revision: 9, id: 'native', verified: true });
  assert.equal(session.getItem('manual'), 'saved');
  assert.equal(session.evict('manual'), true);
  assert.equal(session.isLoaded('manual'), false);
  assert.equal((await session.whenSaved({ key: 'manual', revision: 9 })).verified, true);
  const ticket = session.setItem('manual', 'pending');
  assert.equal(session.evict('manual'), false);
  assert.throws(() => session.hydrate('manual', { text: 'stale', revision: 9, verified: true }), /pending/);
  await session.flush(); assert.equal((await session.whenSaved(ticket)).revision, ticket.revision);
});

test('a write during batch deletion remains pending and is saved after the delete', async () => {
  const started = deferred(), gate = deferred(), calls = [];
  const session = createMemoryStorageSession({ clock: clock(), backend: {
    load: async () => null,
    async removeMany(entries) { calls.push(['delete', entries.map(v => v.key)]); started.resolve(); await gate.promise; return entries.map(v => ({ ...v, deleted: true, verified: true })); },
    async write(key, text, receipt) { calls.push(['write', key, text]); return { key, ...receipt, verified: true }; },
  } });
  session.removeItem('a'); session.removeItem('b'); const flushing = session.flush(); await started.promise;
  const latest = session.setItem('a', 'replacement'); assert.equal(session.getItem('b'), null);
  gate.resolve(); await flushing; await session.whenSaved(latest);
  assert.deepEqual(calls, [['delete', ['a', 'b']], ['write', 'a', 'replacement']]);
  assert.deepEqual(session.keys(), ['a']); assert.equal(session.status().dirty, false);
});

test('an incomplete delete acknowledgement leaves every key pending for retry', async () => {
  let valid = false;
  const session = createMemoryStorageSession({ clock: clock(), backend: {
    load: async () => null, write: async () => { throw new Error('unexpected write'); },
    async removeMany(entries) { return entries.map((v, i) => ({ ...v, deleted: true, verified: valid || i === 0 })); },
  } });
  session.removeItem('a'); session.removeItem('b'); await assert.rejects(session.flush(), /acknowledgement/);
  assert.deepEqual(session.status().dirtyKeys, ['a', 'b']); assert.equal(session.status().writes, 0);
  valid = true; await session.flush(); assert.equal(session.status().dirty, false);
});

test('native deletion confirms a lost reply and rejects a stale head without deleting other keys', async () => {
  const { backend, control, seed, heads } = protocol();
  await seed('a', 'first', 1); await backend.load('a');
  control.dropDeleteReply = true;
  assert.equal((await backend.removeMany([{ key: 'a', revision: 2 }]))[0].deleted, true);
  await seed('a', 'second', 3); await seed('b', 'keep', 1); await backend.load('a'); await backend.load('b');
  await seed('a', 'external', 4);
  await assert.rejects(backend.removeMany([{ key: 'a', revision: 4 }, { key: 'b', revision: 5 }]), /stale delete/);
  assert.equal(heads.get('a').request.manifest.inline, 'external');
  assert.equal(heads.get('b').request.manifest.inline, 'keep');
});
