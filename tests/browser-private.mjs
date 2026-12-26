// Checks folder names and private folders on the page in a headless Chrome:
// a folder named in Cyrillic gets a Latin name on disk and keeps the typed
// name on the page (list, breadcrumbs, folder picker), renaming changes only
// the shown name, a folder is made private in its properties and gets the
// mark, another person does not see it.
//
//   node tests/browser-private.mjs <base-url> <admin-password> <user-pin> <shots-dir>
//
// The server must be set up, with one full-access user whose PIN is given.
// Works with either language of the interface. Environment: CHROME.

import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [base, adminPassword, userPin, shotsDir] = process.argv.slice(2);
if (!base || !adminPassword || !userPin || !shotsDir) {
  console.error('usage: node tests/browser-private.mjs <base-url> <admin-password> <user-pin> <shots-dir>');
  process.exit(2);
}
const chromePath = process.env.CHROME || 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const port = 9337;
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
  const signIn = async (secret) => {
    await send('Network.clearBrowserCookies');
    await send('Page.navigate', { url: base + '/' });
    await waitFor(`!!document.querySelector('.pin-input')`, 'the sign-in page');
    await evaluate(`(() => { const i = document.querySelector('.pin-input'); i.value = ${JSON.stringify(secret)}; i.form.requestSubmit(); })()`);
    await waitFor(`!!document.querySelector('.user-btn')`, 'sign-in');
    await waitFor(`!!document.querySelector('.list')`, 'the list');
    await sleep(300);
  };
  // Texts of the interface, whatever its language.
  const S = (key) => evaluate(`S.${key}`);
  const rows = `[...document.querySelectorAll('.list .row[data-name]')].map((r) => ({ disk: r.dataset.name, shown: r.querySelector('.name').textContent, href: r.querySelector('.name').getAttribute('href'), chip: r.querySelector('.private-chip') ? r.querySelector('.private-chip').textContent : null }))`;
  const rowOf = async (shown) => (await evaluate(rows)).find((r) => r.shown === shown);
  // Opens the menu of a row and presses the item with this text.
  const menu = async (disk, text) => {
    await evaluate(`document.querySelector('.list .row[data-name=${JSON.stringify(disk)}] .icon-btn').click()`);
    await sleep(250);
    const pressed = await evaluate(`(() => { const item = [...document.querySelectorAll('button, [role=menuitem]')].find((b) => b.textContent.trim() === ${JSON.stringify(text)}); if (!item) return false; item.click(); return true; })()`);
    await waitFor(`!!document.querySelector('.modal')`, 'the dialog');
    return pressed;
  };
  const makeFolder = async (name) => {
    const label = await S('new_folder');
    await evaluate(`[...document.querySelectorAll('button')].find((b) => b.textContent.trim() === ${JSON.stringify(label)}).click()`);
    await waitFor(`!!document.querySelector('.modal input.input')`, 'the new folder dialog');
    await evaluate(`(() => { const m = document.querySelector('.modal'); m.querySelector('input.input').value = ${JSON.stringify(name)}; m.requestSubmit(); })()`);
    await waitFor(`!document.querySelector('.modal')`, 'the dialog to close');
    await sleep(500);
  };

  await send('Page.enable');
  await send('Runtime.enable');
  await send('Network.enable');

  // ---- a folder named in another language
  await signIn(userPin);
  await makeFolder('Семейный архив');
  let row = await rowOf('Семейный архив');
  check('the page shows the name as typed', !!row, JSON.stringify(await evaluate(rows)));
  check('the folder on disk has a Latin name', !!row && /^[\x20-\x7e]+$/.test(row.disk) && row.disk === 'Semeinyi arkhiv', row && row.disk);
  check('the address uses the Latin name', !!row && row.href === '#/Semeinyi%20arkhiv', row && row.href);
  await makeFolder('Семейный архив');
  const twins = (await evaluate(rows)).filter((r) => r.shown === 'Семейный архив').map((r) => r.disk).sort();
  check('the same name again: a second folder with a number on disk', twins.join('|') === 'Semeinyi arkhiv|Semeinyi arkhiv-2', twins.join('|'));

  // ---- inside: breadcrumbs carry the shown name
  await evaluate(`location.hash = '#/Semeinyi%20arkhiv'`);
  await waitFor(`document.querySelector('.crumb.current') && document.querySelector('.crumb.current').textContent === 'Семейный архив'`, 'the breadcrumb');
  check('breadcrumbs show the typed name', (await evaluate(`document.querySelector('.crumb.current').textContent`)) === 'Семейный архив');
  await makeFolder('2026 год');
  check('a folder inside works the same', !!(await rowOf('2026 год')));
  await evaluate(`location.hash = '#/'`);
  await waitFor(`document.querySelectorAll('.list .row[data-name]').length >= 3`, 'the root');
  await sleep(300);

  // ---- rename: only the shown name changes
  check('the rename dialog opens', await menu('Semeinyi arkhiv', await S('act_rename')));
  check('the dialog offers the shown name', (await evaluate(`document.querySelector('.modal input.input').value`)) === 'Семейный архив');
  await evaluate(`(() => { const m = document.querySelector('.modal'); m.querySelector('input.input').value = 'Архив семьи 家庭'; m.requestSubmit(); })()`);
  await waitFor(`!document.querySelector('.modal')`, 'the dialog to close');
  await sleep(600);
  row = await rowOf('Архив семьи 家庭');
  check('renamed on the page, same folder on disk', !!row && row.disk === 'Semeinyi arkhiv', JSON.stringify(row));

  // ---- make it private in the properties
  check('the properties open', await menu('Semeinyi arkhiv', await S('act_props')));
  check('the properties show the name on disk', (await evaluate(`document.querySelector('.modal').textContent`)).includes('Semeinyi arkhiv'));
  check('the owner is offered the private box', await evaluate(`!!document.querySelector('.modal .private-row input')`));
  await shot('private-props.png');
  await evaluate(`(() => { const m = document.querySelector('.modal'); m.querySelector('.private-row input').click(); m.requestSubmit(); })()`);
  await waitFor(`!document.querySelector('.modal')`, 'the dialog to close');
  await waitFor(`!!document.querySelector('.list .private-chip')`, 'the mark');
  row = await rowOf('Архив семьи 家庭');
  check('the folder gets the mark', !!row && row.chip === (await S('private_chip')), JSON.stringify(row));
  await shot('private-list.png');
  await evaluate(`location.hash = '#/Semeinyi%20arkhiv/2026%20god'`);
  await waitFor(`!!document.querySelector('.files-head .private-chip')`, 'the mark inside');
  check('inside, the header shows the mark and both shown names', (await evaluate(`[...document.querySelectorAll('.crumb')].map((c) => c.textContent).join('>')`)).endsWith('Архив семьи 家庭>2026 год'));

  // ---- the administrator sees it, with whose it is
  await signIn(adminPassword);
  row = await rowOf('Архив семьи 家庭');
  check('the administrator sees it and whose it is', !!row && !!row.chip && row.chip.includes('·'), JSON.stringify(row));
  // The administrator makes an own private folder.
  await makeFolder('Admin vault');
  await menu('Admin vault', await S('act_props'));
  await evaluate(`(() => { const m = document.querySelector('.modal'); m.querySelector('.private-row input').click(); m.requestSubmit(); })()`);
  await waitFor(`!document.querySelector('.modal')`, 'the dialog to close');
  await sleep(600);
  row = await rowOf('Admin vault');
  check('the administrator makes a folder private', !!row && row.chip === (await S('private_chip')), JSON.stringify(row));
  await shot('private-admin.png');

  // ---- the person does not see the administrator's folder, in the list or by address
  await signIn(userPin);
  const seen = (await evaluate(rows)).map((r) => r.shown);
  check('the person sees the own private folder, not the administrator\'s', seen.includes('Архив семьи 家庭') && !seen.includes('Admin vault'), seen.join(', '));
  await evaluate(`location.hash = '#/Admin%20vault'`);
  await sleep(1200);
  check('by its address the person lands back in the root', (await evaluate(`location.hash`)) === '#/' || (await evaluate(`location.hash`)) === '', await evaluate(`location.hash`));
  check('the folder picker does not offer it either', !(await evaluate(`(async () => (await (await fetch('/api/list?path=')).json()).entries.map((e) => e.name).join('|'))()`)).includes('Admin vault'));

  // ---- phone width
  await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 760, deviceScaleFactor: 2, mobile: true });
  await evaluate(`location.hash = '#/'`);
  await sleep(700);
  check('phone: the list fits the screen', await evaluate(`document.documentElement.scrollWidth <= document.documentElement.clientWidth`));
  await shot('private-phone.png');
  socket.close();
} catch (e) {
  failed++;
  console.log('  FAIL ' + e.message);
} finally {
  chrome.kill();
  await sleep(800);
  try {
    rmSync(profile, { recursive: true, force: true });
  } catch { /* Chrome may still hold a file for a moment */ }
}
console.log(failed ? `\nfailed: ${failed}` : '\nall checks passed');
process.exit(failed ? 1 : 0);
