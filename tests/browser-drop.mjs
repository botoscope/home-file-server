// Checks dragging a folder onto the page in a headless Chrome: the same tree
// of folders appears on the server (Latin names on disk, the original names
// on the page), every file lands in its folder, loose files dropped together
// with the folder go to the open folder, and dropping the same folder again
// makes a second one.
//
//   node tests/browser-drop.mjs <base-url> <pin of a full-access user> <shots-dir>
//
// The server must be set up. Environment: CHROME (path to chrome.exe).

import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { randomBytes } from 'node:crypto';

const [base, pin, shotsDir] = process.argv.slice(2);
if (!base || !pin || !shotsDir) {
  console.error('usage: node tests/browser-drop.mjs <base-url> <pin> <shots-dir>');
  process.exit(2);
}
const chromePath = process.env.CHROME || 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const port = 9338;
const profile = mkdtempSync(join(tmpdir(), 'fserver-chrome-'));
mkdirSync(shotsDir, { recursive: true });

// The tree that is dropped: names in another language, a nested folder, an
// empty folder, more files than one portion of the browser's folder reader.
const source = mkdtempSync(join(tmpdir(), 'fserver-drop-'));
const folder = join(source, 'Отпуск 2026');
mkdirSync(join(folder, 'Фото', 'Море'), { recursive: true });
mkdirSync(join(folder, 'Пусто'));
writeFileSync(join(folder, 'план.txt'), 'plan\n');
writeFileSync(join(folder, 'билеты.pdf'), randomBytes(40_000));
writeFileSync(join(folder, 'Фото', 'IMG_0001.jpg'), randomBytes(120_000));
writeFileSync(join(folder, 'Фото', 'Море', 'IMG_0002.jpg'), randomBytes(90_000));
mkdirSync(join(folder, 'Many'));
for (let i = 1; i <= 130; i++) writeFileSync(join(folder, 'Many', `file-${String(i).padStart(3, '0')}.txt`), `n ${i}\n`);
const loose = join(source, 'loose.txt');
writeFileSync(loose, 'loose\n');

const chrome = spawn(chromePath, [
  '--headless=new', `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--mute-audio', '--window-size=1280,900', 'about:blank',
], { stdio: 'ignore', windowsHide: true });

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function pageSocket() {
  for (let i = 0; i < 50; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      const page = list.find((t) => t.type === 'page');
      if (page) return page.webSocketDebuggerUrl;
    } catch { /* not up yet */ }
    await sleep(200);
  }
  throw new Error('Chrome did not start');
}

let failed = 0;
const check = (name, ok, detail = '') => {
  if (!ok) failed++;
  console.log(`${ok ? '  ok  ' : '  FAIL'} ${name}${detail ? ' :: ' + detail : ''}`);
};

try {
  const socket = new WebSocket(await pageSocket());
  await new Promise((resolve, reject) => {
    socket.onopen = resolve;
    socket.onerror = reject;
  });
  let nextId = 0;
  const pending = new Map();
  socket.onmessage = (event) => {
    const message = JSON.parse(event.data);
    const waiter = pending.get(message.id);
    if (!waiter) return;
    pending.delete(message.id);
    if (message.error) waiter.reject(new Error(message.error.message));
    else waiter.resolve(message.result);
  };
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const id = ++nextId;
    pending.set(id, { resolve, reject });
    socket.send(JSON.stringify({ id, method, params }));
  });
  const evaluate = async (expression) => {
    const result = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (result.exceptionDetails) throw new Error(result.exceptionDetails.text + ' ' + (result.exceptionDetails.exception?.description ?? ''));
    return result.result.value;
  };
  const waitFor = async (expression, what, timeout = 30000) => {
    const end = Date.now() + timeout;
    while (Date.now() < end) {
      if (await evaluate(expression)) return true;
      await sleep(200);
    }
    console.log('  (timed out waiting for ' + what + ')');
    return false;
  };
  const shot = async (name) => {
    const { data } = await send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shotsDir, name), Buffer.from(data, 'base64'));
  };
  // The listing of a folder as the page's own session sees it.
  const list = (path) => evaluate(`(async () => (await (await fetch('/api/list?path=' + encodeURIComponent(${JSON.stringify(path)}))).json()).entries.map((e) => ({ name: e.name, label: e.label, dir: e.dir, size: e.size })))()`);
  const drop = async (files) => {
    const data = { items: [], files, dragOperationsMask: 1 };
    for (const type of ['dragEnter', 'dragOver', 'drop']) {
      await send('Input.dispatchDragEvent', { type, x: 640, y: 450, data });
      await sleep(150);
    }
  };
  const uploadsIdle = `!document.querySelector('.upload .progress-fill:not([style*="100%"])') || true`;

  await send('Page.enable');
  await send('Runtime.enable');
  await send('Network.enable');
  await send('Page.navigate', { url: base + '/' });
  await waitFor(`!!document.querySelector('.pin-input')`, 'the sign-in page');
  await evaluate(`(() => { const i = document.querySelector('.pin-input'); i.value = ${JSON.stringify(pin)}; i.form.requestSubmit(); })()`);
  await waitFor(`!!document.querySelector('.list')`, 'the list');
  // An own target folder on every run (a taken name gets a number).
  const target = await evaluate(`(async () => (await (await fetch('/api/mkdir', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ dir: '', name: 'Drop here' }) })).json()).name)()`);
  const targetHash = '#/' + encodeURIComponent(target);
  await evaluate(`location.hash = ${JSON.stringify(targetHash)}`);
  await waitFor(`location.hash === ${JSON.stringify(targetHash)} && !!document.querySelector('.crumb.current')`, 'the target folder');
  await sleep(500);

  // ---- a folder and a loose file, dropped together
  await drop([folder, loose]);
  const arrived = await waitFor(`(async () => { const r = await fetch('/api/list?path=' + encodeURIComponent(${JSON.stringify(target + '/Otpusk 2026/Many')})); if (!r.ok) return false; return (await r.json()).entries.length === 130; })()`, 'the dropped tree', 60000);
  check('the folder arrived with all the files of its biggest subfolder', arrived);
  await evaluate(uploadsIdle);
  await sleep(1500);

  const top = await list(target);
  const made = top.find((e) => e.dir);
  check('the folder is there under its own name, Latin on disk', !!made && made.label === 'Отпуск 2026' && made.name === 'Otpusk 2026', JSON.stringify(top));
  check('the loose file went to the open folder', top.some((e) => !e.dir && e.name === 'loose.txt' && e.size === 6), JSON.stringify(top));
  const inside = await list(target + '/Otpusk 2026');
  const names = inside.map((e) => (e.dir ? '[' + (e.label || e.name) + ']' : (e.label || e.name) + ':' + e.size)).sort().join(' ');
  check('the files are Latin on disk', inside.filter((e) => !e.dir).map((e) => e.name).sort().join(' ') === 'bilety.pdf plan.txt');
  check('files and folders of the first level', names === '[Many] [Пусто] [Фото] билеты.pdf:40000 план.txt:5', names);
  const photos = await list(target + '/Otpusk 2026/Foto');
  check('the nested folder has its file and its own subfolder', photos.some((e) => e.name === 'IMG_0001.jpg' && e.size === 120000) && photos.some((e) => e.dir && e.label === 'Море'), JSON.stringify(photos));
  const sea = await list(target + '/Otpusk 2026/Foto/More');
  check('the file two levels down', sea.length === 1 && sea[0].name === 'IMG_0002.jpg' && sea[0].size === 90000, JSON.stringify(sea));
  const empty = await list(target + '/Otpusk 2026/Pusto');
  check('the empty folder is made too', Array.isArray(empty) && empty.length === 0);
  await evaluate(`location.hash = ${JSON.stringify(targetHash + '/Otpusk%202026')}`);
  await sleep(900);
  await shot('drop-folder.png');

  // ---- the same folder again: a second folder, nothing is mixed
  await evaluate(`location.hash = ${JSON.stringify(targetHash)}`);
  await sleep(700);
  await drop([folder]);
  await waitFor(`(async () => { const r = await fetch('/api/list?path=' + encodeURIComponent(${JSON.stringify(target + '/Otpusk 2026-2/Many')})); if (!r.ok) return false; return (await r.json()).entries.length === 130; })()`, 'the second copy', 60000);
  await sleep(1500);
  const again = (await list(target)).filter((e) => e.dir).map((e) => e.name + '=' + e.label).sort().join(' | ');
  check('dropping it again makes a second folder with the same shown name', again === 'Otpusk 2026-2=Отпуск 2026 | Otpusk 2026=Отпуск 2026', again);
  check('the first copy is untouched', (await list(target + '/Otpusk 2026/Many')).length === 130);
  socket.close();
} catch (e) {
  failed++;
  console.log('  FAIL ' + e.message);
} finally {
  chrome.kill();
  await sleep(800);
  for (const dir of [profile, source]) {
    try {
      rmSync(dir, { recursive: true, force: true });
    } catch { /* Chrome may still hold a file for a moment */ }
  }
}
console.log(failed ? `\nfailed: ${failed}` : '\nall checks passed');
process.exit(failed ? 1 : 0);
