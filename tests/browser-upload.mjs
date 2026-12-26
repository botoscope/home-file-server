// Uploads real files from disk through the page in a headless Chrome, the
// way a person does it with the "Upload" button, and takes screenshots of
// the progress panel. Files of any size work: the browser streams them.
//
//   node tests/browser-upload.mjs <base-url> <pin> <shots-dir> <folder> <file> [<file>...]
//
// Environment: CHROME (path to chrome.exe), THROTTLE_MBPS (upload speed
// limit while the first screenshot is taken; 0 turns it off).

import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [base, pin, shotsDir, folder, ...files] = process.argv.slice(2);
if (!base || !pin || !shotsDir || folder === undefined || !files.length) {
  console.error('usage: node tests/browser-upload.mjs <base-url> <pin> <shots-dir> <folder> <file>...');
  process.exit(2);
}
const chromePath = process.env.CHROME || 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const throttle = Number(process.env.THROTTLE_MBPS ?? 40);
const port = 9333;
const profile = mkdtempSync(join(tmpdir(), 'fserver-chrome-'));
mkdirSync(shotsDir, { recursive: true });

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

let failed = false;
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
  const waitFor = async (expression, what, timeout = 15000) => {
    const end = Date.now() + timeout;
    while (Date.now() < end) {
      if (await evaluate(expression)) return;
      await sleep(150);
    }
    throw new Error('timed out waiting for ' + what);
  };
  const shot = async (name) => {
    const { data } = await send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shotsDir, name), Buffer.from(data, 'base64'));
  };

  await send('Page.enable');
  await send('Runtime.enable');
  await send('DOM.enable');
  await send('Network.enable');
  await send('Page.navigate', { url: base });
  await waitFor(`!!document.querySelector('.pin-input')`, 'the sign-in page');
  await evaluate(`(() => { const i = document.querySelector('.pin-input'); i.value = ${JSON.stringify(pin)}; i.form.requestSubmit(); })()`);
  await waitFor(`!!document.querySelector('.user-btn')`, 'sign-in');
  await evaluate(`location.hash = '#/' + ${JSON.stringify(folder)}.split('/').filter(Boolean).map(encodeURIComponent).join('/')`);
  await waitFor(`!!document.querySelector('input[type=file]')`, 'the file list');

  if (throttle > 0) {
    await send('Network.emulateNetworkConditions', {
      offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: throttle * 1024 * 1024,
    });
  }
  const { root } = await send('DOM.getDocument');
  const { nodeId } = await send('DOM.querySelector', { nodeId: root.nodeId, selector: 'input[type=file]' });
  // WAIT_BEFORE_MS gives an outside script time to change something (remove
  // the folder, for example) after the page is open and before the upload.
  await sleep(Number(process.env.WAIT_BEFORE_MS ?? 0));
  const started = Date.now();
  await send('DOM.setFileInputFiles', { nodeId, files });

  const readPanel = `Array.from(document.querySelectorAll('.upload')).map((row) => ({
    name: row.querySelector('.upload-name').textContent,
    state: row.querySelector('.upload-state').textContent,
    cls: row.className,
    bar: row.querySelector('.progress-fill').style.width,
  }))`;

  await sleep(4000);
  await shot('upload-in-progress.png');
  console.log('in progress:', JSON.stringify(await evaluate(readPanel)));
  // KEEP_THROTTLE=1 leaves the limit on, to have time to break the upload from outside.
  if (throttle > 0 && process.env.KEEP_THROTTLE !== '1') {
    await send('Network.emulateNetworkConditions', { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: -1 });
  }

  for (;;) {
    await sleep(2000);
    const rows = await evaluate(readPanel);
    if (rows.length && rows.every((r) => /done|error|canceled/.test(r.cls))) {
      console.log('finished:', JSON.stringify(rows));
      failed = rows.some((r) => !/done/.test(r.cls));
      break;
    }
    if (Date.now() - started > 30 * 60 * 1000) throw new Error('upload did not finish in 30 minutes');
  }
  console.log('seconds:', Math.round((Date.now() - started) / 1000));
  await sleep(600);
  await shot('upload-finished.png');
  socket.close();
} catch (e) {
  failed = true;
  console.error('FAILED:', e.message);
} finally {
  chrome.kill();
  await sleep(800);
  try {
    rmSync(profile, { recursive: true, force: true });
  } catch { /* Chrome may still hold a file for a moment */ }
}
process.exit(failed ? 1 : 0);
