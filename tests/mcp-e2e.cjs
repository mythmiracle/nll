'use strict';

const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
const net = require('node:net');
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');

const DEPLOY_DIR = path.resolve(__dirname, '..');
const BINARY = path.join(DEPLOY_DIR, 'dist-tauri', 'nll-launcher.exe');
const TEST_ROOT = path.join(DEPLOY_DIR, '.tmp', 'tauri-launcher');

function findFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const port = srv.address().port;
      srv.close(err => (err ? reject(err) : resolve(port)));
    });
  });
}

function postJson(port, token, sessionId, payload) {
  return new Promise((resolve, reject) => {
    const body = Buffer.from(JSON.stringify(payload), 'utf8');
    const headers = {
      'Content-Type': 'application/json',
      'Content-Length': body.length,
      Authorization: `Bearer ${token}`,
    };
    if (sessionId) headers['Mcp-Session-Id'] = sessionId;
    const req = http.request(
      { hostname: '127.0.0.1', port, path: '/mcp', method: 'POST', headers, timeout: 25000 },
      res => {
        const chunks = [];
        res.on('data', c => chunks.push(c));
        res.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8');
          const sid = res.headers['mcp-session-id'] || sessionId;
          let parsed = null;
          try {
            parsed = text ? JSON.parse(text) : null;
          } catch (_) {
            parsed = text;
          }
          resolve({ status: res.statusCode, sessionId: sid, body: parsed });
        });
      }
    );
    req.on('timeout', () => {
      req.destroy(new Error('HTTP timeout'));
    });
    req.on('error', reject);
    req.write(body);
    req.end();
  });
}

async function waitFor(fn, timeoutMs = 25000, intervalMs = 250) {
  const start = Date.now();
  let lastErr = null;
  while (Date.now() - start < timeoutMs) {
    try {
      const res = await fn();
      if (res) return res;
    } catch (e) {
      lastErr = e;
    }
    await new Promise(r => setTimeout(r, intervalMs));
  }
  throw lastErr || new Error(`Timed out after ${timeoutMs}ms`);
}

function runStdioTest(scratchDir, hubPort) {
  return new Promise((resolve, reject) => {
    const child = spawn(
      BINARY,
      ['--mcp-stdio', '--test-data', scratchDir, '--port', String(hubPort)],
      { stdio: ['pipe', 'pipe', 'pipe'] }
    );
    const lines = [];
    let buf = '';
    child.stdout.on('data', chunk => {
      buf += chunk.toString('utf8');
      let idx;
      while ((idx = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, idx).trim();
        buf = buf.slice(idx + 1);
        if (line) lines.push(JSON.parse(line));
      }
    });
    let stderr = '';
    child.stderr.on('data', c => {
      stderr += c.toString('utf8');
    });
    child.on('error', reject);
    child.on('exit', code => {
      if (code !== 0) {
        return reject(new Error(`stdio bridge exited with ${code}: ${stderr}`));
      }
      resolve(lines);
    });

    child.stdin.write(
      JSON.stringify({ jsonrpc: '2.0', id: 101, method: 'initialize', params: {} }) + '\n'
    );
    child.stdin.write(
      JSON.stringify({ jsonrpc: '2.0', id: 102, method: 'tools/list', params: {} }) + '\n'
    );
    child.stdin.write(
      JSON.stringify({
        jsonrpc: '2.0',
        id: 103,
        method: 'tools/call',
        params: { name: 'mcp_list_instances', arguments: {} },
      }) + '\n'
    );
    setTimeout(() => child.stdin.end(), 1500);
  });
}

async function main() {
  assert.ok(fs.existsSync(BINARY), `Missing release binary: ${BINARY}`);
  fs.mkdirSync(TEST_ROOT, { recursive: true });
  const scratch = fs.mkdtempSync(path.join(TEST_ROOT, 'mcp-e2e-'));
  const hubPort = await findFreePort();
  const token = 'e2e_mcp_token_0123456789abcdef0123456789abcdef0123456789abcdef';

  const gameA = path.join(scratch, 'alpha.html');
  const gameB = path.join(scratch, 'beta.html');

  fs.writeFileSync(
    gameA,
    `<!doctype html><html><head><title>Alpha Game</title></head><body>
      <div id="story">Day 1 in Alpha</div>
      <button id="btn-day" onclick="document.getElementById('story').textContent='Day 2 in Alpha';">Next Day</button>
      <input id="inp-hero" type="text" placeholder="Hero" />
      <canvas id="cv" width="400" height="200" style="display:block;width:400px;height:200px;background:#224466;"></canvas>
      <script>
        window.__canvasClicks = [];
        document.getElementById('cv').addEventListener('click', function(e) {
          window.__canvasClicks.push([e.clientX, e.clientY]);
          document.getElementById('story').textContent = 'Canvas Clicked (' + Math.round(e.clientX) + ',' + Math.round(e.clientY) + ')';
        });
      </script>
    </body></html>`
  );
  fs.writeFileSync(
    gameB,
    `<!doctype html><html><head><title>Beta Game</title></head><body>
      <div id="beta-log">Welcome to Beta</div>
      <button id="btn-beta" onclick="document.getElementById('beta-log').textContent='Beta Clicked';">Go Beta</button>
    </body></html>`
  );

  // Pre-seed launcher-config.json so both Hub & Worker inherit deterministic MCP test settings
  fs.writeFileSync(
    path.join(scratch, 'launcher-config.json'),
    JSON.stringify(
      {
        version: 2,
        advancedMode: true,
        onboardingSeen: true,
        mcp: {
          mode: 'always',
          port: hubPort,
          token,
          allowEval: false,
          allowStorageWrite: false,
          autoSnapshotOnControl: true,
        },
        games: [],
      },
      null,
      2
    )
  );

  const procs = [];
  const spawnLauncher = args => {
    const child = spawn(BINARY, args, { stdio: ['ignore', 'pipe', 'pipe'] });
    procs.push(child);
    return child;
  };

  try {
    // Launch Hub (Alpha)
    spawnLauncher(['--test-data', scratch, '--game', gameA, '--mcp']);

    let sessionId = null;
    await waitFor(async () => {
      const r = await postJson(hubPort, token, null, {
        jsonrpc: '2.0',
        id: 1,
        method: 'initialize',
        params: {},
      });
      if (r.status === 200 && r.body?.result?.protocolVersion) {
        sessionId = r.sessionId;
        return r;
      }
      return null;
    });

    const callTool = async (name, args = {}) => {
      const r = await postJson(hubPort, token, sessionId, {
        jsonrpc: '2.0',
        id: Math.floor(Math.random() * 1e9),
        method: 'tools/call',
        params: { name, arguments: args },
      });
      assert.equal(r.status, 200, `${name} HTTP status`);
      assert.ok(r.body?.result, `${name} JSON-RPC result: ${JSON.stringify(r.body)}`);
      return r.body.result;
    };

    const parseText = res => JSON.parse(res.content[0].text);

    // Wait for Hub webview bridge readiness
    await waitFor(async () => {
      const st = await callTool('launcher_status');
      if (!st.isError && parseText(st).webview?.activeTab) return st;
      return null;
    });

    // Launch Worker (Beta) sharing hub port
    spawnLauncher(['--test-data', scratch, '--game', gameB, '--mcp']);

    const instances = await waitFor(async () => {
      const res = parseText(await callTool('mcp_list_instances'));
      if ((res.instances || []).length >= 2) return res.instances;
      return null;
    });
    const instA = instances.find(i => (i.gameName || '').includes('alpha') || i.isHub);
    const instB = instances.find(i => !i.isHub && ((i.gameName || '').includes('beta') || i.instanceId !== instA?.instanceId));
    assert.ok(instA && instB, `Expected 2 instances (hub + worker): ${JSON.stringify(instances)}`);

    // Launch Game A through Hub
    const launchA = await callTool('launcher_launch_game', { target: instA.instanceId });
    assert.ok(!launchA.isError, JSON.stringify(launchA));

    const obsA1 = parseText(await callTool('game_observe', { target: instA.instanceId }));
    assert.match(obsA1.text, /Day 1 in Alpha/);
    const dayBtn = obsA1.elements.find(e => e.text.includes('Next Day'));
    assert.ok(dayBtn, 'Next Day ref should exist');

    // Click ref with observeAfter
    const clickA = parseText(
      await callTool('game_click', {
        target: instA.instanceId,
        ref: dayBtn.ref,
        observeAfter: true,
      })
    );
    assert.equal(clickA.clicked, true);
    assert.match(clickA.observe.text, /Day 2 in Alpha/);

    // Native WebView2 CapturePreview PNG screenshot check
    const shot = await callTool('game_screenshot', { target: instA.instanceId });
    assert.ok(!shot.isError, `Screenshot failed: ${JSON.stringify(shot)}`);
    const imgBlock = shot.content.find(c => c.type === 'image');
    const shotMeta = JSON.parse(shot.content.find(c => c.type === 'text').text);
    assert.ok(imgBlock?.data, 'Screenshot base64 missing');
    const pngBuf = Buffer.from(imgBlock.data, 'base64');
    assert.deepEqual(pngBuf.subarray(0, 8), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));
    assert.ok(shotMeta.imageWidth > 0 && shotMeta.imageHeight > 0);

    // Coordinate click scaled from screenshot image space onto Canvas
    const canvasRef = obsA1.elements.find(e => e.tag === 'canvas');
    assert.ok(canvasRef, 'Canvas element should be indexed');
    const imgX = ((canvasRef.rect.x + 60) * shotMeta.imageWidth) / shotMeta.cssWidth;
    const imgY = ((canvasRef.rect.y + 40) * shotMeta.imageHeight) / shotMeta.cssHeight;
    const xyRes = parseText(
      await callTool('game_click_xy', {
        target: instA.instanceId,
        x: imgX,
        y: imgY,
        space: 'image',
        imageWidth: shotMeta.imageWidth,
        imageHeight: shotMeta.imageHeight,
        observeAfter: true,
      })
    );
    assert.match(xyRes.observe.text, /Canvas Clicked/);

    // Verify allowEval=false blocks game_eval
    const evalBlocked = await callTool('game_eval', { target: instA.instanceId, script: '1+1' });
    assert.equal(evalBlocked.isError, true);

    // Control Worker Game B over the exact same Hub port!
    const launchB = await callTool('launcher_launch_game', { target: instB.instanceId });
    assert.ok(!launchB.isError, JSON.stringify(launchB));
    const obsB = parseText(await callTool('game_observe', { target: instB.instanceId }));
    assert.match(obsB.text, /Welcome to Beta/);
    const goBeta = obsB.elements.find(e => e.text.includes('Go Beta'));
    assert.ok(goBeta);
    const clickB = parseText(
      await callTool('game_click', {
        target: instB.instanceId,
        ref: goBeta.ref,
        observeAfter: true,
      })
    );
    assert.match(clickB.observe.text, /Beta Clicked/);

    // Test --mcp-stdio bridge over real pipes
    const stdioLines = await runStdioTest(scratch, hubPort);
    assert.equal(stdioLines.length, 3);
    assert.equal(stdioLines[0].result.protocolVersion, '2025-03-26');
    assert.equal(stdioLines[1].result.tools.length, 26);
    assert.ok(JSON.parse(stdioLines[2].result.content[0].text).instances.length >= 2);

    console.log(
      JSON.stringify(
        {
          complete: true,
          hubPort,
          screenshotBytes: pngBuf.length,
          screenshotDims: [shotMeta.imageWidth, shotMeta.imageHeight],
          stdioResponses: stdioLines.length,
        },
        null,
        2
      )
    );
  } finally {
    for (const p of procs) {
      try {
        p.kill();
      } catch (_) {}
    }
  }
}

main().catch(e => {
  console.error(e.stack || e);
  process.exitCode = 1;
});
