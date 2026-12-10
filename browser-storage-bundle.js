// Universal 3-storage (localStorage + sessionStorage + IndexedDB) bundle codec
// and per-game IndexedDB isolation wrapper. (v2 bundles only)
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.NllStorageBundle = api;
})(typeof globalThis !== 'undefined' ? globalThis : window, function createNllStorageBundle() {
  'use strict';

  const WML_MARKERS = new Map();

  const TYPED_ARRAY_NAMES = [
    'Int8Array',
    'Uint8Array',
    'Uint8ClampedArray',
    'Int16Array',
    'Uint16Array',
    'Int32Array',
    'Uint32Array',
    'Float32Array',
    'Float64Array',
    'BigInt64Array',
    'BigUint64Array',
  ];

  function bytesToBase64(bytes) {
    let binary = '';
    const chunk = 0x8000;
    for (let i = 0; i < bytes.length; i += chunk) {
      binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
    }
    if (typeof btoa === 'function') return btoa(binary);
    return Buffer.from(bytes).toString('base64');
  }

  function base64ToBytes(b64) {
    if (typeof atob === 'function') {
      const binary = atob(b64);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
      return bytes;
    }
    return new Uint8Array(Buffer.from(b64, 'base64'));
  }

  async function encodeValueAsync(value) {
    if (value === undefined) return { __nllType: 'Undefined' };
    if (value === null || typeof value === 'boolean' || typeof value === 'string') return value;
    if (typeof value === 'number') {
      if (Number.isNaN(value)) return { __nllType: 'Number', value: 'NaN' };
      if (value === Infinity) return { __nllType: 'Number', value: 'Infinity' };
      if (value === -Infinity) return { __nllType: 'Number', value: '-Infinity' };
      return value;
    }
    if (typeof value === 'bigint') return { __nllType: 'BigInt', value: value.toString() };
    if (value instanceof Date) return { __nllType: 'Date', value: Number.isNaN(value.getTime()) ? null : value.toISOString() };
    if (value instanceof RegExp) return { __nllType: 'RegExp', source: value.source, flags: value.flags };
    if (typeof Blob !== 'undefined' && value instanceof Blob) {
      const buf = await value.arrayBuffer();
      return { __nllType: 'Blob', mime: value.type || '', base64: bytesToBase64(new Uint8Array(buf)) };
    }
    if (value instanceof ArrayBuffer) {
      return { __nllType: 'ArrayBuffer', base64: bytesToBase64(new Uint8Array(value)) };
    }
    if (ArrayBuffer.isView(value)) {
      const ctorName = value.constructor?.name || 'Uint8Array';
      const bytes = new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
      return { __nllType: 'TypedArray', ctor: ctorName, base64: bytesToBase64(bytes) };
    }
    if (value instanceof Map) {
      const entries = [];
      for (const [k, v] of value.entries()) entries.push([await encodeValueAsync(k), await encodeValueAsync(v)]);
      return { __nllType: 'Map', entries };
    }
    if (value instanceof Set) {
      const items = [];
      for (const item of value.values()) items.push(await encodeValueAsync(item));
      return { __nllType: 'Set', items };
    }
    if (Array.isArray(value)) {
      const out = [];
      for (let i = 0; i < value.length; i++) out.push(await encodeValueAsync(value[i]));
      return out;
    }
    if (typeof value === 'object') {
      const keys = Object.keys(value);
      if (Object.prototype.hasOwnProperty.call(value, '__nllType')) {
        const entries = [];
        for (const k of keys) entries.push([k, await encodeValueAsync(value[k])]);
        return { __nllType: 'Object', entries };
      }
      const out = {};
      for (const k of keys) out[k] = await encodeValueAsync(value[k]);
      return out;
    }
    return String(value);
  }

  function decodeValue(encoded) {
    if (encoded === null || typeof encoded !== 'object') return encoded;
    if (Array.isArray(encoded)) return encoded.map(decodeValue);
    const kind = encoded.__nllType;
    if (!kind) {
      const out = {};
      for (const k of Object.keys(encoded)) out[k] = decodeValue(encoded[k]);
      return out;
    }
    switch (kind) {
      case 'Undefined':
        return undefined;
      case 'Number':
        if (encoded.value === 'NaN') return NaN;
        if (encoded.value === 'Infinity') return Infinity;
        if (encoded.value === '-Infinity') return -Infinity;
        return Number(encoded.value);
      case 'BigInt':
        return BigInt(encoded.value);
      case 'Date':
        return encoded.value === null ? new Date(NaN) : new Date(encoded.value);
      case 'RegExp':
        return new RegExp(encoded.source, encoded.flags);
      case 'Blob': {
        const bytes = base64ToBytes(encoded.base64);
        if (typeof Blob !== 'undefined') return new Blob([bytes], { type: encoded.mime || '' });
        return bytes;
      }
      case 'ArrayBuffer':
        return base64ToBytes(encoded.base64).buffer;
      case 'TypedArray': {
        const bytes = base64ToBytes(encoded.base64);
        if (encoded.ctor === 'DataView') return new DataView(bytes.buffer);
        if (TYPED_ARRAY_NAMES.includes(encoded.ctor) && typeof globalThis[encoded.ctor] === 'function') {
          const Ctor = globalThis[encoded.ctor];
          return new Ctor(bytes.buffer.slice(0));
        }
        return bytes;
      }
      case 'Map':
        return new Map((encoded.entries || []).map(([k, v]) => [decodeValue(k), decodeValue(v)]));
      case 'Set':
        return new Set((encoded.items || []).map(decodeValue));
      case 'Object': {
        const out = {};
        for (const [k, v] of encoded.entries || []) out[k] = decodeValue(v);
        return out;
      }
      default:
        return encoded;
    }
  }

  function readWebStorage(storage, documentRef) {
    const out = Object.create(null);
    if (!storage) return out;
    let proto = null;
    let frame = null;
    try {
      if (documentRef && typeof documentRef.createElement === 'function' && documentRef.body) {
        frame = documentRef.createElement('iframe');
        frame.hidden = true;
        documentRef.body.appendChild(frame);
        if (frame.contentWindow?.Storage?.prototype) {
          proto = frame.contentWindow.Storage.prototype;
        }
      }
    } catch (_) {
      proto = null;
    }
    try {
      let len = 0;
      const lenGetter = proto ? Object.getOwnPropertyDescriptor(proto, 'length')?.get : null;
      if (typeof lenGetter === 'function') {
        try {
          len = lenGetter.call(storage);
        } catch (_) {
          proto = null;
          len = storage.length;
        }
      } else {
        proto = null;
        len = storage.length;
      }
      for (let i = 0; i < len; i++) {
        const k = proto ? proto.key.call(storage, i) : storage.key(i);
        if (k !== null && k !== undefined) {
          const v = proto ? proto.getItem.call(storage, k) : storage.getItem(k);
          out[k] = String(v ?? '');
        }
      }
    } finally {
      if (frame) {
        try { frame.remove(); } catch (_) {}
      }
    }
    return out;
  }

  function openExistingIndexedDB(api, name) {
    return new Promise((resolve, reject) => {
      let created = false;
      let stopped = false;
      const request = api.open(name);
      request.onupgradeneeded = () => {
        created = true;
        try { request.transaction.abort(); } catch (_) {}
      };
      request.onsuccess = () => {
        if (stopped) {
          try { request.result.close(); } catch (_) {}
          return;
        }
        resolve(request.result);
      };
      request.onerror = () => (created ? resolve(null) : reject(request.error || new Error(`${name}: IndexedDB 열기 실패`)));
      request.onblocked = () => {
        stopped = true;
        reject(new Error(`${name}: 다른 창이 데이터베이스를 사용하고 있습니다.`));
      };
    });
  }

  async function readSingleIndexedDB(api, actualName, exportName) {
    const db = await openExistingIndexedDB(api, actualName);
    if (!db) return null;
    try {
      const storeNames = Array.from(db.objectStoreNames || []);
      const stores = [];
      if (storeNames.length > 0) {
        const tx = db.transaction(storeNames, 'readonly');
        const rawStores = await new Promise((resolve, reject) => {
          const collected = [];
          for (const storeName of storeNames) {
            const store = tx.objectStore(storeName);
            const indexes = Array.from(store.indexNames || []).map(idxName => {
              const idx = store.index(idxName);
              return {
                name: idx.name,
                keyPath: idx.keyPath,
                unique: !!idx.unique,
                multiEntry: !!idx.multiEntry,
              };
            });
            const entry = {
              name: store.name,
              keyPath: store.keyPath ?? null,
              autoIncrement: !!store.autoIncrement,
              indexes,
              rawRecords: [],
            };
            collected.push(entry);
            const req = store.openCursor();
            req.onsuccess = event => {
              const cursor = (event && event.target && event.target.result) || req.result;
              if (cursor) {
                entry.rawRecords.push({
                  key: cursor.primaryKey !== undefined ? cursor.primaryKey : cursor.key,
                  value: cursor.value,
                });
                cursor.continue();
              }
            };
            req.onerror = () => reject(req.error || new Error(`${actualName}/${storeName}: 커서 실패`));
          }
          tx.oncomplete = () => resolve(collected);
          tx.onerror = tx.onabort = () => reject(tx.error || new Error(`${actualName}: 트랜잭션 실패`));
        });

        for (const s of rawStores) {
          const records = [];
          for (const rec of s.rawRecords) {
            records.push({
              key: await encodeValueAsync(rec.key),
              value: await encodeValueAsync(rec.value),
            });
          }
          stores.push({
            name: s.name,
            keyPath: s.keyPath,
            autoIncrement: s.autoIncrement,
            indexes: s.indexes,
            records,
          });
        }
      }
      return { name: exportName, version: db.version || 1, stores };
    } finally {
      try { db.close(); } catch (_) {}
    }
  }

  async function captureAllStorage(env = globalThis, options = {}) {
    const idbPrefix = options.idbPrefix || '';
    const skipWebStorage = !!options.skipWebStorage;
    let local = Object.create(null);
    let session = Object.create(null);
    if (!skipWebStorage) {
      try { local = readWebStorage(env.localStorage, env.document); } catch (_) {}
      try { session = readWebStorage(env.sessionStorage, env.document); } catch (_) {}
    }
    const indexedDB = [];
    const api = env.indexedDB;
    if (api) {
      const nameSet = new Set();
      if (typeof api.databases === 'function') {
        try {
          const list = await api.databases();
          for (const d of list || []) {
            if (d?.name) nameSet.add(d.name);
          }
        } catch (_) {}
      }
      const fallback = Array.isArray(options.fallbackDatabases) ? options.fallbackDatabases : [];
      for (const n of fallback) {
        nameSet.add(idbPrefix ? idbPrefix + n : n);
      }
      for (const actualName of nameSet) {
        if (idbPrefix && !actualName.startsWith(idbPrefix)) continue;
        const exportName = idbPrefix ? actualName.slice(idbPrefix.length) : actualName;
        if (!exportName) continue;
        try {
          const dumped = await readSingleIndexedDB(api, actualName, exportName);
          if (dumped) indexedDB.push(dumped);
        } catch (_) {}
      }
    }
    return {
      __nllBackupVersion: 2,
      exportedAt: Date.now(),
      source: options.source || 'browser',
      localStorage: local,
      sessionStorage: session,
      indexedDB,
    };
  }

  function validateStringMap(obj, label) {
    if (!obj || typeof obj !== 'object' || Array.isArray(obj)) {
      throw new Error(`${label} 항목 형식이 올바르지 않습니다.`);
    }
    const out = Object.create(null);
    for (const [k, v] of Object.entries(obj)) {
      if (typeof v !== 'string') {
        throw new Error(`${label} 값이 문자열이 아닙니다: ${k}`);
      }
      out[k] = v;
    }
    return out;
  }

  function parseBundle(input) {
    const parsed =
      typeof input === 'string'
        ? JSON.parse(input.replace(/^\uFEFF/, '').trim())
        : input;
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      throw new Error('올바른 백업 JSON 파일이 아닙니다.');
    }
    if (parsed.__nllBackupVersion !== 2) {
      throw new Error('NLL v2 전체 백업 파일(__nllBackupVersion: 2)만 지원합니다. 구형 v1 백업은 지원하지 않습니다.');
    }
    const localStorage = validateStringMap(parsed.localStorage || {}, 'localStorage');
    const sessionStorage = parsed.sessionStorage
      ? validateStringMap(parsed.sessionStorage, 'sessionStorage')
      : Object.create(null);
    const indexedDB = Array.isArray(parsed.indexedDB) ? parsed.indexedDB : [];
    return {
      version: 2,
      exportedAt: parsed.exportedAt || null,
      source: parsed.source || 'unknown',
      localStorage,
      sessionStorage,
      indexedDB,
    };
  }

  function resolveWmlMarkers(localEntries) {
    return {
      localStorage: validateStringMap(localEntries || {}, 'localStorage'),
      resolvedCount: 0,
      unresolvedMarkers: [],
    };
  }

  function deleteDatabaseAsync(api, name) {
    return new Promise((resolve, reject) => {
      const req = api.deleteDatabase(name);
      req.onsuccess = () => resolve();
      req.onerror = () => reject(req.error || new Error(`${name}: IndexedDB 삭제 실패`));
      req.onblocked = () => reject(new Error(`${name}: 다른 탭이나 창에서 DB를 사용 중이라 삭제할 수 없습니다.`));
    });
  }

  async function restoreIndexedDB(api, databases, options = {}) {
    if (!api || !Array.isArray(databases) || !databases.length) return { restoredDatabases: 0, restoredRecords: 0 };
    const prefix = options.idbPrefix || '';
    let restoredDatabases = 0;
    let restoredRecords = 0;

    for (const dbSpec of databases) {
      if (!dbSpec || typeof dbSpec.name !== 'string' || !dbSpec.name) continue;
      const targetName = prefix + dbSpec.name;
      await deleteDatabaseAsync(api, targetName);
      const version = Math.max(1, Number(dbSpec.version) || 1);
      const db = await new Promise((resolve, reject) => {
        const req = api.open(targetName, version);
        req.onupgradeneeded = () => {
          const opened = req.result;
          for (const storeSpec of dbSpec.stores || []) {
            if (opened.objectStoreNames.contains(storeSpec.name)) continue;
            const opts = {};
            if (storeSpec.keyPath !== null && storeSpec.keyPath !== undefined) opts.keyPath = storeSpec.keyPath;
            if (storeSpec.autoIncrement) opts.autoIncrement = true;
            const created = opened.createObjectStore(storeSpec.name, opts);
            for (const idx of storeSpec.indexes || []) {
              created.createIndex(idx.name, idx.keyPath, {
                unique: !!idx.unique,
                multiEntry: !!idx.multiEntry,
              });
            }
          }
        };
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => reject(req.error || new Error(`${targetName}: 복원 열기 실패`));
        req.onblocked = () => reject(new Error(`${targetName}: 다른 창이 사용 중이라 복원할 수 없습니다.`));
      });
      try {
        const storeNames = (dbSpec.stores || []).map(s => s.name).filter(n => db.objectStoreNames.contains(n));
        if (storeNames.length > 0) {
          await new Promise((resolve, reject) => {
            const tx = db.transaction(storeNames, 'readwrite');
            for (const storeSpec of dbSpec.stores || []) {
              if (!db.objectStoreNames.contains(storeSpec.name)) continue;
              const store = tx.objectStore(storeSpec.name);
              const hasKeyPath = store.keyPath !== null && store.keyPath !== undefined;
              for (const rec of storeSpec.records || []) {
                const val = decodeValue(rec.value);
                const key = decodeValue(rec.key);
                if (hasKeyPath) store.put(val);
                else store.put(val, key);
                restoredRecords++;
              }
            }
            tx.oncomplete = () => resolve();
            tx.onerror = tx.onabort = () => reject(tx.error || new Error(`${targetName}: 레코드 복원 실패`));
          });
        }
        restoredDatabases++;
      } finally {
        try { db.close(); } catch (_) {}
      }
    }
    return { restoredDatabases, restoredRecords };
  }

  async function clearIndexedDBByPrefix(api, prefix) {
    if (!api || !prefix) return 0;
    let deleted = 0;
    if (typeof api.databases === 'function') {
      const list = await api.databases();
      for (const item of list || []) {
        if (item?.name && item.name.startsWith(prefix)) {
          await deleteDatabaseAsync(api, item.name);
          deleted++;
        }
      }
    }
    return deleted;
  }

  async function duplicateIndexedDBPrefix(api, srcPrefix, dstPrefix) {
    if (!api || !srcPrefix || !dstPrefix || srcPrefix === dstPrefix) {
      return { restoredDatabases: 0, restoredRecords: 0 };
    }
    const captured = await captureAllStorage(
      { indexedDB: api },
      { idbPrefix: srcPrefix, skipWebStorage: true }
    );
    if (!captured.indexedDB?.length) return { restoredDatabases: 0, restoredRecords: 0 };
    return restoreIndexedDB(api, captured.indexedDB, { idbPrefix: dstPrefix });
  }

  function createScopedIndexedDB(nativeIdb, prefix, idbDatabaseProto) {
    if (!nativeIdb || !prefix) return nativeIdb;
    if (idbDatabaseProto && !idbDatabaseProto.__nllScopedPatched) {
      try {
        const desc = Object.getOwnPropertyDescriptor(idbDatabaseProto, 'name');
        if (desc && typeof desc.get === 'function') {
          const origGet = desc.get;
          Object.defineProperty(idbDatabaseProto, 'name', {
            configurable: true,
            enumerable: desc.enumerable,
            get() {
              const raw = String(origGet.call(this) || '');
              return raw.startsWith(prefix) ? raw.slice(prefix.length) : raw;
            },
          });
          Object.defineProperty(idbDatabaseProto, '__nllScopedPatched', { value: true });
        }
      } catch (_) {}
    }

    return {
      open(name, version) {
        const scopedName = prefix + String(name);
        return version === undefined ? nativeIdb.open(scopedName) : nativeIdb.open(scopedName, version);
      },
      deleteDatabase(name) {
        return nativeIdb.deleteDatabase(prefix + String(name));
      },
      async databases() {
        if (typeof nativeIdb.databases !== 'function') return [];
        const all = await nativeIdb.databases();
        return (all || [])
          .filter(d => d && typeof d.name === 'string' && d.name.startsWith(prefix))
          .map(d => ({ ...d, name: d.name.slice(prefix.length) }));
      },
      cmp(first, second) {
        return nativeIdb.cmp(first, second);
      },
    };
  }

  function consoleFullExportCommand() {
    // Self-contained async script for pasting into browser DevTools Console on the game tab.
    return `(async()=>{const enc=async v=>{if(v===undefined)return{__nllType:'Undefined'};if(v===null||typeof v==='boolean'||typeof v==='string')return v;if(typeof v==='number'){if(Number.isNaN(v))return{__nllType:'Number',value:'NaN'};if(v===Infinity)return{__nllType:'Number',value:'Infinity'};if(v===-Infinity)return{__nllType:'Number',value:'-Infinity'};return v;}if(typeof v==='bigint')return{__nllType:'BigInt',value:v.toString()};if(v instanceof Date)return{__nllType:'Date',value:Number.isNaN(v.getTime())?null:v.toISOString()};if(v instanceof RegExp)return{__nllType:'RegExp',source:v.source,flags:v.flags};const b64=u=>{let s='';for(let i=0;i<u.length;i+=32768)s+=String.fromCharCode(...u.subarray(i,i+32768));return btoa(s);};if(typeof Blob!=='undefined'&&v instanceof Blob)return{__nllType:'Blob',mime:v.type||'',base64:b64(new Uint8Array(await v.arrayBuffer()))};if(v instanceof ArrayBuffer)return{__nllType:'ArrayBuffer',base64:b64(new Uint8Array(v))};if(ArrayBuffer.isView(v))return{__nllType:'TypedArray',ctor:v.constructor?.name||'Uint8Array',base64:b64(new Uint8Array(v.buffer,v.byteOffset,v.byteLength))};if(v instanceof Map){const e=[];for(const[k,val]of v)e.push([await enc(k),await enc(val)]);return{__nllType:'Map',entries:e};}if(v instanceof Set){const items=[];for(const x of v)items.push(await enc(x));return{__nllType:'Set',items};}if(Array.isArray(v)){const a=[];for(const x of v)a.push(await enc(x));return a;}if(typeof v==='object'){const ks=Object.keys(v);if(Object.prototype.hasOwnProperty.call(v,'__nllType')){const e=[];for(const k of ks)e.push([k,await enc(v[k])]);return{__nllType:'Object',entries:e};}const o={};for(const k of ks)o[k]=await enc(v[k]);return o;}return String(v);};const dumpStore=s=>{const o={};let p=null,f=null;try{f=document.createElement('iframe');f.hidden=true;document.body.appendChild(f);p=f.contentWindow?.Storage?.prototype||null;}catch(_){}try{const g=p&&Object.getOwnPropertyDescriptor(p,'length')?.get;const n=typeof g==='function'?g.call(s):(p=null,s.length);for(let i=0;i<n;i++){const k=p?p.key.call(s,i):s.key(i);if(k!==null)o[k]=String((p?p.getItem.call(s,k):s.getItem(k))??'');}}catch(_){for(let i=0;i<s.length;i++){const k=s.key(i);if(k!==null)o[k]=String(s.getItem(k)??'');}}finally{if(f)try{f.remove();}catch(_){}}return o;};const idbs=[];if(typeof indexedDB!=='undefined'&&typeof indexedDB.databases==='function'){const names=new Set();try{for(const d of await indexedDB.databases())if(d?.name)names.add(d.name);}catch(_){}for(const name of names){try{const db=await new Promise((res,rej)=>{let cr=false;const r=indexedDB.open(name);r.onupgradeneeded=()=>{cr=true;try{r.transaction.abort();}catch(_){}};r.onsuccess=()=>res(r.result);r.onerror=()=>cr?res(null):rej(r.error);});if(!db)continue;const sNames=Array.from(db.objectStoreNames||[]);const stores=[];if(sNames.length){const tx=db.transaction(sNames,'readonly');const raw=await new Promise((res,rej)=>{const list=[];for(const sn of sNames){const st=tx.objectStore(sn);const idx=Array.from(st.indexNames||[]).map(n=>{const x=st.index(n);return{name:x.name,keyPath:x.keyPath,unique:!!x.unique,multiEntry:!!x.multiEntry};});const item={name:st.name,keyPath:st.keyPath??null,autoIncrement:!!st.autoIncrement,indexes:idx,raw:[]};list.push(item);const cr=st.openCursor();cr.onsuccess=e=>{const c=e.target.result;if(c){item.raw.push({key:c.primaryKey,value:c.value});c.continue();}};}tx.oncomplete=()=>res(list);tx.onerror=tx.onabort=()=>rej(tx.error);});for(const s of raw){const records=[];for(const rec of s.raw)records.push({key:await enc(rec.key),value:await enc(rec.value)});stores.push({name:s.name,keyPath:s.keyPath,autoIncrement:s.autoIncrement,indexes:s.indexes,records});}}db.close();idbs.push({name,version:db.version||1,stores});}catch(_){}}}const bundle={__nllBackupVersion:2,exportedAt:Date.now(),source:'console',localStorage:dumpStore(localStorage),sessionStorage:dumpStore(sessionStorage),indexedDB:idbs};const a=document.createElement('a');a.href=URL.createObjectURL(new Blob([JSON.stringify(bundle)],{type:'application/json'}));a.download='nll-full-backup.json';a.click();console.log('NLL backup downloaded:',Object.keys(bundle.localStorage).length,'localStorage,',Object.keys(bundle.sessionStorage).length,'sessionStorage,',idbs.length,'IndexedDB');})()`;
  }

  return {
    WML_MARKERS,
    encodeValueAsync,
    decodeValue,
    captureAllStorage,
    parseBundle,
    resolveWmlMarkers,
    restoreIndexedDB,
    clearIndexedDBByPrefix,
    duplicateIndexedDBPrefix,
    createScopedIndexedDB,
    consoleFullExportCommand,
  };
});
