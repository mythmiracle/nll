const fs = require('node:fs');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

const deployRoot = path.resolve(__dirname, '..');
const manifestPath = path.join(deployRoot, 'crates/chunk-wasm/Cargo.toml');
const wasmPath = path.join(
  deployRoot,
  'crates/chunk-wasm/target/wasm32-unknown-unknown/release/chunk_wasm.wasm'
);
const codecPath = path.join(deployRoot, 'storage-chunks.js');

execFileSync(
  'cargo',
  [
    '+stable-x86_64-pc-windows-msvc',
    'build',
    '--release',
    '--target',
    'wasm32-unknown-unknown',
    '--manifest-path',
    manifestPath,
  ],
  { cwd: deployRoot, stdio: 'inherit', windowsHide: true }
);

const wasmBytes = fs.readFileSync(wasmPath);
if (wasmBytes.length >= 4096) {
  throw new Error(`chunk_wasm.wasm is ${wasmBytes.length} bytes (expected < 4096 bytes)`);
}

const b64 = wasmBytes.toString('base64');
const codec = fs.readFileSync(codecPath, 'utf8');
const pattern = /const CHUNK_WASM_BASE64 = '[^']*';/;
if (!pattern.test(codec)) {
  throw new Error('Could not find CHUNK_WASM_BASE64 marker in storage-chunks.js');
}
const updated = codec.replace(pattern, `const CHUNK_WASM_BASE64 = '${b64}';`);
fs.writeFileSync(codecPath, updated);
console.log(`Built chunk_wasm.wasm (${wasmBytes.length} bytes) and updated storage-chunks.js`);
