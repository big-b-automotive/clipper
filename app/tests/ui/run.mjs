// Boots the real UI in a headless Chromium browser under the app's real Content-Security-Policy,
// with the backend stubbed, and walks through the screens people actually use. Catches what the
// Rust tests cannot: pages missing their controls and requests the policy blocks.
//
//   node tests/ui/run.mjs            (from app/)
//   node tests/ui/run.mjs --serve    serve only, to open the page in any browser yourself
// Set UI_TEST_BROWSER to a Chromium-based browser if none is found.

import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const crate = path.join(here, '../../crates/clipper-app');
const ui = path.join(crate, 'ui');
const read = (p) => fs.readFileSync(p, 'utf8');
const csp = JSON.parse(read(path.join(crate, 'tauri.conf.json'))).app.security.csp;
const fixture = read(path.join(here, 'default-config.json'));

const serveOnly = process.argv.includes('--serve');

const browsers = [
  process.env.UI_TEST_BROWSER,
  'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
  'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe',
  'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
  '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser',
].filter(Boolean);
const browser = browsers.find((b) => fs.existsSync(b));
if (!browser && !serveOnly) {
  console.error('No Chromium-based browser found. Set UI_TEST_BROWSER to one.');
  process.exit(2);
}

// One second of silence: the UI only has to fetch and decode it.
function wav() {
  const rate = 8000, n = rate, b = Buffer.alloc(44 + n * 2);
  b.write('RIFF', 0); b.writeUInt32LE(36 + n * 2, 4); b.write('WAVEfmt ', 8);
  b.writeUInt32LE(16, 16); b.writeUInt16LE(1, 20); b.writeUInt16LE(1, 22);
  b.writeUInt32LE(rate, 24); b.writeUInt32LE(rate * 2, 28); b.writeUInt16LE(2, 32); b.writeUInt16LE(16, 34);
  b.write('data', 36); b.writeUInt32LE(n * 2, 40);
  return b;
}

const clipRequests = [];
const clipServer = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://x');
  clipRequests.push(url.pathname);
  const type = url.pathname.endsWith('.m4a') ? 'audio/mp4' : 'application/octet-stream';
  const body = url.pathname.endsWith('.m4a') ? wav() : Buffer.alloc(0);
  res.writeHead(200, { 'content-type': type, 'access-control-allow-origin': '*', 'content-length': body.length });
  res.end(body);
});
await new Promise((r) => clipServer.listen(0, '127.0.0.1', r));
const clipPort = clipServer.address().port;

// The policy under test, with only the clip origin pointed at the fake server. If the policy
// does not name that origin, nothing is replaced and the browser blocks the requests.
const policy = csp.replaceAll('http://clip.localhost', `http://clip.localhost:${clipPort}`);
const types = { '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.html': 'text/html' };

const appServer = http.createServer((req, res) => {
  const p = new URL(req.url, 'http://x').pathname;
  const send = (body, type) => {
    res.writeHead(200, { 'content-type': type, 'content-security-policy': policy });
    res.end(body);
  };
  if (p === '/__test/stub.js') return send(`window.__DEFAULT_CONFIG = ${fixture};\n${read(path.join(here, 'stub.js'))}`, types['.js']);
  if (p === '/__test/drive.js') return send(read(path.join(here, 'drive.js')), types['.js']);
  const rel = p === '/' ? 'index.html' : p.slice(1);
  const file = path.join(ui, rel);
  if (!file.startsWith(ui) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) {
    res.writeHead(404);
    return res.end();
  }
  let body = fs.readFileSync(file);
  if (rel === 'index.html') {
    // The same page the app loads, with the stub first and the driver last.
    body = read(file)
      .replace('<script type="module" src="js/main.js">', '<script src="/__test/stub.js"></script>\n  <script type="module" src="js/main.js">')
      .replace('</body>', '  <script type="module" src="/__test/drive.js"></script>\n</body>');
  }
  // The app talks to a fixed origin; this is the same one on the fake server's port.
  if (path.extname(file) === '.js') body = read(file).replaceAll('http://clip.localhost', `http://clip.localhost:${clipPort}`);
  send(body, types[path.extname(file)] || 'application/octet-stream');
});
await new Promise((r) => appServer.listen(0, '127.0.0.1', r));
const appPort = appServer.address().port;

if (serveOnly) {
  // For looking at the page in a browser of your own; the outcome is in <pre id="__result">.
  console.log(`http://127.0.0.1:${appPort}/`);
  await new Promise(() => {});
}

const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'clipper-ui-test-'));
const dom = await new Promise((resolve, reject) => {
  const args = [
    '--headless=new', '--disable-gpu', `--user-data-dir=${profile}`, '--autoplay-policy=no-user-gesture-required',
    '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=40000',
    '--dump-dom', `http://127.0.0.1:${appPort}/`,
  ];
  const child = spawn(browser, args, { stdio: ['ignore', 'pipe', 'pipe'] });
  let out = '';
  child.stdout.on('data', (d) => { out += d; });
  const timer = setTimeout(() => { child.kill(); reject(new Error('the browser did not finish in 120 s')); }, 120000);
  child.on('close', () => { clearTimeout(timer); resolve(out); });
  child.on('error', reject);
}).finally(() => {
  clipServer.close();
  appServer.close();
  fs.rmSync(profile, { recursive: true, force: true });
});

const m = dom.match(/<pre id="__result">([\s\S]*?)<\/pre>/);
if (!m) {
  console.error('The UI never finished its walk-through. Page dump:\n' + dom.slice(0, 2000));
  process.exit(1);
}
const result = JSON.parse(m[1].replaceAll('&quot;', '"').replaceAll('&lt;', '<').replaceAll('&gt;', '>').replaceAll('&amp;', '&'));

const failures = [];
for (const s of result.steps) {
  console.log(`${s.ok ? 'ok  ' : 'FAIL'} ${s.name}${s.ok ? '' : ` - ${s.detail}`}`);
  if (!s.ok) failures.push(s.name);
}
for (const v of result.csp) failures.push(`Content-Security-Policy violation: ${v}`);
for (const e of result.errors) failures.push(`script error: ${e}`);
const tracks = clipRequests.filter((r) => r.endsWith('.m4a'));
for (const t of ['game', 'chat', 'mic']) {
  if (!tracks.some((r) => r.endsWith(`.${t}.m4a`))) failures.push(`the ${t} track was never requested`);
}
if (failures.length) {
  console.error('\n' + failures.map((f) => `  - ${f}`).join('\n'));
  process.exit(1);
}
console.log('UI checks passed.');
