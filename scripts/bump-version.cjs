'use strict';

const fs = require('node:fs');
const path = require('node:path');

const raw = (process.argv[2] || '').trim().replace(/^v/, '');
const SEMVER_RE = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;
if (!SEMVER_RE.test(raw)) {
  console.error('사용법: node scripts/bump-version.cjs <X.Y.Z>');
  process.exit(1);
}

const root = path.resolve(__dirname, '..');

const pkgPath = path.join(root, 'package.json');
const pkg = JSON.parse(fs.readFileSync(pkgPath, 'utf8'));
pkg.version = raw;
fs.writeFileSync(pkgPath, JSON.stringify(pkg, null, 2) + '\n', 'utf8');

const pkgLockPath = path.join(root, 'package-lock.json');
if (fs.existsSync(pkgLockPath)) {
  const pkgLock = JSON.parse(fs.readFileSync(pkgLockPath, 'utf8'));
  if (pkg.name) pkgLock.name = pkg.name;
  pkgLock.version = raw;
  if (pkgLock.packages && pkgLock.packages['']) {
    if (pkg.name) pkgLock.packages[''].name = pkg.name;
    pkgLock.packages[''].version = raw;
  }
  fs.writeFileSync(pkgLockPath, JSON.stringify(pkgLock, null, 2) + '\n', 'utf8');
}

const tauriConfPath = path.join(root, 'src-tauri', 'tauri.conf.json');
const tauriConf = JSON.parse(fs.readFileSync(tauriConfPath, 'utf8'));
tauriConf.version = raw;
fs.writeFileSync(tauriConfPath, JSON.stringify(tauriConf, null, 2) + '\n', 'utf8');

const cargoPath = path.join(root, 'src-tauri', 'Cargo.toml');
const cargoRaw = fs.readFileSync(cargoPath, 'utf8');
const cargoNext = cargoRaw.replace(/^(version\s*=\s*")[^"]+(")/m, `$1${raw}$2`);
if (cargoNext === cargoRaw && !cargoRaw.includes(`version = "${raw}"`)) {
  throw new Error('src-tauri/Cargo.toml에서 version 항목을 찾지 못했습니다.');
}
fs.writeFileSync(cargoPath, cargoNext, 'utf8');

const lockPath = path.join(root, 'src-tauri', 'Cargo.lock');
if (fs.existsSync(lockPath)) {
  const lockRaw = fs.readFileSync(lockPath, 'utf8');
  const lockNext = lockRaw.replace(
    /(name\s*=\s*"nll-launcher"\r?\nversion\s*=\s*")[^"]+(")/,
    `$1${raw}$2`
  );
  fs.writeFileSync(lockPath, lockNext, 'utf8');
}

console.log(`버전을 ${raw}로 동기화했습니다: package.json, package-lock.json, src-tauri/tauri.conf.json, src-tauri/Cargo.toml, src-tauri/Cargo.lock`);
