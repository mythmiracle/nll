const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '..');
const web = path.join(root, 'tauri-web');
const vendor = path.join(web, 'vendor');
const fontsDir = path.join(vendor, 'fonts');

fs.mkdirSync(vendor, { recursive: true });
fs.mkdirSync(fontsDir, { recursive: true });

for (const [source, name] of [
  ['storage-chunks.js', 'codec.js'],
  ['storage-chunk-worker.js', 'worker.js'],
  ['storage-game-compat.js', 'game-compat.js'],
  ['tauri-web/storage-session.js', 'storage-session.js'],
  ['tauri-web/tauri-storage-backend.js', 'tauri-storage-backend.js'],
  ['browser-storage-restore.js', 'browser-storage-restore.js'],
  ['browser-storage-bundle.js', 'storage-bundle.js'],
]) {
  fs.copyFileSync(path.join(root, source), path.join(vendor, name));
}

// Copy bundled Linear fonts (Pretendard Variable + JetBrains Mono Variable)
fs.copyFileSync(
  path.join(root, 'node_modules/pretendard/dist/web/variable/woff2/PretendardVariable.woff2'),
  path.join(fontsDir, 'PretendardVariable.woff2')
);
fs.copyFileSync(
  path.join(root, 'node_modules/@fontsource-variable/jetbrains-mono/files/jetbrains-mono-latin-wght-normal.woff2'),
  path.join(fontsDir, 'JetBrainsMonoVariable.woff2')
);

// Copy NLL icon asset and generate Windows .ico from 256x256 PNG
const iconPngPath = path.join(web, 'assets/nll-icon.png');
fs.copyFileSync(iconPngPath, path.join(vendor, 'nll-icon.png'));
const png = fs.readFileSync(iconPngPath);
const icon = Buffer.alloc(22);
icon.writeUInt16LE(1, 2);
icon.writeUInt16LE(1, 4);
icon[6] = png.readUInt32BE(16) % 256;
icon[7] = png.readUInt32BE(20) % 256;
icon.writeUInt16LE(1, 10);
icon.writeUInt16LE(png[24], 12);
icon.writeUInt32LE(png.length, 14);
icon.writeUInt32LE(22, 18);
fs.mkdirSync(path.join(root, 'src-tauri/icons'), { recursive: true });
fs.writeFileSync(path.join(root, 'src-tauri/icons/icon.ico'), Buffer.concat([icon, png]));
