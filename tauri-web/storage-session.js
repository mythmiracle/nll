// Memory-first storage. Only backend acknowledgements advance saved revisions.
function createMemoryStorageSession(options) {
  const backend = options.backend;
  const debounceMs = options.debounceMs ?? 1200, maxWaitMs = options.maxWaitMs ?? 4000;
  const clock = options.clock || { now: () => performance.now(), setTimeout: (fn, ms) => setTimeout(fn, ms), clearTimeout: id => clearTimeout(id) };
  if (!backend || typeof backend.load !== 'function' || typeof backend.write !== 'function') throw new TypeError('A storage backend is required');
  if (!(debounceMs >= 0 && maxWaitMs > 0 && Number.isFinite(debounceMs) && Number.isFinite(maxWaitMs))) throw new TypeError('Invalid save delays');
  const memory = new Map(), dirty = new Map(), committed = new Map(), listeners = new Set(), waiters = new Set();
  let revision = 0, requests = 0, serializations = 0, writes = 0, timer = null, running = null;
  let restoring = false, closing = false, closed = false, lastError = null;
  const keyOf = key => { key = String(key); if (!key || new TextEncoder().encode(key).length > 256) throw new TypeError('Invalid storage key'); return key; };
  const assertWritable = () => { if (restoring || closing || closed) throw new Error('Storage is restoring or closing'); };
  const clearTimer = () => { if (timer !== null) clock.clearTimeout(timer); timer = null; };
  function status() {
    return {
      phase: closed ? 'closed' : restoring ? 'restoring' : lastError ? 'error' : running ? 'saving' : dirty.size ? 'pending' : 'saved',
      dirty: dirty.size > 0, dirtyKeys: [...dirty.keys()], revision, requests, serializations, writes,
      running: !!running, closing, closed, error: lastError?.message || null,
      pending: [...dirty].map(([key, entry]) => ({ key, revision: entry.revision, savedRevision: committed.get(key)?.revision || 0 })),
    };
  }
  function publish() { for (const listener of listeners) { try { listener(status()); } catch (_) { /* Observers cannot change commit success. */ } } }
  function settleWaiters(error) {
    for (const waiter of waiters) {
      const saved = committed.get(waiter.ticket.key);
      if (saved && saved.revision >= waiter.ticket.revision) { waiters.delete(waiter); waiter.resolve({ ...saved, superseded: saved.revision > waiter.ticket.revision }); }
      else if (error) { waiters.delete(waiter); waiter.reject(error); }
    }
  }
  function schedule() {
    clearTimer();
    if (!dirty.size || closed || closing || lastError) return;
    const oldest = Math.min(...[...dirty.values()].map(entry => entry.firstAt));
    timer = clock.setTimeout(() => { timer = null; flush().catch(() => {}); }, Math.min(debounceMs, Math.max(0, maxWaitMs - (clock.now() - oldest))));
  }
  function materialize(entry) {
    if (entry.deleted) return null;
    if (entry.text === null) {
      const text = JSON.stringify(entry.readLatest());
      if (typeof text !== 'string') throw new TypeError('The save object must be JSON serializable');
      entry.text = text;
      entry.readLatest = null;
      serializations++;
    }
    return entry.text;
  }
  function accept(key, text, readLatest, deleted = false) {
    assertWritable(); key = keyOf(key);
    const current = memory.get(key);
    if (!deleted && !current?.deleted && text !== null && current?.text === text) return { key, revision: current.revision };
    if (revision >= Number.MAX_SAFE_INTEGER) throw new Error('Storage revision limit reached');
    const entry = { text, readLatest, deleted, revision: ++revision, firstAt: dirty.get(key)?.firstAt ?? clock.now() };
    memory.set(key, entry); dirty.set(key, entry); requests++; lastError = null;
    schedule(); publish();
    return { key, revision: entry.revision };
  }
  async function drain() {
    try {
      while (dirty.size) {
        // Each key gets a turn even when another key changes during its write.
        for (const key of [...dirty.keys()]) {
          const entry = dirty.get(key);
          if (!entry) continue;
          if (entry.deleted && typeof backend.removeMany === 'function') {
            const removing = [...dirty].filter(([, item]) => item.deleted);
            const acknowledgements = await backend.removeMany(removing.map(([key, item]) => ({ key, revision: item.revision })));
            if (!Array.isArray(acknowledgements) || acknowledgements.length !== removing.length) throw new Error('Delete acknowledgement mismatch');
            for (let i = 0; i < removing.length; i++) {
              const [deletedKey, item] = removing[i], ack = acknowledgements[i];
              if (!ack?.verified || ack.key !== deletedKey || ack.revision !== item.revision || !ack.deleted) throw new Error('Delete acknowledgement mismatch');
            }
            for (let i = 0; i < removing.length; i++) {
              const [deletedKey, item] = removing[i]; committed.set(deletedKey, { ...acknowledgements[i] }); writes++;
              if (dirty.get(deletedKey) === item) dirty.delete(deletedKey);
            }
            settleWaiters(); publish(); continue;
          }
          if (entry.deleted) throw new Error('The storage backend does not support deletion');
          const text = materialize(entry);
          const acknowledgement = await backend.write(key, text, { revision: entry.revision });
          if (!acknowledgement?.verified || acknowledgement.key !== key || acknowledgement.revision !== entry.revision) throw new Error('Storage acknowledgement mismatch');
          committed.set(key, { ...acknowledgement }); writes++;
          if (dirty.get(key) === entry) dirty.delete(key);
          settleWaiters(); publish();
        }
      }
      lastError = null;
      return status();
    } catch (error) {
      lastError = error instanceof Error ? error : new Error(String(error));
      clearTimer(); settleWaiters(lastError); publish();
      throw lastError;
    }
  }
  function flush() {
    clearTimer();
    if (restoring) return Promise.reject(new Error('Storage is restoring'));
    if (running) return running;
    if (!dirty.size) return Promise.resolve(status());
    lastError = null;
    const work = Promise.resolve().then(drain);
    const finish = () => {
      running = null;
      if (dirty.size && !lastError) schedule();
      const result = status();
      publish();
      return result;
    };
    running = work.then(finish, error => { finish(); throw error; });
    publish();
    return running;
  }
  async function restore(keys) {
    assertWritable();
    if (dirty.size || running) throw new Error('Cannot restore over pending changes');
    const unique = [...new Set(keys.map(keyOf))];
    restoring = true; publish();
    try {
      const restored = [];
      for (const key of unique) {
        const value = await backend.load(key);
        if (value !== null && (typeof value.text !== 'string' || !Number.isSafeInteger(value.revision) || value.revision < 1 || !value.verified)) throw new Error('Invalid restored value');
        restored.push([key, value]);
      }
      // Failed restores never replace a subset of the memory cache.
      for (const [key, value] of restored) {
        if (value === null) { memory.delete(key); committed.delete(key); }
        else {
          revision = Math.max(revision, value.revision);
          memory.set(key, { text: value.text, readLatest: null, revision: value.revision });
          committed.set(key, { key, revision: value.revision, verified: true, id: value.id });
        }
      }
      lastError = null;
    } catch (error) { lastError = error instanceof Error ? error : new Error(String(error)); throw lastError; }
    finally { restoring = false; publish(); }
  }
  function whenSaved(ticket) {
    if (!ticket || !Number.isSafeInteger(ticket.revision) || ticket.revision < 1) return Promise.reject(new TypeError('Invalid save receipt'));
    const key = keyOf(ticket.key), current = memory.get(key);
    const saved = committed.get(key);
    if (saved && saved.revision >= ticket.revision) return Promise.resolve({ ...saved, superseded: saved.revision > ticket.revision });
    if (!current || ticket.revision > current.revision) return Promise.reject(new Error('Unknown save receipt'));
    if (lastError) return Promise.reject(lastError);
    return new Promise((resolve, reject) => waiters.add({ ticket: { key, revision: ticket.revision }, resolve, reject }));
  }
  async function close() {
    if (closed) return status();
    if (restoring) throw new Error('Storage is restoring');
    closing = true; clearTimer(); publish();
    try { await flush(); closed = true; }
    finally { closing = false; publish(); }
    return status();
  }
  return {
    restore,
    hydrate(key, value) {
      assertWritable(); key = keyOf(key);
      if (dirty.has(key)) throw new Error('Cannot hydrate over pending changes');
      if (!value || typeof value.text !== 'string' || !Number.isSafeInteger(value.revision) || value.revision < 1 || !value.verified) throw new Error('Invalid hydrated value');
      revision = Math.max(revision, value.revision);
      memory.set(key, { text: value.text, readLatest: null, revision: value.revision });
      committed.set(key, { key, revision: value.revision, id: value.id, verified: true }); publish();
    },
    isLoaded: key => memory.has(keyOf(key)),
    evict(key) { key=keyOf(key); if(dirty.has(key))return false; memory.delete(key);return true; },
    getItem(key) { const entry = memory.get(keyOf(key)); return entry ? materialize(entry) : null; },
    setItem(key, text) { if (typeof text !== 'string') throw new TypeError('Save text must be a string'); return accept(key, text, null); },
    requestJSON(key, readLatest) { if (typeof readLatest !== 'function') throw new TypeError('A latest-state reader is required'); return accept(key, null, readLatest); },
    removeItem(key) { return accept(key, null, null, true); },
    keys: () => [...memory].filter(([,entry])=>!entry.deleted).map(([key])=>key), flush, whenSaved, close, status, stats: status,
    subscribe(listener) { listeners.add(listener); try { listener(status()); } catch (_) {} return () => listeners.delete(listener); },
  };
}
if (typeof module !== 'undefined') module.exports = { createMemoryStorageSession };
