// Checks the search box and the folder totals in a headless Chrome: the box
// stands in the middle of the header, hits come while typing, a recording
// is listened to right in the list, "Go to folder" opens the folder and
// shows the file, private folders stay hidden, a folder row shows its size
// and the number of files, all of it also on a phone and in every language.
//
//   node tests/browser-search.mjs <base-url> <admin-password> <pin of a user> <shots-dir>
//
// The server must be set up and its storage empty apart from Default.
// Environment: CHROME (path to chrome.exe).

import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [base, adminPassword, pin, shotsDir] = process.argv.slice(2);
if (!base || !adminPassword || !pin || !shotsDir) {
  console.error('usage: node tests/browser-search.mjs <base-url> <admin-password> <pin> <shots-dir>');
  process.exit(2);
}
const chromePath = process.env.CHROME || 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const port = 9341;
const profile = mkdtempSync(join(tmpdir(), 'fserver-chrome-'));
mkdirSync(shotsDir, { recursive: true });

const chrome = spawn(chromePath, [
  '--headless=new', `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--mute-audio', '--autoplay-policy=no-user-gesture-required', '--window-size=1280,900', '--lang=en-US', 'about:blank',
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
  console.log(`${ok ? '  ok  ' : '  FAIL'} ${name}${detail ? ' :: ' + String(detail).slice(0, 300) : ''}`);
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
  const signIn = async (secret) => {
    await send('Page.navigate', { url: base + '/' });
    await waitFor(`!!document.querySelector('.pin-input')`, 'the sign-in page');
    await evaluate(`(() => { const i = document.querySelector('.pin-input'); i.value = ${JSON.stringify(secret)}; i.form.requestSubmit(); })()`);
    return waitFor(`!!document.querySelector('.list')`, 'the list');
  };
  const signOut = async () => {
    await evaluate(`fetch('/api/logout', { method: 'POST' }).then(() => true)`);
  };
  const type = async (text) => {
    await evaluate(`(() => { const i = document.querySelector('.search-input'); i.focus(); i.value = ${JSON.stringify(text)}; i.dispatchEvent(new Event('input', { bubbles: true })); })()`);
  };
  const hits = () => evaluate(`[...document.querySelectorAll('.search-panel:not([hidden]) .hit')].map((r) => ({
    name: r.querySelector('.hit-name').textContent, where: r.querySelector('.hit-where').textContent,
    marks: [...r.querySelectorAll('mark')].map((m) => m.textContent).join('|'), play: !!r.querySelector('.hit-play'), playing: r.classList.contains('playing') }))`);
  const note = () => evaluate(`(document.querySelector('.search-panel:not([hidden]) .search-note') || {}).textContent || ''`);
  const fits = () => evaluate(`document.documentElement.scrollWidth <= window.innerWidth`);
  const desktop = () => send('Emulation.setDeviceMetricsOverride', { width: 1280, height: 900, deviceScaleFactor: 1, mobile: false });
  const phone = () => send('Emulation.setDeviceMetricsOverride', { width: 360, height: 740, deviceScaleFactor: 2, mobile: true });

  await send('Page.enable');
  await send('Runtime.enable');
  await desktop();
  check('the administrator signs in', await signIn(adminPassword));

  // ---- what is searched: folders named in Russian (Latin on disk), two
  // recordings, a file deep inside, and a private folder of the administrator.
  const made = await evaluate(`(async () => {
    const post = (url, body) => fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }).then((r) => r.json());
    const put = (dir, name, body) => fetch('/api/upload?dir=' + encodeURIComponent(dir) + '&name=' + encodeURIComponent(name), { method: 'PUT', body }).then((r) => r.status);
    // Three seconds of a quiet tone as a WAV file.
    const rate = 8000, n = rate * 3, wav = new DataView(new ArrayBuffer(44 + n * 2));
    const text = (at, s) => [...s].forEach((c, i) => wav.setUint8(at + i, c.charCodeAt(0)));
    text(0, 'RIFF'); wav.setUint32(4, 36 + n * 2, true); text(8, 'WAVEfmt '); wav.setUint32(16, 16, true); wav.setUint16(20, 1, true); wav.setUint16(22, 1, true);
    wav.setUint32(24, rate, true); wav.setUint32(28, rate * 2, true); wav.setUint16(32, 2, true); wav.setUint16(34, 16, true); text(36, 'data'); wav.setUint32(40, n * 2, true);
    for (let i = 0; i < n; i++) wav.setInt16(44 + i * 2, Math.round(Math.sin(i / 6) * 900), true);
    const music = (await post('/api/mkdir', { dir: '', name: 'Музыка' })).name;
    const album = (await post('/api/mkdir', { dir: music, name: 'Альбом 2026' })).name;
    const secret = (await post('/api/mkdir', { dir: '', name: 'Секрет' })).name;
    const codes = [
      await put(music, 'Julia - Песня.wav', wav.buffer),
      await put(music, 'Julian Cope.wav', wav.buffer),
      await put(music + '/' + album, 'juliet notes.txt', 'notes'),
      await put(secret, 'julia-secret.txt', 'secret'),
    ];
    const marked = await post('/api/private', { path: secret, private: true });
    return { music, album, secret, codes, marked };
  })()`);
  check('the test files are in place', made.codes.every((c) => c === 200) && made.marked.ok === true, JSON.stringify(made));
  await reload();
  await waitFor(`document.querySelectorAll('.row .count-chip').length >= 2`, 'the list with the totals');

  console.log('== folder totals in the list');
  const rowOf = (label) => evaluate(`(() => { const r = [...document.querySelectorAll('.list .row')].find((r) => (r.querySelector('.name') || {}).textContent === ${JSON.stringify(label)}); if (!r) return null;
    const chip = r.querySelector('.count-chip'); const size = r.querySelector('.c-size');
    return { chip: chip ? chip.textContent : null, title: chip ? chip.title : null, chipColor: chip ? getComputedStyle(chip).backgroundColor : null,
      size: size.textContent, sizeFont: getComputedStyle(size).fontSize + ' ' + getComputedStyle(size).fontWeight, sizeShown: getComputedStyle(size).display !== 'none',
      sub: (r.querySelector('.sub') || {}).textContent, subShown: getComputedStyle(r.querySelector('.sub')).display !== 'none' }; })()`);
  const music = await rowOf('Музыка');
  check('a folder shows the number of files in a chip, the folders inside included', music?.chip === '3 files', JSON.stringify(music));
  check('the chip is green and says what the number is', music?.chipColor === 'rgb(17, 122, 62)' && music?.title === 'Files in this folder, the folders inside it included', JSON.stringify(music));
  check('the Size column holds the size of the folder instead of a dash', /^\d+(\.\d+)? KB$/.test(music?.size || '') && music.sizeShown, music?.size);
  const fileFont = await evaluate(`(() => { location.hash = '#/' + encodeURIComponent(${JSON.stringify(made.music)}); return true; })()`);
  await waitFor(`[...document.querySelectorAll('.list .row .name')].some((n) => n.textContent === 'Julian Cope.wav')`, 'the folder with the recordings');
  const fileSize = await evaluate(`(() => { const r = [...document.querySelectorAll('.list .row')].find((r) => (r.querySelector('.name') || {}).textContent === 'Julian Cope.wav'); const s = r.querySelector('.c-size'); return getComputedStyle(s).fontSize + ' ' + getComputedStyle(s).fontWeight; })()`);
  check('in the same plain font as the size of a file', fileFont && music?.sizeFont === fileSize, `${music?.sizeFont} / ${fileSize}`);
  const album = await rowOf('Альбом 2026');
  check('a folder inside counts its own files', album?.chip === '1 file' && album?.size === '5 B', JSON.stringify(album));
  await evaluate(`location.hash = '#/'`);
  await waitFor(`[...document.querySelectorAll('.list .row .name')].some((n) => n.textContent === 'Музыка')`, 'the top folder');
  const empty = await rowOf('Default');
  check('an empty folder shows zero', empty?.chip === '0 files' && empty?.size === '0 B', JSON.stringify(empty));
  await shot('totals-desktop.png');

  console.log('== the search box');
  const place = await evaluate(`(() => { const top = document.querySelector('header.top').getBoundingClientRect(); const box = document.querySelector('.search-input').getBoundingClientRect();
    const brand = document.querySelector('header.top').firstElementChild.getBoundingClientRect(); const user = document.querySelector('header.top').lastElementChild.getBoundingClientRect();
    return { middle: Math.abs((box.left + box.right) / 2 - (top.left + top.right) / 2), width: box.width, between: box.left > brand.right && box.right < user.left, inside: box.top >= top.top && box.bottom <= top.bottom }; })()`);
  check('stands in the middle of the header, between the name and the user', place.middle < 40 && place.between && place.inside && place.width > 300, JSON.stringify(place));
  check('says what it searches', (await evaluate(`document.querySelector('.search-input').placeholder`)) === 'Search by name');
  await type('j');
  await sleep(600);
  check('one letter does not search yet', (await hits()).length === 0);
  await type('jul');
  check('hits come while typing', await waitFor(`document.querySelectorAll('.search-panel:not([hidden]) .hit').length === 4`, 'four hits'), JSON.stringify(await hits()));
  let found = await hits();
  check('the administrator finds everything, the private file too', found.map((h) => h.name).sort().join() === 'Julian Cope.wav,julia-secret.txt,juliet notes.txt,Julia - Песня.wav'.split(',').sort().join(), JSON.stringify(found));
  check('the found letters are marked', found.find((h) => h.name === 'Julian Cope.wav')?.marks === 'Jul', JSON.stringify(found));
  check('a hit says where it lies, in the names people see', found.find((h) => h.name === 'juliet notes.txt')?.where.startsWith('Files / Музыка / Альбом 2026 · '), JSON.stringify(found));
  check('recordings can be listened to, other files cannot', found.filter((h) => h.play).map((h) => h.name).sort().join() === 'Julia - Песня.wav,Julian Cope.wav', JSON.stringify(found));
  await shot('search-desktop.png');
  await type('песня');
  await waitFor(`document.querySelectorAll('.search-panel:not([hidden]) .hit').length === 1`, 'one hit');
  found = await hits();
  check('a name in Russian is found though the disk holds Latin letters', found[0]?.name === 'Julia - Песня.wav' && found[0]?.marks === 'Песня', JSON.stringify(found));
  await type('qqzz');
  check('nothing found is said plainly', await waitFor(`(document.querySelector('.search-panel:not([hidden]) .search-note') || {}).textContent === 'Nothing found.'`, 'the note'), await note());

  console.log('== listening in the list');
  await type('jul');
  await waitFor(`document.querySelectorAll('.search-panel:not([hidden]) .hit').length === 4`, 'four hits');
  const press = (name, what) => evaluate(`(() => { const r = [...document.querySelectorAll('.search-panel .hit')].find((r) => r.querySelector('.hit-name').textContent === ${JSON.stringify(name)}); r.querySelector(${JSON.stringify(what)}).click(); return true; })()`);
  await press('Julian Cope.wav', '.hit-play');
  check('a recording plays right in the list', await waitFor(`!!document.querySelector('.search-panel .hit.playing')`, 'a playing row'));
  check('the list stays open and the folder does not change', (await evaluate(`location.hash`)) !== '#/' + encodeURIComponent(made.music) && (await hits()).length === 4);
  const progress = await waitFor(`(() => { const p = document.querySelector('.hit.playing .hit-progress'); return !!p && parseFloat(getComputedStyle(p).width) > 0; })()`, 'the progress line', 5000);
  check('a line shows how far it is', progress);
  await press('Julia - Песня.wav', '.hit-play');
  await sleep(400);
  found = await hits();
  check('another recording takes over: one sound at a time', found.filter((h) => h.playing).map((h) => h.name).join() === 'Julia - Песня.wav', JSON.stringify(found));
  await press('Julia - Песня.wav', '.hit-play');
  await sleep(300);
  const paused = await evaluate(`(() => { const b = document.querySelector('.hit.playing .hit-play'); return !!b && b.dataset.sounding === 'false' && b.title === S.player_play; })()`);
  check('the same button pauses it, and offers to go on', paused);

  console.log('== going to the folder');
  await press('juliet notes.txt', '.hit-go');
  const target = '#/' + [made.music, made.album].map(encodeURIComponent).join('/');
  check('"Go to folder" opens the folder of the file', await waitFor(`location.hash === ${JSON.stringify(target)} && [...document.querySelectorAll('.list .row .name')].some((n) => n.textContent === 'juliet notes.txt')`, 'the folder'), await evaluate(`location.hash`));
  check('the list of hits closes', await evaluate(`document.querySelector('.search-panel').hidden`));
  check('the file is pointed out in the list', await waitFor(`(() => { const r = document.querySelector('.list .row.flash'); return !!r && r.querySelector('.name').textContent === 'juliet notes.txt'; })()`, 'the flashed row', 4000));
  await shot('search-went-to-folder.png');
  await type('jul');
  await waitFor(`document.querySelectorAll('.search-panel:not([hidden]) .hit').length === 4`, 'four hits');
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
  check('Esc closes the list', await waitFor(`document.querySelector('.search-panel').hidden`, 'the closed list', 3000));

  console.log('== a user and a private folder');
  await signOut();
  check('a user signs in', await signIn(pin));
  await type('jul');
  check('a user gets three hits', await waitFor(`document.querySelectorAll('.search-panel:not([hidden]) .hit').length === 3`, 'three hits'), JSON.stringify(await hits()));
  check('the private file of the administrator is not among them', !(await hits()).some((h) => h.name.includes('secret')));
  check('nor is the private folder in the list', !(await evaluate(`[...document.querySelectorAll('.list .row .name')].map((n) => n.textContent).join('|')`)).includes('Секрет'));
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });

  console.log('== on a phone');
  await phone();
  await reload();
  await waitFor(`document.querySelectorAll('.row .count-chip').length >= 2`, 'the list on a phone');
  check('the box is folded into a button', await evaluate(`getComputedStyle(document.querySelector('.search')).display === 'none' && getComputedStyle(document.querySelector('.search-toggle')).display !== 'none'`));
  const small = await rowOf('Музыка');
  check('a folder row keeps the chip and tells the size under the name', small?.chip === '3 files' && !small.sizeShown && small.subShown && /^Folder · \d+(\.\d+)? KB · /.test(small.sub), JSON.stringify(small));
  check('the list fits the screen', await fits());
  await shot('totals-phone.png');
  await evaluate(`document.querySelector('.search-toggle').click()`);
  check('the button opens the box', await waitFor(`getComputedStyle(document.querySelector('.search')).display !== 'none' && document.activeElement === document.querySelector('.search-input')`, 'the open box', 3000));
  await type('jul');
  await waitFor(`document.querySelectorAll('.search-panel:not([hidden]) .hit').length === 3`, 'three hits');
  const narrow = await evaluate(`(() => { const p = document.querySelector('.search-panel').getBoundingClientRect(); return { left: p.left, right: p.right, tools: [...document.querySelectorAll('.hit-go')].every((b) => { const r = b.getBoundingClientRect(); return r.right <= 360 && r.width >= 36; }) }; })()`);
  const signs = await evaluate(`(() => { const i = document.querySelector('.search-input').getBoundingClientRect(); return ['.search-ico', '.search-clear'].every((s) => { const r = document.querySelector(s).getBoundingClientRect(); const mid = (r.top + r.bottom) / 2; return r.height > 0 && Math.abs(mid - (i.top + i.bottom) / 2) < 3 && r.left >= i.left && r.right <= i.right; }); })()`);
  check('the magnifier and the cross stay inside the input', signs);
  check('the hits fit the screen with their buttons', (await fits()) && narrow.left >= 0 && narrow.right <= 360 && narrow.tools, JSON.stringify(narrow));
  await shot('search-phone.png');
  await press('Julian Cope.wav', '.hit-go');
  check('going to the folder works on a phone', await waitFor(`location.hash === ${JSON.stringify('#/' + encodeURIComponent(made.music))} && !!document.querySelector('.list .row.flash')`, 'the folder on a phone'));

  console.log('== every language');
  for (const lang of ['en', 'ru', 'uk', 'es', 'fr', 'it', 'de']) {
    await evaluate(`document.cookie = 'fs_lang=${lang}; Max-Age=600; Path=/; SameSite=Lax'`);
    await evaluate(`location.hash = '#/'`);
    await reload();
    await waitFor(`typeof S === 'object' && S.lang === '${lang}' && document.querySelectorAll('.row .count-chip').length >= 2`, 'the page in ' + lang);
    await evaluate(`document.querySelector('.search-toggle').click()`);
    await type('jul');
    await waitFor(`document.querySelectorAll('.search-panel:not([hidden]) .hit').length === 3`, 'hits in ' + lang);
    const seen = await evaluate(`(() => { const chips = [...document.querySelectorAll('.row .count-chip')].map((c) => c.textContent); const text = document.querySelector('header.top').innerText + ' ' + document.querySelector('.search-input').placeholder + ' ' + [...document.querySelectorAll('.hit-go')].map((b) => b.title).join(' ') + ' ' + chips.join(' ');
      return { chips, go: document.querySelector('.hit-go').title, own: document.querySelector('.search-input').placeholder === S.search_placeholder && document.querySelector('.hit-go').title === S.search_go, bad: /undefined|\\{n\\}|\\[object/.test(text) }; })()`);
    // "file" is the Italian word too.
    const english = lang === 'en' || (seen.go !== 'Go to folder' && (lang === 'it' || !seen.chips.some((c) => / files?$/.test(c))));
    check(`${lang}: own texts, nothing left in English or unfilled (${seen.chips.join(', ')}; ${seen.go})`, seen.own && !seen.bad && english && (await fits()), JSON.stringify(seen));
    if (lang === 'ru' || lang === 'de') await shot(`search-phone-${lang}.png`);
  }
  await desktop();
  await evaluate(`document.cookie = 'fs_lang=ru; Max-Age=600; Path=/; SameSite=Lax'`);
  await reload();
  await waitFor(`typeof S === 'object' && S.lang === 'ru' && document.querySelectorAll('.row .count-chip').length >= 2`, 'the Russian page');
  await type('jul');
  await waitFor(`document.querySelectorAll('.search-panel:not([hidden]) .hit').length === 3`, 'hits');
  await shot('search-desktop-ru.png');
  socket.close();
} catch (e) {
  failed++;
  console.log('  FAIL ' + (e.stack || e.message));
} finally {
  chrome.kill();
  await sleep(800);
  try {
    rmSync(profile, { recursive: true, force: true });
  } catch { /* Chrome may still hold a file for a moment */ }
}
console.log(failed ? `\nfailed: ${failed}` : '\nall checks passed');
process.exit(failed ? 1 : 0);
