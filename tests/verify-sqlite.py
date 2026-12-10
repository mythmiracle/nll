import hashlib, json, pathlib, sqlite3, sys, zlib
path = pathlib.Path(sys.argv[1]).resolve()
connection = sqlite3.connect(path.as_uri() + '?mode=ro', uri=True)
if '--rust' in sys.argv:
    commit = None
    for (raw,) in connection.execute('SELECT c.metadata FROM prototype_heads h JOIN prototype_commits c ON c.id=h.id'):
        current = json.loads(raw)
        if current['request']['mode'] == 'chunks' and current['request']['key'] == 'save-main':
            commit = current
            break
    assert commit is not None
    root = commit['request']['manifest']['root']
else:
    active = connection.execute("SELECT meta_value FROM storage_meta WHERE meta_key='chunk_active'").fetchone()[0]
    commit = json.loads(connection.execute('SELECT metadata FROM chunk_saves WHERE id=?',(active,)).fetchone()[0])
    root = commit['hashes']['save-main']
manifest = json.loads(connection.execute('SELECT manifest FROM chunk_values WHERE root=?',(root,)).fetchone()[0])
cols = {row[1] for row in connection.execute('PRAGMA table_info(chunk_blobs)')}
has_codec = 'codec' in cols
value = bytearray()
for part in manifest['chunks']:
    if has_codec:
        row = connection.execute('SELECT data, codec FROM chunk_blobs WHERE hash=?',(part['hash'],)).fetchone()
        assert row is not None
        blob, codec = row[0], row[1]
        if codec == 1:
            blob = zlib.decompress(blob)
        else:
            assert codec == 0
    else:
        blob = connection.execute('SELECT data FROM chunk_blobs WHERE hash=?',(part['hash'],)).fetchone()[0]
    assert len(blob) == part['bytes'] and hashlib.sha256(blob).hexdigest() == part['hash']
    value.extend(blob)
assert len(value) == manifest['bytes'] and hashlib.sha256(value).hexdigest() == sys.argv[2]
connection.close()
print(json.dumps({'reopened':True,'exactHashVerified':True,'bytes':len(value)}))
