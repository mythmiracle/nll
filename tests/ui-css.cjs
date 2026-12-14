'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const WEB_DIR = path.join(__dirname, '..', 'tauri-web');
const CSS_SRC = fs.readFileSync(path.join(WEB_DIR, 'app.css'), 'utf8');
const HTML_SRC = fs.readFileSync(path.join(WEB_DIR, 'launcher.html'), 'utf8');
const JS_SRC = fs.readFileSync(path.join(WEB_DIR, 'app.js'), 'utf8');

test('Android system bars follow the theme and game independently of back interception', () => {
  const sync = JS_SRC.match(/  function syncAndroidUi\(\) \{[\s\S]*?\n  \}/)[0];
  const calls = [];
  const bridge = { frame: null };
  const dataset = { theme: 'dark' };
  const run = new Function('bridge', 'document', 'invoke', `
    let lastAndroidUi = null;
    const isAndroid = () => true, ALL_MODAL_IDS = [], window = { innerWidth: 800 };
    const $ = id => id === 'modal-guide' ? { classList: { contains: () => false } } : null;
    ${sync}
    return syncAndroidUi;
  `)(bridge, { documentElement: { dataset } }, async (name, state) => calls.push([name, state]));
  run();
  dataset.theme = 'light';
  run();
  bridge.frame = {};
  run();
  run();
  bridge.frame = null;
  run();
  assert.deepEqual(calls, ['dark', 'light', 'game', 'light'].map(barStyle =>
    ['app_set_android_ui', { enabled: true, barStyle }]
  ));
});

test('Android update waits for permission, blocks repeat clicks and allows retry after denial', async () => {
  const install = JS_SRC.match(/  async function installPendingUpdate\(\) \{[\s\S]*?\n  \}/)[0];
  const elements = new Map();
  const $ = id => {
    if (!elements.has(id)) {
      const classList = new Set();
      classList.remove = classList.delete;
      elements.set(id, { style: {}, classList });
    }
    return elements.get(id);
  };
  const calls = [];
  const run = new Function('$', 'invoke', `
    const pendingUpdateManifest = {}, bridge = { flushAll: async () => {} };
    const isAndroid = () => true, toast = () => {};
    let updateApplying = false;
    ${install}
    return installPendingUpdate;
  `)($, () => new Promise(resolve => calls.push(resolve)));
  const first = run();
  await run();
  assert.equal(calls.length, 1);
  assert.equal($('btn-update-install').disabled, true);
  assert.match($('update-progress-text').textContent, /설치 권한/);
  calls[0]({ androidInstaller: true, needsPermission: true, started: false });
  await first;
  assert.equal($('btn-update-install').disabled, false);
  assert.ok($('update-progress-wrap').classList.has('hidden'));
  assert.match($('update-error-box').textContent, /권한/);
  assert.equal($('btn-update-install').textContent, '다시 시도');
  const retry = run();
  await Promise.resolve();
  calls[1]({ androidInstaller: true, needsPermission: false, started: true });
  await retry;
  assert.equal(calls.length, 2);
  assert.ok($('update-error-box').classList.has('hidden'));
  assert.match($('update-progress-text').textContent, /설치 창/);
});

test('snapshot and profile names stay distinct from in-game saves', () => {
  for (const label of [
    '자동 스냅샷 (타임머신)', '지금 스냅샷', '아직 생성된 스냅샷이 없습니다.',
    '새 세이브 프로필 추가', '빈 세이브로 새 프로필 만들기', '현재 세이브를 복제해서 분기 만들기',
    '현재 세이브를 새 프로필에 복사합니다.', '프로필마다 세이브가 따로 저장됩니다.',
  ]) assert.ok(HTML_SRC.includes(label), label);
  assert.match(JS_SRC, /manual: '수동 스냅샷'/);
  assert.doesNotMatch(HTML_SRC, /HTML (?:\/ ZIP )?변경|하이브리드|세이브 기록/);
  assert.doesNotMatch(JS_SRC, /전체 백업 파일을 저장했습니다|하이브리드 서명/);
});

test('update details use the two verification keys outside the downloaded manifest', () => {
  const source = JS_SRC.match(/  function setVerificationKeys\(keys\) \{[\s\S]*?\n  \}/)[0];
  const elements = { 'update-ml-key': {}, 'update-rsa-key': {}, 'update-modal-badge': {} };
  const setKeys = new Function('$', 'closeVerification', source + '\nreturn setVerificationKeys;')(
    id => elements[id], () => {}
  );
  setKeys({ mlDsa87PublicKeyBase64: 'example-ml', rsa4096PublicKeyPem: 'example-rsa' });
  assert.equal(elements['update-ml-key'].value, 'example-ml');
  assert.equal(elements['update-rsa-key'].value, 'example-rsa');
  assert.equal(elements['update-modal-badge'].hidden, false);
  setKeys(null);
  assert.equal(elements['update-ml-key'].value, '');
  assert.equal(elements['update-rsa-key'].value, '');
  assert.equal(elements['update-modal-badge'].hidden, true);
  assert.match(JS_SRC, /setVerificationKeys\(res\.verificationKeys\)/);
  assert.match(HTML_SRC, /공식 배포본 확인됨/);
  assert.match(HTML_SRC, /ML-DSA-87 \+ RSA-4096-PSS 서명/);
});

test('update and backup failures give actionable summaries while keeping technical details separate', () => {
  const functions = ['readableError', 'updateErrorText'].map(name => {
    const start = JS_SRC.indexOf('  function ' + name + '(');
    return JS_SRC.slice(start, JS_SRC.indexOf('\n  }', start) + 4);
  });
  const [backup, update] = new Function(functions.join('\n') + '\nreturn [readableError, updateErrorText];')();
  assert.match(update('매니페스트 JSON 파싱 실패: unexpected token'), /업데이트 정보를 읽지/);
  assert.match(update('ML-DSA-87 양자내성 서명 검증에 실패했습니다.'), /공식 업데이트/);
  assert.match(update('다운로드된 파일의 SHA-256 무결성 검증에 실패했습니다.', true), /다운로드한 파일/);
  assert.match(update('다운로드된 파일 크기가 서명된 매니페스트 크기와 다릅니다.', true), /다운로드한 파일/);
  assert.match(backup('NLL v2 전체 백업 파일(__nllBackupVersion: 2)만 지원합니다.'), /다시 백업/);
  assert.match(backup('sessionStorage 값이 문자열이 아닙니다: slot'), /백업 데이터를 읽지/);
  assert.match(backup('지원하지 않는 백업 키: slot'), /백업 데이터를 읽지/);
  assert.equal(backup('먼저 게임을 선택해 주세요.'), '먼저 게임을 선택해 주세요.');
});

test('game guide is independent of launcher onboarding, can reopen and saves once', () => {
  const guide = {
    open: false,
    showModal() { this.open = true; },
    close() { this.open = false; },
  };
  const info = { config: { onboardingSeen: true } };
  const writes = [];
  let focused = false;
  const bridge = { frame: { focus() { focused = true; } } };
  const source = JS_SRC.slice(JS_SRC.indexOf('  function showGameGuide('), JS_SRC.indexOf('  function closeGameMenu('));
  const { show, dismiss } = new Function('$', 'info', 'bridge', 'invoke', `
    ${source}
    return { show: showGameGuide, dismiss: dismissGameGuide };
  `)(id => ({ 'game-guide': guide, 'game-guide-dismiss': { focus() {} } })[id],
    info, bridge, async (name, data) => writes.push([name, data]));
  show(true);
  assert.equal(guide.open, true);
  dismiss(false);
  assert.equal(focused, false);
  show(true);
  assert.equal(guide.open, false);
  show();
  assert.equal(guide.open, true);
  dismiss();
  assert.equal(focused, true);
  assert.deepEqual(writes, [['app_set_preferences', { inGameGuideSeen: true }]]);
  info.testing = true;
  info.config.inGameGuideSeen = false;
  show(true);
  assert.equal(guide.open, false);
});

function extractThemeBlock(css, theme) {
  const marker = `:root[data-theme="${theme}"]`;
  const start = css.indexOf(marker);
  assert.notEqual(start, -1, `${marker} block missing in app.css`);
  const braceOpen = css.indexOf('{', start);
  const braceClose = css.indexOf('}', braceOpen);
  assert.notEqual(braceClose, -1, `${marker} block unclosed`);
  return css.slice(braceOpen + 1, braceClose);
}

function collectDefinedVars(block) {
  const vars = new Set();
  for (const m of block.matchAll(/(--[a-zA-Z0-9-]+)\s*:/g)) {
    vars.add(m[1]);
  }
  return vars;
}

test('all CSS variables referenced in launcher UI are defined in both dark and light themes', () => {
  const darkVars = collectDefinedVars(extractThemeBlock(CSS_SRC, 'dark'));
  const lightVars = collectDefinedVars(extractThemeBlock(CSS_SRC, 'light'));
  const combined = HTML_SRC + '\n' + JS_SRC;
  const runtimeOnly = new Set(['--vol-pct']);

  const usedVars = new Set();
  for (const m of combined.matchAll(/var\((--[a-zA-Z0-9-]+)/g)) {
    if (!runtimeOnly.has(m[1])) usedVars.add(m[1]);
  }

  for (const name of usedVars) {
    assert(darkVars.has(name), `Missing CSS variable ${name} in dark theme`);
    assert(lightVars.has(name), `Missing CSS variable ${name} in light theme`);
  }
  assert(usedVars.has('--bg-panel'), 'Expected --bg-panel usage to be verified');
});

test('modal backdrop and modal card styles define opaque/explicit backgrounds', () => {
  const backdropMatch = CSS_SRC.match(/\.modal-backdrop\s*\{([^}]*)\}/);
  assert(backdropMatch, '.modal-backdrop rule missing in app.css');
  assert(/background\s*:/i.test(backdropMatch[1]), '.modal-backdrop must define background');

  const cardMatch = CSS_SRC.match(/\.modal-card\s*\{([^}]*)\}/);
  assert(cardMatch, '.modal-card rule missing in app.css');
  assert(/background\s*:/i.test(cardMatch[1]), '.modal-card must define background');

  for (const modalId of [
    'modal-duplicate-profile',
    'modal-note',
    'modal-app-settings',
    'modal-shortcut',
    'modal-update',
  ]) {
    assert(
      HTML_SRC.includes(`id="${modalId}"`),
      `Expected modal ${modalId} in launcher.html`
    );
  }
});
