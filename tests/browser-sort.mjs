// Checks in a headless Chrome: the list is sorted by a click on a column
// header (name, size, date; a second click turns the order round; the
// choice is remembered), the main page tells how much the whole storage
// holds, and the search finds a name written in the other alphabet or typed
// with the wrong keyboard layout. All of it also on a phone and in every
// language.
//
//   node tests/browser-sort.mjs <base-url> <admin-password> <shots-dir> <storage-dir>
//
// The server must be set up and its storage empty apart from Default. The
// test puts its files straight into the storage folder, the way a person
// copies them there with Explorer.
// Environment: CHROME (path to chrome.exe).

import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [base, adminPassword, shotsDir, storage] = process.argv.slice(2);
if (!base || !adminPassword || !shotsDir || !storage) {
  console.error('usage: node tests/browser-sort.mjs <base-url> <admin-password> <shots-dir> <storage-dir>');
  process.exit(2);
}
const chromePath = process.env.CHROME || 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const port = 9344;
const profile = mkdtempSync(join(tmpdir(), 'fserver-chrome-'));
mkdirSync(shotsDir, { recursive: true });

const chrome = spawn(chromePath, [
  '--headless=new', `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--mute-audio', '--window-size=1280,900', '--lang=en-US', 'about:blank',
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

// ---- the storage: names in two alphabets, sizes and dates that differ.
const put = (path, size, year) => {
  writeFileSync(join(storage, path), Buffer.alloc(size, 7));
  const at = new Date(Date.UTC(year, 5, 15, 12));
  utimesSync(join(storage, path), at, at);
};
mkdirSync(join(storage, 'Музыка'), { recursive: true });
mkdirSync(join(storage, 'Docs'), { recursive: true });
put('Музыка/Глубокий Смысл.mp3', 3000, 2019);
put('Docs/smysl zhizni.txt', 500, 2019);
put('Docs/Борщ рецепт.pdf', 90000, 2019);
put('alpha.txt', 10, 2020);
put('beta.txt', 5000, 2024);
put('gamma.txt', 200, 2022);
utimesSync(join(storage, 'Музыка'), new Date(Date.UTC(2021, 5, 15)), new Date(Date.UTC(2021, 5, 15)));
utimesSync(join(storage, 'Docs'), new Date(Date.UTC(2023, 5, 15)), new Date(Date.UTC(2023, 5, 15)));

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
    await send('Page.navigate', { url: base + '/' });
    await waitFor(`!!document.querySelector('.pin-input')`, 'the sign-in page');
    await evaluate(`(() => { const i = document.querySelector('.pin-input'); i.value = ${JSON.stringify(secret)}; i.form.requestSubmit(); })()`);
    return waitFor(`!!document.querySelector('.list')`, 'the list');
  };
  // The page as it is before a reload carries a mark, so that a wait does not take the old page for the new one.
  const counted = `!window.leaving && document.querySelectorAll('.row .count-chip').length >= 3 && !!document.querySelector('.total')`;
  const reload = async () => {
    await evaluate(`window.leaving = true`);
    await send('Page.reload');
  };
  const order = () => evaluate(`[...document.querySelectorAll('.list .row[data-name] .name')].map((n) => n.textContent).join(' | ')`);
  const head = () => evaluate(`[...document.querySelectorAll('.sort-btn')].map((b) => ({ by: b.dataset.sort, dir: b.dataset.dir || '', pressed: b.getAttribute('aria-pressed'),
    arrow: !!b.querySelector('.sort-ico svg'), title: b.title, label: b.getAttribute('aria-label'), text: b.textContent, shown: b.getBoundingClientRect().width > 0 }))`);
  const click = (by) => evaluate(`document.querySelector('.sort-btn[data-sort="${by}"]').click()`);
  const type = async (text) => {
    await evaluate(`(() => { const i = document.querySelector('.search-input'); i.focus(); i.value = ${JSON.stringify(text)}; i.dispatchEvent(new Event('input', { bubbles: true })); })()`);
  };
  // Waits until the hits belong to the query, then tells them.
  const found = async (text, count) => {
    // What is on the screen from the query before is marked as old.
    await evaluate(`document.querySelectorAll('.search-panel .hit, .search-panel .search-note').forEach((e) => { e.dataset.old = '1'; })`);
    await type(text);
    await waitFor(`(() => { const p = document.querySelector('.search-panel:not([hidden])'); return !!p && !p.querySelector('[data-old]') && p.querySelectorAll('.hit').length === ${count} && (${count} > 0 || !!p.querySelector('.search-note')); })()`,
      `${count} hits for ${text}`, 6000);
    return evaluate(`[...document.querySelectorAll('.search-panel:not([hidden]) .hit')].map((r) => r.querySelector('.hit-name').textContent + ' [' + [...r.querySelectorAll('mark')].map((m) => m.textContent).join('|') + ']').join(' ; ')`);
  };
  const fits = () => evaluate(`document.documentElement.scrollWidth <= window.innerWidth`);
  const desktop = () => send('Emulation.setDeviceMetricsOverride', { width: 1280, height: 900, deviceScaleFactor: 1, mobile: false });
  const phone = () => send('Emulation.setDeviceMetricsOverride', { width: 360, height: 740, deviceScaleFactor: 2, mobile: true });

  await send('Page.enable');
  await send('Runtime.enable');
  await desktop();
  check('the administrator signs in', await signIn(adminPassword));
  check('what was copied into the storage is counted', await waitFor(counted, 'the totals'));

  console.log('== the whole storage on the main page');
  const total = await evaluate(`(() => { const t = document.querySelector('.files-head .total'); return t ? { chip: t.querySelector('.count-chip').textContent, size: t.querySelector('.total-size').textContent, title: t.title,
    right: t.getBoundingClientRect().right <= document.querySelector('.files-head').getBoundingClientRect().right + 1, sizeFont: getComputedStyle(t.querySelector('.total-size')).fontWeight } : null; })()`);
  check('the number of all files stands in a chip', total?.chip === '6 files', JSON.stringify(total));
  check('the space they take stands next to it in the plain font', total?.size === '96.4 KB' && total.sizeFont === '400' && total.right, JSON.stringify(total));
  check('a hint says what the numbers are', total?.title === 'All files in the storage and the space they take', total?.title);

  console.log('== sorting');
  check('by name at first: folders, then files, A to Z', (await order()) === 'Default | Docs | Музыка | alpha.txt | beta.txt | gamma.txt', await order());
  let heads = await head();
  check('the Name header shows the order with an arrow, the others offer to sort',
    heads.length === 3 && heads[0].dir === 'asc' && heads[0].arrow && heads[0].pressed === 'true' && heads[0].title === 'Ascending order'
    && !heads[1].arrow && heads[1].pressed === 'false' && heads[1].title === 'Sort by this column' && heads[2].title === 'Sort by this column', JSON.stringify(heads));
  await click('size');
  check('a click on Size: the biggest first, folders and files together', (await order()) === 'Docs | beta.txt | Музыка | gamma.txt | alpha.txt | Default', await order());
  heads = await head();
  check('the arrow moves to Size and points down', heads[1].dir === 'desc' && heads[1].arrow && !heads[0].arrow && heads[1].title === 'Descending order' && heads[1].label === 'Size: Descending order', JSON.stringify(heads));
  check('the header that was clicked keeps the keyboard focus', await evaluate(`document.activeElement === document.querySelector('.sort-btn[data-sort="size"]')`));
  await shot('sort-desktop.png');
  await click('size');
  check('a second click: the smallest first', (await order()) === 'Default | alpha.txt | gamma.txt | Музыка | beta.txt | Docs', await order());
  await click('date');
  check('a click on Modified: the newest first', (await order()) === 'Default | beta.txt | Docs | gamma.txt | Музыка | alpha.txt', await order());
  await click('date');
  check('a second click: the oldest first', (await order()) === 'alpha.txt | Музыка | gamma.txt | Docs | beta.txt | Default', await order());
  await click('name');
  await click('name');
  check('by name, Z to A: folders stay on top, Default first', (await order()) === 'Default | Музыка | Docs | gamma.txt | beta.txt | alpha.txt', await order());
  await click('size');
  await reload();
  await waitFor(counted, 'the list after a reload');
  check('the order is remembered after a reload', (await order()) === 'Docs | beta.txt | Музыка | gamma.txt | alpha.txt | Default' && (await head())[1].dir === 'desc', await order());
  await evaluate(`location.hash = '#/Docs'`);
  await waitFor(`[...document.querySelectorAll('.list .row .name')].some((n) => n.textContent === 'smysl zhizni.txt')`, 'the folder');
  check('and holds in another folder', (await order()) === 'Борщ рецепт.pdf | smysl zhizni.txt', await order());
  check('inside a folder the total of the storage is not shown', await evaluate(`!document.querySelector('.total')`));
  await evaluate(`location.hash = '#/'`);
  await waitFor(counted, 'the main page');

  console.log('== the search understands the other alphabet');
  // One query is asked once: the page does not ask again for what it shows already.
  const both = 'smysl zhizni.txt [smysl] ; Глубокий Смысл.mp3 [Смысл]';
  let got = await found('smysl', 2);
  check('Latin letters find a Russian name', got === both, got);
  got = await found('smisl', 2);
  check('in the other spelling too', got === both, got);
  got = await found('смысл', 2);
  check('Russian letters find a Latin name', got === both, got);
  got = await found('cvsck', 2);
  check('the wrong keyboard layout is understood', got === both, got);
  got = await found('borsch', 1);
  check('other spellings of one sound fit', got === 'Борщ рецепт.pdf [Борщ]', got);
  got = await found('borsh recept', 1);
  check('several words, each spelled its own way', got === 'Борщ рецепт.pdf [Борщ|рецепт]', got);
  got = await found('muzyka', 1);
  check('a folder is found the same way', got === 'Музыка [Музыка]', got);
  got = await found('smusl', 0);
  check('another word finds nothing', got === '', got);
  await found('smysl', 2);
  await shot('search-translit.png');
  await evaluate(`document.querySelector('.search-clear').click()`);

  console.log('== on a phone');
  await phone();
  await reload();
  await waitFor(counted, 'the list on a phone');
  heads = await head();
  check('the three headers are there to tap', heads.length === 3 && heads.every((b) => b.shown) && heads[1].dir === 'desc', JSON.stringify(heads));
  const tap = await evaluate(`[...document.querySelectorAll('.sort-btn')].every((b) => b.getBoundingClientRect().height >= 36)`);
  check('each is tall enough for a finger', tap);
  await click('date');
  check('a tap sorts', (await order()) === 'Default | beta.txt | Docs | gamma.txt | Музыка | alpha.txt', await order());
  check('the total of the storage is shown', await evaluate(`(() => { const t = document.querySelector('.total'); const r = t.getBoundingClientRect(); return r.width > 0 && r.right <= 360 && t.textContent.includes('6 files'); })()`));
  check('the page fits the screen', await fits());
  await shot('sort-phone.png');

  console.log('== every language');
  for (const lang of ['en', 'ru', 'uk', 'es', 'fr', 'it', 'de']) {
    await evaluate(`document.cookie = 'fs_lang=${lang}; Max-Age=600; Path=/; SameSite=Lax'`);
    await reload();
    await waitFor(`typeof S === 'object' && S.lang === '${lang}' && ${counted}`, 'the page in ' + lang);
    const seen = await evaluate(`(() => { const b = [...document.querySelectorAll('.sort-btn')]; const row = document.querySelector('.list-head').getBoundingClientRect(); const t = document.querySelector('.total');
      return { texts: b.map((x) => x.textContent).join(' / '), titles: b.map((x) => x.title).join(' / '), total: t.title,
        own: b[0].title === S.sort_by && b[2].title === S.sort_down && t.title === S.total_title && b[1].textContent === S.col_size,
        inside: b.every((x) => { const r = x.getBoundingClientRect(); return r.left >= row.left && r.right <= row.right + 1; }),
        apart: b[0].getBoundingClientRect().right <= b[1].getBoundingClientRect().left && b[1].getBoundingClientRect().right <= b[2].getBoundingClientRect().left,
        bad: /undefined|\\{n\\}/.test(b.map((x) => x.title).join(' ') + t.title + t.textContent) }; })()`);
    const english = lang === 'en' || (seen.titles !== 'Sort by this column / Sort by this column / Descending order' && seen.total !== 'All files in the storage and the space they take');
    check(`${lang}: own texts, the headers fit side by side (${seen.texts})`, seen.own && seen.inside && seen.apart && !seen.bad && english && (await fits()), JSON.stringify(seen));
    if (lang === 'ru' || lang === 'de') await shot(`sort-phone-${lang}.png`);
  }
  await desktop();
  await evaluate(`document.cookie = 'fs_lang=ru; Max-Age=600; Path=/; SameSite=Lax'`);
  await reload();
  await waitFor(`typeof S === 'object' && S.lang === 'ru' && ${counted}`, 'the Russian page');
  await shot('sort-desktop-ru.png');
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
