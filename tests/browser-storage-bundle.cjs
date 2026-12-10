const assert = require('node:assert/strict');
const vm = require('node:vm');
const bundle = require('../browser-storage-bundle.js');

async function run() {
  // 1. 무손실 값 인코딩/디코딩 (TypedArray, Map, Set, Date, BigInt, NaN, undefined, __nllType 충돌)
  const sample = {
    undef: undefined,
    nan: NaN,
    inf: Infinity,
    ninf: -Infinity,
    big: 90071992547409931234n,
    date: new Date('2026-12-09T00:00:00.000Z'),
    regex: /save-(slot-\d+)/gi,
    map: new Map([['k', { nested: new Uint8Array([1, 2, 3, 255]) }]]),
    set: new Set(['a', 42]),
    buf: new Uint16Array([10, 200, 5000]).buffer,
    collision: { __nllType: 'user-field', ok: true },
  };
  const encoded = await bundle.encodeValueAsync(sample);
  const decoded = bundle.decodeValue(JSON.parse(JSON.stringify(encoded)));
  assert.equal(decoded.undef, undefined);
  assert.ok(Number.isNaN(decoded.nan));
  assert.equal(decoded.inf, Infinity);
  assert.equal(decoded.ninf, -Infinity);
  assert.equal(decoded.big, 90071992547409931234n);
  assert.equal(decoded.date.toISOString(), '2026-12-09T00:00:00.000Z');
  assert.equal(decoded.regex.source, 'save-(slot-\\d+)');
  assert.deepEqual([...decoded.map.get('k').nested], [1, 2, 3, 255]);
  assert.ok(decoded.set.has('a') && decoded.set.has(42));
  assert.deepEqual([...new Uint16Array(decoded.buf)], [10, 200, 5000]);
  assert.deepEqual(decoded.collision, { __nllType: 'user-field', ok: true });

  // 2. WML 참조 표식 감지 비활성화 확인 (원본 키·값 그대로 통과)
  const idbDatabases = [
    {
      name: 'game-db',
      version: 1,
      stores: [
        {
          name: 'saves',
          keyPath: null,
          autoIncrement: false,
          indexes: [],
          records: [
            { key: 'slot-1', value: '{"state":{"day":14}}' },
          ],
        },
      ],
    },
  ];
  const resolved = bundle.resolveWmlMarkers(
    {
      'save-auto-d14': '\u0002wml-saves1',
      settings: '{"lang":"ko"}',
    },
    idbDatabases
  );
  assert.equal(resolved.resolvedCount, 0);
  assert.equal(resolved.unresolvedMarkers.length, 0);
  assert.equal(resolved.localStorage['save-auto-d14'], '\u0002wml-saves1');
  assert.equal(resolved.localStorage.settings, '{"lang":"ko"}');

  // 3. v2 번들 전용 파싱 및 구형 v1 백업 거부 확인
  const parsedV2 = bundle.parseBundle(
    JSON.stringify({
      __nllBackupVersion: 2,
      localStorage: { a: '1' },
      sessionStorage: { s: '2' },
      indexedDB: idbDatabases,
    })
  );
  assert.equal(parsedV2.version, 2);
  assert.equal(parsedV2.localStorage.a, '1');
  assert.equal(parsedV2.sessionStorage.s, '2');
  assert.equal(parsedV2.indexedDB.length, 1);

  assert.throws(
    () => bundle.parseBundle(JSON.stringify({ data: { k: 'v' } })),
    /v2|지원하지 않습니다/
  );
  assert.throws(
    () => bundle.parseBundle(JSON.stringify({ k: 'v' })),
    /v2|지원하지 않습니다/
  );

  // 4. 게임별 IndexedDB 네임스페이스 격리 래퍼 테스트
  const storedNames = [];
  const fakeNativeIdb = {
    open(name) {
      storedNames.push(['open', name]);
      return { name };
    },
    deleteDatabase(name) {
      storedNames.push(['delete', name]);
      return { name };
    },
    async databases() {
      return [{ name: 'nll__g_111__saveDB', version: 1 }, { name: 'nll__g_222__saveDB', version: 1 }, { name: 'other', version: 1 }];
    },
    cmp(a, b) {
      return a < b ? -1 : a > b ? 1 : 0;
    },
  };
  const scoped1 = bundle.createScopedIndexedDB(fakeNativeIdb, 'nll__g_111__');
  scoped1.open('game-db');
  scoped1.deleteDatabase('old-db');
  assert.deepEqual(storedNames, [['open', 'nll__g_111__game-db'], ['delete', 'nll__g_111__old-db']]);
  assert.deepEqual(await scoped1.databases(), [{ name: 'saveDB', version: 1 }]);

  // 5. 콘솔 전체 백업 명령어 문법 검증
  const cmd = bundle.consoleFullExportCommand();
  new vm.Script(cmd);
  assert.ok(cmd.includes('__nllBackupVersion:2'));
  assert.ok(cmd.includes('sessionStorage'));
  assert.ok(cmd.includes('indexedDB'));

  // 6. Storage.prototype.length Illegal invocation 방지 + databases() 빈 배열/실패 시 폴백 IDB 캡처 + 단일 openCursor 검증
  class StrictStorage {
    constructor(entries) { this._m = new Map(Object.entries(entries)); }
    get length() {
      if (!(this instanceof StrictStorage)) throw new TypeError('Illegal invocation');
      return this._m.size;
    }
    key(i) { return [...this._m.keys()][i] ?? null; }
    getItem(k) { return this._m.has(k) ? this._m.get(k) : null; }
  }
  const strictDoc = {
    body: { appendChild() {} },
    createElement() {
      return { hidden: false, remove() {}, contentWindow: { Storage: { prototype: StrictStorage.prototype } } };
    },
  };
  let cursorCalls = 0;
  const fakeIdb = {
    async databases() { return [{ name: 'game-db' }]; },
    open(name) {
      const req = {};
      queueMicrotask(() => {
        if (name !== 'game-db') {
          req.transaction = { abort() {} };
          req.onupgradeneeded?.();
          req.onerror?.();
          return;
        }
        req.result = {
          version: 1,
          objectStoreNames: ['saves'],
          close() {},
          transaction() {
            const tx = {
              objectStore() {
                return {
                  name: 'saves',
                  keyPath: null,
                  autoIncrement: false,
                  indexNames: [],
                  openCursor() {
                    cursorCalls++;
                    const cr = {};
                    let sent = false;
                    queueMicrotask(() => {
                      if (!sent) {
                        sent = true;
                        cr.onsuccess?.({
                          target: {
                            result: {
                              primaryKey: 'save-auto-d14',
                              value: '{"state":{"day":14}}',
                              continue() { queueMicrotask(() => { cr.onsuccess?.({ target: { result: null } }); tx.oncomplete?.(); }); },
                            },
                          },
                        });
                      }
                    });
                    return cr;
                  },
                };
              },
            };
            return tx;
          },
        };
        req.onsuccess?.();
      });
      return req;
    },
  };
  const captured = await bundle.captureAllStorage({
    document: strictDoc,
    localStorage: new StrictStorage({ 'slot-1': 'save-data' }),
    sessionStorage: new StrictStorage({ sess: 'ok' }),
    indexedDB: fakeIdb,
  });
  assert.equal(cursorCalls, 1, 'openCursor must be called once per store');
  assert.equal(captured.localStorage['slot-1'], 'save-data');
  assert.equal(captured.sessionStorage.sess, 'ok');
  assert.equal(captured.indexedDB.length, 1);
  assert.equal(captured.indexedDB[0].name, 'game-db');

  // 7. duplicateIndexedDBPrefix clones scoped DBs into destination prefix
  const openedTargets = [];
  const cloneFakeIdb = {
    async databases() {
      return [{ name: 'nll__src__wml-saves' }, { name: 'nll__other__wml-saves' }];
    },
    deleteDatabase() {
      const req = {};
      queueMicrotask(() => req.onsuccess?.());
      return req;
    },
    open(name, version) {
      openedTargets.push(name);
      const req = {};
      queueMicrotask(() => {
        if (name === 'nll__src__wml-saves') {
          req.result = {
            version: 1,
            objectStoreNames: ['saves'],
            close() {},
            transaction() {
              const tx = {
                objectStore() {
                  return {
                    name: 'saves',
                    keyPath: null,
                    autoIncrement: false,
                    indexNames: [],
                    openCursor() {
                      const cr = {};
                      let done = false;
                      queueMicrotask(() => {
                        if (!done) {
                          done = true;
                          cr.onsuccess?.({
                            target: {
                              result: {
                                primaryKey: 'k1',
                                value: 'v1',
                                continue() {
                                  queueMicrotask(() => {
                                    cr.onsuccess?.({ target: { result: null } });
                                    tx.oncomplete?.();
                                  });
                                },
                              },
                            },
                          });
                        }
                      });
                      return cr;
                    },
                  };
                },
              };
              return tx;
            },
          };
          req.onsuccess?.();
          return;
        }
        const putItems = [];
        const createdStores = new Set();
        req.result = {
          version: version || 1,
          objectStoreNames: { contains: sName => createdStores.has(sName) },
          createObjectStore(sName) {
            createdStores.add(sName);
            return { createIndex() {} };
          },
          close() {},
          transaction() {
            const tx = {
              objectStore() {
                return {
                  put(val, key) {
                    putItems.push([key, val]);
                    queueMicrotask(() => tx.oncomplete?.());
                  },
                };
              },
            };
            return tx;
          },
        };
        req.onupgradeneeded?.();
        req.onsuccess?.();
      });
      return req;
    },
  };
  const dupRes = await bundle.duplicateIndexedDBPrefix(cloneFakeIdb, 'nll__src__', 'nll__dst__');
  assert.equal(dupRes.restoredDatabases, 1);
  assert.equal(dupRes.restoredRecords, 1);
  assert.ok(openedTargets.includes('nll__dst__wml-saves'));

  console.log('PASS browser-storage-bundle: lossless codec, WML marker resolution, v2/v1 parsing, scoped IDB, duplicate prefix, console script, strict Storage & IDB fallback');
}

run().catch(err => {
  console.error(err);
  process.exitCode = 1;
});
