import hashlib,json,pathlib,sqlite3,sys
folder=pathlib.Path(sys.argv[1]);meta=json.loads((folder/'legacy-meta.json').read_text(encoding='utf-8'));data=(folder/'payload.json').read_bytes()
db=sqlite3.connect(folder/'legacy.sqlite')
db.executescript('CREATE TABLE storage_meta(meta_key TEXT PRIMARY KEY,meta_value TEXT);CREATE TABLE chunk_saves(id TEXT PRIMARY KEY,metadata TEXT);CREATE TABLE chunk_values(root TEXT PRIMARY KEY,manifest TEXT);CREATE TABLE chunk_blobs(hash TEXT PRIMARY KEY,data BLOB);')
m=meta['manifest'];offset=0
for part in m['chunks']:
    value=data[offset:offset+part['bytes']];offset+=part['bytes'];assert hashlib.sha256(value).hexdigest()==part['hash'];db.execute('INSERT OR IGNORE INTO chunk_blobs VALUES(?,?)',(part['hash'],value))
assert offset==len(data)
db.execute('INSERT INTO chunk_values VALUES(?,?)',(m['root'],json.dumps(m)))
db.execute('INSERT INTO chunk_saves VALUES(?,?)',(meta['commit']['id'],json.dumps(meta['commit'])))
db.execute("INSERT INTO storage_meta VALUES('chunk_active',?)",(meta['commit']['id'],));db.commit();db.close()
