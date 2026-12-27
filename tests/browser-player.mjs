// Checks the audio player of a folder and the selection tools in a headless
// Chrome (sound muted): select all, Shift + click range, play, the jump to
// the next file, and the listening place that is kept on the server per
// person (same place after a reload and with a clean browser, another
// person starts from the top).
//
//   node tests/browser-player.mjs <base-url> <pin-1> <pin-2> <shots-dir> <folder>
//
// The folder must hold at least four short audio files (10 s or longer).
// Environment: CHROME (path to chrome.exe).

import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [base, pin1, pin2, shotsDir, folder] = process.argv.slice(2);
if (!base || !pin1 || !pin2 || !shotsDir || folder === undefined) {
  console.error('usage: node tests/browser-player.mjs <base-url> <pin-1> <pin-2> <shots-dir> <folder>');
  process.exit(2);
}
const chromePath = process.env.CHROME || 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const port = 9334;
const profile = mkdtempSync(join(tmpdir(), 'fserver-chrome-'));
mkdirSync(shotsDir, { recursive: true });

const chrome = spawn(chromePath, [
  '--headless=new', `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--mute-audio', '--autoplay-policy=no-user-gesture-required',
  '--window-size=1280,900', 'about:blank',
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
  // A reload is over when the new page is there; the old one carries a mark,
  // so that a wait that follows cannot take the old page for the new one.
  const reload = async () => {
    await evaluate(`window.leaving = true`);
    await send('Page.reload');
    for (let i = 0; i < 200; i++) {
      try {
        if (await evaluate(`!window.leaving && document.readyState !== 'loading'`)) return;
      } catch { /* between two pages */ }
      await sleep(100);
    }
  };
  const shot = async (name) => {
    const { data } = await send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shotsDir, name), Buffer.from(data, 'base64'));
  };
  const hash = `'#/' + ${JSON.stringify(folder)}.split('/').filter(Boolean).map(encodeURIComponent).join('/')`;
  const signIn = async (pin) => {
    await send('Network.clearBrowserCookies');
    await send('Page.navigate', { url: base + '/' });
    await waitFor(`!!document.querySelector('.pin-input')`, 'the sign-in page');
  T = T || await evaluate('S');
    await evaluate(`(() => { localStorage.clear(); const i = document.querySelector('.pin-input'); i.value = ${JSON.stringify(pin)}; i.form.requestSubmit(); })()`);
    await waitFor(`!!document.querySelector('.user-btn')`, 'sign-in');
    await evaluate(`location.hash = ${hash}`);
    await waitFor(`!!document.querySelector('.player')`, 'the player');
    await sleep(700); // the saved place arrives with its own request
  };
  const playerState = `(() => {
    const p = document.querySelector('.player');
    if (!p) return null;
    const playing = document.querySelector('.row.playing');
    return {
      title: p.querySelector('.player-title').textContent,
      count: p.querySelector('.player-count').textContent,
      time: p.querySelector('.player-time').textContent,
      note: p.querySelector('.player-note').textContent,
      button: p.querySelector('.player-play').title,
      seek: Number(p.querySelector('.player-seek').value),
      max: Number(p.querySelector('.player-seek').max),
      row: playing ? playing.dataset.name : null,
    };
  })()`;
  const selected = `document.querySelectorAll('.list .row.selected').length`;
  const rowBox = (n) => `document.querySelectorAll('.list .row[data-name] .check')[${n}]`;

  await send('Page.enable');
  await send('Runtime.enable');
  await send('Network.enable');

  // ---- selection
  await signIn(pin1);
  const boxes = await evaluate(`document.querySelectorAll('.list .row[data-name] .check').length`);
  await evaluate(`document.querySelector('.list-head .check').click()`);
  check('select all ticks every row', (await evaluate(selected)) === boxes, `${await evaluate(selected)} of ${boxes}`);
  check('selection bar shows the count', (await evaluate(`document.querySelector('.bar.selection .bar-count').textContent`)).includes(String(boxes)));
  await shot('select-all.png');
  await evaluate(`document.querySelector('.list-head .check').click()`);
  check('select all again clears', (await evaluate(selected)) === 0);
  await evaluate(`${rowBox(1)}.click()`);
  await evaluate(`(() => { const b = ${rowBox(3)}; b.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, shiftKey: true })); })()`);
  check('Shift + click ticks the range', (await evaluate(selected)) === 3, `${await evaluate(selected)} rows`);
  check('header box is half-ticked', await evaluate(`document.querySelector('.list-head .check').indeterminate`));
  await shot('select-range.png');
  await evaluate(`(() => { const b = ${rowBox(2)}; b.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, shiftKey: true })); })()`);
  await evaluate(`document.querySelector('.bar.selection .icon-btn').click()`);
  check('clear selection', (await evaluate(selected)) === 0);

  // ---- player
  let s = await evaluate(playerState);
  check('player starts at the first file', /^1 /.test(s.count) && s.seek === 0, JSON.stringify(s));
  await shot('player-idle.png');
  await evaluate(`document.querySelector('.player-play').click()`);
  await sleep(3500);
  s = await evaluate(playerState);
  check('plays: time moves, button says pause, row is marked', s.seek >= 2 && s.button === T.player_pause && !!s.row && !s.note, JSON.stringify(s));
  const firstRow = s.row;
  await shot('player-playing.png');

  // jump close to the end and wait for the next file
  await evaluate(`(() => { const r = document.querySelector('.player-seek'); r.value = String(Number(r.max) - 2); r.dispatchEvent(new Event('input', { bubbles: true })); r.dispatchEvent(new Event('change', { bubbles: true })); })()`);
  const advanced = await waitFor(`/^2 /.test(document.querySelector('.player-count').textContent)`, 'the second file', 10000);
  await sleep(3000);
  s = await evaluate(playerState);
  check('goes on to the next file by itself and keeps playing', advanced && s.button === T.player_pause && s.seek >= 2 && s.row !== firstRow, JSON.stringify(s));

  // seek inside the second file, pause, remember where
  await evaluate(`(() => { const r = document.querySelector('.player-seek'); r.value = '6'; r.dispatchEvent(new Event('input', { bubbles: true })); r.dispatchEvent(new Event('change', { bubbles: true })); })()`);
  await sleep(1200);
  await evaluate(`document.querySelector('.player-play').click()`);
  await sleep(800);
  const left = await evaluate(playerState);
  check('pause', left.button === T.player_play, JSON.stringify(left));

  // same person, page reloaded
  await reload();
  await waitFor(`!!document.querySelector('.player')`, 'the player after reload');
  await sleep(1200);
  s = await evaluate(playerState);
  check('after a reload: same file and second', s.count === left.count && Math.abs(s.seek - left.seek) <= 1, JSON.stringify(s));
  await shot('player-resumed.png');

  // same person, clean browser (no cookies, no local storage)
  await signIn(pin1);
  await sleep(600);
  s = await evaluate(playerState);
  check('clean browser, same person: same file and second', s.count === left.count && Math.abs(s.seek - left.seek) <= 1, JSON.stringify(s));
  await evaluate(`document.querySelector('.player-play').click()`);
  await sleep(2500);
  s = await evaluate(playerState);
  check('continues from that second', s.seek >= left.seek + 1 && s.button === T.player_pause, JSON.stringify(s));
  await evaluate(`document.querySelector('.player-play').click()`);
  await sleep(600);

  // another person
  await signIn(pin2);
  await sleep(600);
  s = await evaluate(playerState);
  check('another person starts from the top', /^1 /.test(s.count) && s.seek === 0, JSON.stringify(s));

  // phone width
  await send('Emulation.setDeviceMetricsOverride', { width: 375, height: 812, deviceScaleFactor: 2, mobile: true });
  await sleep(500);
  await evaluate(`(() => { const box = document.querySelector('.list-head .check'); if (box) box.click(); })()`);
  await sleep(200);
  await shot('phone.png');
  socket.close();
} catch (e) {
  failed++;
  console.error('FAILED:', e.message);
} finally {
  chrome.kill();
  await sleep(800);
  try {
    rmSync(profile, { recursive: true, force: true });
  } catch { /* Chrome may still hold a file for a moment */ }
}
console.log(failed ? `failed checks: ${failed}` : 'all checks passed');
process.exit(failed ? 1 : 0);
