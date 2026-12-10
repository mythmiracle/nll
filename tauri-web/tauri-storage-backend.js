// Binary Tauri transport for the memory session. No IndexedDB or HTTP helper.
function createTauriStorageBackend(options = {}) {
  const MAX_UPLOAD_BATCH = 4 * 1024 * 1024, MAX_UPLOAD_CHUNKS = 128;
  const invoke = options.invoke || window.__TAURI__.core.invoke;
  const worker = options.worker || createStorageChunkWorker();
  if (!worker.worker) throw new Error('A storage Worker is required');
  const heads = new Map(), attempts = new Map();
  let tail = Promise.resolve();
  const serial = operation => { const work = tail.then(operation); tail = work.catch(() => {}); return work; };
  const assertCommit = (commit, request) => {
    const actual = commit?.request;
    if (!commit?.verified || !actual || actual.id !== request.id || actual.key !== request.key || actual.mode !== 'chunks' || actual.base_id !== request.base_id || actual.revision !== request.revision || actual.manifest.root !== request.manifest.root) throw new Error('SQLite commit acknowledgement mismatch');
    return actual;
  };
  const receipt = (request, revision) => ({ key: request.key, revision, databaseRevision: request.revision, id: request.id, root: request.manifest.root, verified: true });
  return {
    dispose() { return serial(async()=>{worker.dispose?.();heads.clear();attempts.clear();}); },
    removeMany(entries) { return serial(async () => {
      const removing=[];
      for (const entry of entries) {
        if (!heads.has(entry.key)) {
          const head=await invoke('proto_head',{mode:'chunks',key:entry.key}); heads.set(entry.key,head?.request||null);
        }
        removing.push([entry.key,heads.get(entry.key)?.id||'']);
      }
      try { await invoke('proto_remove_many',{entries:removing}); }
      catch(error) {
        for(const entry of entries) if(await invoke('proto_head',{mode:'chunks',key:entry.key})) throw error;
      }
      for(const entry of entries) {heads.set(entry.key,null);attempts.delete(entry.key);}
      return entries.map(entry=>({...entry,verified:true,deleted:true}));
    }); },
    load(key) { return serial(async () => {
      const frame = await invoke('proto_snapshot', { mode: 'chunks', key });
      if (!(frame instanceof ArrayBuffer) || frame.byteLength < 4) throw new Error('Invalid snapshot frame');
      const length = new DataView(frame).getUint32(0, true);
      if (length === 0 && frame.byteLength === 4) { heads.set(key, null); return null; }
      if (!length || length > 1048576 || length > frame.byteLength - 4) throw new Error('Invalid snapshot metadata length');
      const commit = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(new Uint8Array(frame, 4, length)));
      const request = commit?.request;
      if (!commit?.verified || request?.key !== key || request.mode !== 'chunks' || !Number.isSafeInteger(request.revision) || request.revision < 1 || request.manifest?.bytes !== frame.byteLength - 4 - length) throw new Error('Invalid snapshot metadata');
      const bytes = frame.slice(4 + length);
      const text = await worker.call('decode', { bytes, manifest: request.manifest });
      heads.set(key, request);
      return { text, revision: request.revision, id: request.id, verified: true };
    }); },
    write(key, text, { revision }) { return serial(async () => {
      let request;
      try {
        const encoded = await worker.call('encode', { text });
        let pending = attempts.get(key);
        if (!heads.has(key) || pending && pending.revision !== revision) {
          const head = await invoke('proto_head', { mode: 'chunks', key });
          if (head && (!head.verified || head.request?.key !== key || head.request.mode !== 'chunks' || !Number.isSafeInteger(head.request.revision))) throw new Error('Unverified SQLite head');
          if (pending) {
            const current = head?.request?.id || '';
            if (current !== pending.request.id && current !== pending.request.base_id) throw new Error('Save conflict: current snapshot changed');
            if (current === pending.request.id) assertCommit(head, pending.request);
          }
          heads.set(key, head?.request || null);
          if (pending) await invoke('proto_abort', { id: pending.request.id });
          pending = null;
        }
        if (pending && pending.request.manifest.root !== encoded.manifest.root) throw new Error('A save revision was reused for different data');
        const head = heads.get(key);
        const databaseRevision = Math.max((head?.revision || 0) + 1, revision);
        if (!Number.isSafeInteger(databaseRevision)) throw new Error('SQLite revision limit reached');
        request = pending?.request || { id: crypto.randomUUID(), base_id: head?.id || '', mode: 'chunks', key, revision: databaseRevision, manifest: encoded.manifest };
        attempts.set(key, { request, revision });
        const prepared = await invoke('proto_prepare', { request });
        const sizes = new Map(request.manifest.chunks.map(part => [part.hash, part.bytes]));
        const groups = [];
        let group = [], size = 4;
        for (const digest of prepared.missing) {
          const bytes = sizes.get(digest);
          if (!Number.isInteger(bytes) || bytes <= 0) throw new Error('Unknown requested chunk');
          if (group.length && (size + bytes + 36 > MAX_UPLOAD_BATCH || group.length >= MAX_UPLOAD_CHUNKS)) {
            groups.push(group);
            group = [];
            size = 4;
          }
          group.push(digest);
          size += bytes + 36;
        }
        if (group.length) groups.push(group);
        let nextPack = groups.length ? worker.call('pack', { hashes: groups[0], maxBytes: MAX_UPLOAD_BATCH }) : null;
        try {
          for (let i = 0; i < groups.length; i++) {
            const batch = await nextPack;
            nextPack = i + 1 < groups.length
              ? worker.call('pack', { hashes: groups[i + 1], maxBytes: MAX_UPLOAD_BATCH })
              : null;
            await invoke('proto_upload', batch, { headers: { 'x-upload-id': request.id } });
          }
        } catch (uploadError) {
          if (nextPack) await nextPack.catch(() => {});
          throw uploadError;
        }
        const result = await invoke('proto_commit', { id: request.id, fail: false });
        heads.set(key, assertCommit(result.commit, request)); attempts.delete(key);
        return receipt(request, revision);
      } catch (error) {
        if (request) {
          // A lost response can follow a successful disk commit. Confirm it
          // before retrying; never report completion from an upload response.
          try {
            const head = await invoke('proto_head', { mode: 'chunks', key });
            if (head?.request?.id === request.id) {
              heads.set(key, assertCommit(head, request)); attempts.delete(key);
              return receipt(request, revision);
            }
          } catch (_) { /* Keep the failed attempt for an idempotent retry. */ }
          await invoke('proto_abort', { id: request.id }).catch(() => {});
        }
        throw error;
      } finally { await worker.call('release').catch(() => {}); }
    }); },
  };
}
if (typeof module !== 'undefined') module.exports = { createTauriStorageBackend };
