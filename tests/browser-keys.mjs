// Checks the keys for programs (Claude Code) on the settings page in a
// headless Chrome: make a key, see it once, download the key file, use the
// key from outside the browser, see the "through Claude Code" marks in the
// list, the properties and the journal, destroy the key.
//
//   node tests/browser-keys.mjs <base-url> <admin-password> <shots-dir>
//
// The server must be set up and empty of keys. The key never leaves this
// process: it is not printed. Environment: CHROME (path to chrome.exe).

import { spawn } from 'node:child_process';
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [base, adminPassword, shotsDir] = process.argv.slice(2);
if (!base || !adminPassword || !shotsDir) {
  console.error('usage: node tests/browser-keys.mjs <base-url> <admin-password> <shots-dir>');
  process.exit(2);
}
const chromePath = process.env.CHROME || 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const port = 9335;
const profile = mkdtempSync(join(tmpdir(), 'fserver-chrome-'));
const downloads = mkdtempSync(join(tmpdir(), 'fserver-dl-'));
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

// Texts of the interface, read from the page: the check works in any language.
let T;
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
  const waitFor = async (expression, what, timeout = 15000) => {
    const end = Date.now() + timeout;
    while (Date.now() < end) {
      if (await evaluate(expression)) return true;
      await sleep(150);
    }
    console.log('  (timed out waiting for ' + what + ')');
    return false;
  };
  const shot = async (name) => {
    const { data } = await send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shotsDir, name), Buffer.from(data, 'base64'));
  };
  // Clicks the first button whose text or label holds the words.
  const clickButton = (scope, words) => evaluate(`(() => {
    const root = document.querySelector(${JSON.stringify(scope)});
    if (!root) return false;
    const b = [...root.querySelectorAll('button')].find((b) => (b.textContent + ' ' + (b.getAttribute('aria-label') || '')).includes(${JSON.stringify(words)}));
    if (!b) return false;
    b.click();
    return true;
  })()`);
  const keysSection = `[...document.querySelectorAll('section.card')].find((s) => s.querySelector('h2') && s.querySelector('h2').textContent === S.keys_title)`;
  const keyRows = `(() => { const s = ${keysSection}; return s ? [...s.querySelectorAll('.user-row')].map((r) => r.textContent) : null; })()`;
  const openSettings = async () => {
    await evaluate(`location.hash = '#~settings'`);
    await waitFor(`!!(${keysSection})`, 'the keys section');
    await sleep(400);
  };

  await send('Page.enable');
  await send('Runtime.enable');
  await send('Network.enable');
  await send('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: downloads });

  // ---- sign in as the administrator
  await send('Page.navigate', { url: base + '/' });
  await waitFor(`!!document.querySelector('.pin-input')`, 'the sign-in page');
  T = T || await evaluate('S');
  await evaluate(`(() => { const i = document.querySelector('.pin-input'); i.value = ${JSON.stringify(adminPassword)}; i.form.requestSubmit(); })()`);
  await waitFor(`!!document.querySelector('.user-btn')`, 'sign-in');

  // ---- make a key
  await openSettings();
  check('the section says there are no keys yet', (await evaluate(`(${keysSection}).textContent`)).includes(T.keys_none));
  await evaluate(`(${keysSection}).querySelector('.section-head button').click()`);
  await waitFor(`!!document.querySelector('.modal select')`, 'the new key dialog');
  check('the name is prefilled with Claude Code', (await evaluate(`document.querySelector('.modal input.input').value`)) === 'Claude Code');
  check('rights offer both choices', (await evaluate(`[...document.querySelectorAll('.modal select option')].map((o) => o.textContent).join('|')`)) === T.keys_rights_rw + '|' + T.rights_ro);
  await shot('key-new.png');
  await evaluate(`document.querySelector('form.modal').requestSubmit()`);
  await waitFor(`!!document.querySelector('.key-value')`, 'the key');
  const key = await evaluate(`document.querySelector('.key-value').value`);
  check('the key is shown once after it is made', /^fsk_[0-9a-f]{64}$/.test(key));
  // Hide the key itself before the picture is taken.
  await evaluate(`(() => { const i = document.querySelector('.key-value'); i.dataset.real = i.value; i.value = 'fsk_' + '•'.repeat(40); })()`);
  await shot('key-made.png');
  await evaluate(`(() => { const i = document.querySelector('.key-value'); i.value = i.dataset.real; })()`);

  await clickButton('.modal', T.keys_save_file);
  const keyFile = join(downloads, 'home-server-key.txt');
  for (let i = 0; i < 40 && !existsSync(keyFile); i++) await sleep(150);
  check('the key file is downloaded', existsSync(keyFile));
  if (existsSync(keyFile)) {
    check('the file is the header line for curl', readFileSync(keyFile, 'utf8') === `Authorization: Bearer ${key}\n`);
  }
  await clickButton('.modal', T.close);
  await sleep(400);
  let rows = await evaluate(keyRows);
  check('the key is listed with its rights', rows.length === 1 && rows[0].includes('Claude Code') && rows[0].includes(T.keys_rights_rw) && rows[0].includes(T.keys_never_used), JSON.stringify(rows));
  check('the list never shows the key', !(await evaluate(`document.body.textContent`)).includes(key));

  // ---- the program uses the key (outside the browser)
  const auth = { Authorization: `Bearer ${key}` };
  const who = await (await fetch(`${base}/api/agent/whoami`, { headers: auth })).json();
  check('the key works', who.access === 'read and create', JSON.stringify(who));
  const body = Buffer.from('backup made by the test\n'.repeat(2000));
  const stored = await (await fetch(`${base}/api/agent/upload?folder=${encodeURIComponent('Backups/demo')}&name=demo-2026-12-26-1800.zip&title=Demo`, { method: 'PUT', headers: auth, body })).json();
  check('the program stores a file', stored.stored === true && stored.size === body.length, JSON.stringify(stored));

  // ---- marks on the page
  await evaluate(`location.hash = '#/Backups/demo'`);
  await waitFor(`!!document.querySelector('.via-chip')`, 'the mark in the list');
  check('the file is marked in the list', (await evaluate(`document.querySelector('.via-chip') && document.querySelector('.via-chip').textContent`)) === 'Claude Code');
  await shot('list-mark.png');
  await evaluate(`document.querySelector('.list .row[data-name] .icon-btn').click()`);
  await sleep(300);
  const opened = await evaluate(`(() => { const item = [...document.querySelectorAll('button, [role=menuitem]')].find((b) => b.textContent.trim() === S.act_props); if (!item) return false; item.click(); return true; })()`);
  await waitFor(`!!document.querySelector('.modal')`, 'the properties');
  check('properties say who and through what', opened && (await evaluate(`document.querySelector('.modal') ? document.querySelector('.modal').textContent : ''`)).includes(T.admin_name + ' ' + T.via_only.replace('{name}', 'Claude Code')));
  await shot('props-mark.png');
  await clickButton('.modal', T.close);
  await evaluate(`location.hash = '#~log'`);
  await waitFor(`document.querySelectorAll('.log-row').length > 1`, 'the journal');
  const journal = await evaluate(`[...document.querySelectorAll('.log-row')].map((r) => r.textContent).join('\\n')`);
  check('journal: upload through the program', journal.replace(/\s+/g, '').includes((T.admin_name + T.via_only.replace('{name}', 'Claude Code') + T.log_actions.upload).replace(/\s+/g, '')), journal.slice(0, 300));
  check('journal: the key was made', journal.includes(T.log_actions.agent_add));
  await shot('journal-mark.png');

  // ---- a second, read-only key and the end of the first
  await openSettings();
  rows = await evaluate(keyRows);
  check('the list shows the key was used', rows.length === 1 && rows[0].includes(T.keys_used.split('{when}')[0]) && !rows[0].includes(T.keys_never_used), JSON.stringify(rows));
  await evaluate(`(${keysSection}).querySelector('.section-head button').click()`);
  await waitFor(`!!document.querySelector('.modal select')`, 'the new key dialog');
  await evaluate(`(() => { const m = document.querySelector('.modal'); m.querySelector('input.input').value = 'Laptop'; m.querySelector('select').value = '0'; m.requestSubmit(); })()`);
  await waitFor(`!!document.querySelector('.key-value')`, 'the second key');
  const readKey = await evaluate(`document.querySelector('.key-value').value`);
  await clickButton('.modal', T.close);
  await sleep(400);
  const refused = await fetch(`${base}/api/agent/upload?folder=Backups&name=x.bin`, { method: 'PUT', headers: { Authorization: `Bearer ${readKey}` }, body });
  check('a read-only key cannot store', refused.status === 403);
  await evaluate(`(${keysSection}).scrollIntoView()`);
  await shot('keys-list.png');

  await clickButton('section.card:last-of-type', T.keys_destroy + ': Claude Code');
  await waitFor(`!!document.querySelector('.modal')`, 'the question');
  check('destroying asks first', (await evaluate(`document.querySelector('.modal').textContent`)).includes(T.keys_destroy_text.replace('{name}', 'Claude Code')));
  await evaluate(`document.querySelector('form.modal').requestSubmit()`);
  await waitFor(`(${keyRows} || []).length === 1`, 'the row to go');
  rows = await evaluate(keyRows);
  check('only the other key is left', rows.length === 1 && rows[0].includes('Laptop') && rows[0].includes(T.rights_ro), JSON.stringify(rows));
  check('the destroyed key is refused at once', (await fetch(`${base}/api/agent/whoami`, { headers: auth })).status === 401);
  check('the other key still works', (await fetch(`${base}/api/agent/whoami`, { headers: { Authorization: `Bearer ${readKey}` } })).status === 200);

  // ---- phone size
  await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
  await sleep(500);
  await evaluate(`(${keysSection}).scrollIntoView()`);
  await sleep(300);
  check('phone: the section fits the screen', await evaluate(`(${keysSection}).scrollWidth <= document.documentElement.clientWidth`));
  await shot('keys-phone.png');
  socket.close();
} catch (e) {
  failed++;
  console.log('  FAIL ' + e.message);
} finally {
  chrome.kill();
  await sleep(800);
  for (const dir of [profile, downloads]) {
    try {
      rmSync(dir, { recursive: true, force: true });
    } catch { /* Chrome may still hold a file for a moment */ }
  }
}
console.log(failed ? `\nfailed: ${failed}` : '\nall checks passed');
process.exit(failed ? 1 : 0);
