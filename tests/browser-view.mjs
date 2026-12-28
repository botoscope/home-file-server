// Checks in a headless Chrome: the tree of folders at the side (plus signs,
// a click goes there, the way to the open folder opens by itself), the
// subfolders of a list shown as a tree, a person's own order of a folder
// made by dragging rows (mouse, finger, keyboard), and the pages of a long
// folder. All of it also on a phone and in every language.
//
//   node tests/browser-view.mjs <base-url> <admin-password> <user-pin> <shots-dir> <storage-dir>
//
// The server must be set up, have one more person with that PIN, and its
// storage must be empty apart from Default. The test puts its files
// straight into the storage folder, the way a person copies them there
// with Explorer.
// Environment: CHROME (path to chrome.exe).

import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [base, adminPassword, userPin, shotsDir, storage] = process.argv.slice(2);
if (!base || !adminPassword || !userPin || !shotsDir || !storage) {
  console.error('usage: node tests/browser-view.mjs <base-url> <admin-password> <user-pin> <shots-dir> <storage-dir>');
  process.exit(2);
}
const chromePath = process.env.CHROME || 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const port = 9345;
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
  console.log(`${ok ? '  ok  ' : '  FAIL'} ${name}${detail ? ' :: ' + String(detail).slice(0, 400) : ''}`);
};

// ---- the storage: folders in folders, a few files, one long folder.
for (const dir of ['Music/Rock/Live/2019', 'Music/Rock/Studio', 'Music/Jazz', 'Docs/Work/Reports', 'Photos', 'Big']) {
  mkdirSync(join(storage, dir), { recursive: true });
}
const put = (path, size) => writeFileSync(join(storage, path), Buffer.alloc(size, 7));
put('alpha.txt', 10);
put('beta.txt', 5000);
put('gamma.txt', 200);
put('Music/Rock/Live/song.mp3', 3000);
put('Docs/note.txt', 40);
const two = (n) => String(n).padStart(2, '0');
for (let n = 1; n <= 45; n++) put(`Big/f${two(n)}.txt`, n);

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
      try {
        if (await evaluate(expression)) return true;
      } catch (e) {
        // The page is between two loads: ask again.
        if (!/navigated|closed|context/i.test(e.message)) throw e;
      }
      await sleep(120);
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
  const signOut = async () => {
    await evaluate(`fetch('/api/logout', { method: 'POST', credentials: 'same-origin' }).then(() => true)`);
  };
  // The page as it is before a reload carries a mark, so that a wait does not take the old page for the new one.
  const reload = async () => {
    await evaluate(`window.leaving = true`);
    await send('Page.reload');
  };
  const fresh = (expression) => `!window.leaving && (${expression})`;
  const hasRow = (name) => `[...document.querySelectorAll('.list .row[data-name]')].some((r) => r.dataset.name === ${JSON.stringify(name)})`;
  const go = async (hash, name) => {
    await evaluate(`location.hash = ${JSON.stringify(hash)}`);
    return waitFor(hasRow(name), 'the folder ' + hash);
  };
  // The rows of the list, top to bottom; a subfolder row is marked by its depth.
  const rows = () => evaluate(`[...document.querySelectorAll('.list .row:not(.list-head)')].map((r) => r.dataset.sub
    ? '>'.repeat(Number(r.style.getPropertyValue('--depth'))) + r.querySelector('.name').textContent
    : r.querySelector('.name').textContent).join(' | ')`);
  const top = () => evaluate(`[...document.querySelectorAll('.list .row[data-name] .name')].map((n) => n.textContent).join(' | ')`);
  // The tree at the side: depth, name, the plus or minus sign, the open folder.
  const side = () => evaluate(`[...document.querySelectorAll('.tree .tree-row')].map((r) => { const p = r.querySelector('button.tree-plus');
    return '>'.repeat(Number(r.style.getPropertyValue('--depth'))) + r.querySelector('.tree-name').textContent
      + (p ? (p.getAttribute('aria-expanded') === 'true' ? '[-]' : '[+]') : '') + (r.classList.contains('current') ? '*' : ''); }).join(' | ')`);
  const box = (selector) => evaluate(`(() => { const e = document.querySelector(${JSON.stringify(selector)}); if (!e) return null; e.scrollIntoView({ block: 'nearest' });
    const r = e.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2, top: r.top, bottom: r.bottom, left: r.left, right: r.right, width: r.width, height: r.height }; })()`);
  const rowSel = (name) => `.list .row[data-name="${name}"]`;
  const mouse = (type, x, y, down) => send('Input.dispatchMouseEvent', { type, x, y, button: type === 'mouseMoved' ? (down ? 'left' : 'none') : 'left', buttons: down ? 1 : 0, clickCount: 1 });
  // Takes a row by its handle and carries it; `to` tells where the pointer goes: { x, y }.
  const grab = async (name) => {
    const g = await box(rowSel(name) + ' .grip');
    await mouse('mouseMoved', g.x, g.y, false);
    await mouse('mousePressed', g.x, g.y, true);
    await mouse('mouseMoved', g.x + 3, g.y + 6, true);
    return g;
  };
  const carry = async (x, y) => {
    await mouse('mouseMoved', x, y - 2, true);
    await mouse('mouseMoved', x, y, true);
  };
  const release = (x, y) => mouse('mouseReleased', x, y, false);
  const dragBefore = async (name, before) => {
    const g = await grab(name);
    const b = await box(rowSel(before));
    await carry(g.x, b.top + 4);
    await release(g.x, b.top + 4);
  };
  const fits = () => evaluate(`document.documentElement.scrollWidth <= window.innerWidth`);
  const desktop = (width = 1280) => send('Emulation.setDeviceMetricsOverride', { width, height: 900, deviceScaleFactor: 1, mobile: false });
  const phone = () => send('Emulation.setDeviceMetricsOverride', { width: 360, height: 740, deviceScaleFactor: 2, mobile: true });
  const pressed = (selector) => evaluate(`(() => { const b = document.querySelector(${JSON.stringify(selector)}); return b ? b.getAttribute('aria-pressed') : null; })()`);
  const click = (selector) => evaluate(`document.querySelector(${JSON.stringify(selector)}).click()`);
  const pagerState = () => evaluate(`(() => { const p = document.querySelector('.pager[data-where="bottom"]'); if (!p) return null;
    return { count: document.querySelectorAll('.pager').length, buttons: [...p.querySelectorAll('.pager-btn:not(.step)')].map((b) => b.textContent + (b.classList.contains('on') ? '*' : '')).join(' '),
      range: p.querySelector('.pager-range').textContent, prev: p.querySelector('.pager-btn.step').disabled, next: [...p.querySelectorAll('.pager-btn.step')].pop().disabled }; })()`);

  await send('Page.enable');
  await send('Runtime.enable');
  await desktop();
  check('the administrator signs in', await signIn(adminPassword));
  check('what was copied into the storage is in the tree at the side',
    await waitFor(`[...document.querySelectorAll('.tree .tree-row')].length === 6 && document.querySelectorAll('.tree button.tree-plus').length === 2 && ${hasRow('gamma.txt')}`, 'the tree'));

  console.log('== the tree of folders at the side');
  check('the top folders, Default first, a plus where there are folders inside; the open place is marked',
    (await side()) === 'Files* | Default | Big | Docs[+] | Music[+] | Photos', await side());
  const sideBox = await box('.side');
  const mainBox = await box('#main');
  check('it stands at the left of the list, the list keeps its room', sideBox.left >= 0 && sideBox.right <= mainBox.left + 1 && sideBox.width >= 240 && mainBox.width >= 700 && (await fits()),
    JSON.stringify({ side: sideBox, main: mainBox }));
  await click('.tree-plus[data-path="Music"]');
  await waitFor(`[...document.querySelectorAll('.tree .tree-name')].some((n) => n.textContent === 'Jazz')`, 'the folders inside Music');
  check('a plus shows the folders inside without leaving the page', (await side()) === 'Files* | Default | Big | Docs[+] | Music[-] | >Jazz | >Rock[+] | Photos'
    && (await evaluate(`location.hash === '' || location.hash === '#/'`)), await side());
  check('the sign that was pressed keeps the keyboard focus', await evaluate(`document.activeElement === document.querySelector('.tree-plus[data-path="Music"]')`));
  await click('.tree-link[href="#/Music/Rock"]');
  await waitFor(hasRow('Live'), 'the folder Rock');
  await waitFor(`!!document.querySelector('.tree-row.current .tree-link[href="#/Music/Rock"]')`, 'the mark in the tree');
  check('a click on a name goes to that folder and marks it', (await side()) === 'Files | Default | Big | Docs[+] | Music[-] | >Jazz | >Rock[+]* | Photos', await side());
  await click('.tree-plus[data-path="Music"]');
  check('a minus hides the folders inside', (await side()) === 'Files | Default | Big | Docs[+] | Music[+] | Photos', await side());
  await evaluate(`location.hash = '#/Music/Rock/Live/2019'`);
  await waitFor(`!!document.querySelector('.tree-row.current .tree-link[href="#/Music/Rock/Live/2019"]')`, 'the way in the tree');
  check('the way to a folder opened by its address opens by itself',
    (await side()) === 'Files | Default | Big | Docs[+] | Music[-] | >Jazz | >Rock[-] | >>Live[-] | >>>2019* | >>Studio | Photos', await side());
  await shot('view-tree-side.png');
  await evaluate(`location.hash = '#~settings'`);
  await waitFor(`!!document.querySelector('input[name="page_size"]')`, 'the settings');
  await sleep(300);
  check('the tree stays on the settings page, with no folder marked',
    (await side()) === 'Files | Default | Big | Docs[+] | Music[-] | >Jazz | >Rock[-] | >>Live[-] | >>>2019 | >>Studio | Photos', await side());
  await click('.tree-plus[data-path="Music"]');
  await click('.tree-link[href="#/"]');
  await waitFor(hasRow('gamma.txt'), 'the main page');

  console.log('== subfolders as a tree in the list');
  check('at first the list is flat', (await rows()) === 'Default | Big | Docs | Music | Photos | alpha.txt | beta.txt | gamma.txt' && (await pressed('.tree-toggle')) === 'false', await rows());
  await click('.tree-toggle');
  await waitFor(`document.querySelectorAll('.list .sub-row').length === 7`, 'the subfolders');
  const nested = 'Default | Big | Docs | >Work | >>Reports | Music | >Jazz | >Rock | >>Live | >>>2019 | >>Studio | Photos | alpha.txt | beta.txt | gamma.txt';
  check('the switch puts every subfolder under its folder, all the way down', (await rows()) === nested && (await pressed('.tree-toggle')) === 'true', await rows());
  const shifts = await evaluate(`['Music/Rock', 'Music/Rock/Live', 'Music/Rock/Live/2019'].map((p) => document.querySelector('.sub-row[data-sub="' + p + '"] .name').getBoundingClientRect().left)`);
  check('each level stands further to the right', shifts[0] < shifts[1] && shifts[1] < shifts[2] && shifts[1] - shifts[0] >= 12, JSON.stringify(shifts));
  await waitFor(`!!document.querySelector('.sub-row[data-sub="Music/Rock"] .count-chip')`, 'the totals of the subfolders');
  const live = await evaluate(`(() => { const r = document.querySelector('.sub-row[data-sub="Music/Rock"]'); return { chip: r.querySelector('.count-chip').textContent, size: r.querySelector('.c-size').textContent,
    check: !!r.querySelector('.check'), more: !!r.querySelector('.c-more button') }; })()`);
  check('a subfolder tells its files and size and is only for going there', live.chip === '1 file' && live.size === '2.93 KB' && !live.check && !live.more, JSON.stringify(live));
  await shot('view-tree-list.png');
  await click('.sub-row[data-sub="Music/Rock/Live"] .name');
  await waitFor(hasRow('song.mp3'), 'the folder Live');
  check('a click on a subfolder opens it', await evaluate(`location.hash === '#/Music/Rock/Live'`));
  await go('#/Docs', 'note.txt');
  check('the switch is for one folder: another folder is flat', (await rows()) === 'Work | note.txt' && (await pressed('.tree-toggle')) === 'false', await rows());
  await evaluate(`location.hash = '#/'`);
  await waitFor(`document.querySelectorAll('.list .sub-row').length === 7`, 'the main page with its tree');
  await reload();
  await waitFor(fresh(`document.querySelectorAll('.list .sub-row').length === 7`), 'the tree after a reload');
  check('it is remembered on the server: there after a reload', (await rows()) === nested, await rows());

  console.log('== the own order of a folder');
  await click('.own-toggle');
  await waitFor(`document.querySelectorAll('.list .grip').length === 8`, 'the handles');
  check('the switch gives every row a handle and starts from the order on the screen',
    (await rows()) === nested && (await pressed('.own-toggle')) === 'true' && (await evaluate(`!document.querySelector('.sort-btn[aria-pressed="true"]') && !document.querySelector('.sub-row .grip')`)), await rows());
  await dragBefore('gamma.txt', 'Docs');
  await waitFor(`!document.body.classList.contains('dragging')`, 'the end of the drag');
  check('a row dragged by its handle stands where it was dropped',
    (await rows()) === 'Default | Big | gamma.txt | Docs | >Work | >>Reports | Music | >Jazz | >Rock | >>Live | >>>2019 | >>Studio | Photos | alpha.txt | beta.txt', await rows());
  // A folder with its subfolders goes below the last row.
  let g = await grab('Music');
  let last = await evaluate(`(() => { const all = document.querySelectorAll('.list .row'); const r = all[all.length - 1].getBoundingClientRect(); return { y: r.bottom - 3 }; })()`);
  await carry(g.x, last.y);
  const marks = await evaluate(`({ ghost: document.querySelector('.drag-ghost') ? document.querySelector('.drag-ghost').textContent : null, dragged: document.querySelector('.row.dragged') ? document.querySelector('.row.dragged').dataset.name : null,
    after: !!document.querySelector('.row.drop-after'), body: document.body.classList.contains('dragging') })`);
  check('while dragging: the row is shown as taken, its name follows the pointer, a line shows the place', marks.ghost === 'Music' && marks.dragged === 'Music' && marks.after && marks.body, JSON.stringify(marks));
  await shot('view-drag.png');
  await release(g.x, last.y);
  const arranged = 'Default | Big | gamma.txt | Docs | >Work | >>Reports | Photos | alpha.txt | beta.txt | Music | >Jazz | >Rock | >>Live | >>>2019 | >>Studio';
  check('a folder goes to the end together with its subfolders', (await rows()) === arranged, await rows());
  g = await grab('Big');
  const d = await box(rowSel('alpha.txt'));
  await carry(g.x, d.top + 4);
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
  await release(g.x, d.top + 4);
  g = await grab('Photos');
  const aside = await box('.tree-link[href="#/Docs"]');
  await carry(aside.x, aside.y);
  const nowhere = await evaluate(`!document.querySelector('.drop-before, .drop-after')`);
  await release(aside.x, aside.y);
  check('a row let go over the tree at the side stays where it was', nowhere && (await rows()) === arranged && (await evaluate(`location.hash === '' || location.hash === '#/'`)), await rows());
  check('Escape gives the drag up: nothing moves', (await rows()) === arranged && (await evaluate(`!document.querySelector('.drag-ghost') && !document.body.classList.contains('dragging')`)), await rows());
  await evaluate(`document.querySelector('${rowSel('alpha.txt')} .grip').focus()`);
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'ArrowUp', code: 'ArrowUp', windowsVirtualKeyCode: 38 });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'ArrowUp', code: 'ArrowUp', windowsVirtualKeyCode: 38 });
  check('the arrow keys move the row with the handle in focus',
    (await top()) === 'Default | Big | gamma.txt | Docs | alpha.txt | Photos | beta.txt | Music' && (await evaluate(`document.activeElement === document.querySelector('${rowSel('alpha.txt')} .grip')`)), await top());
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'ArrowDown', code: 'ArrowDown', windowsVirtualKeyCode: 40 });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'ArrowDown', code: 'ArrowDown', windowsVirtualKeyCode: 40 });
  check('and back down', (await top()) === 'Default | Big | gamma.txt | Docs | Photos | alpha.txt | beta.txt | Music', await top());
  await sleep(400);
  await reload();
  await waitFor(fresh(`document.querySelectorAll('.list .grip').length === 8`), 'the list after a reload');
  check('the order is kept on the server: the same after a reload', (await rows()) === arranged, await rows());
  put('delta.txt', 77);
  await waitFor(hasRow('delta.txt'), 'the new file', 20000);
  check('a file that came later stands at the end', (await top()) === 'Default | Big | gamma.txt | Docs | Photos | alpha.txt | beta.txt | Music | delta.txt', await top());
  await click('.sort-btn[data-sort="name"]');
  await waitFor(`!document.querySelector('.list .grip')`, 'the list by name');
  check('a click on a column header leaves the own order', (await top()) === 'Default | Big | Docs | Music | Photos | alpha.txt | beta.txt | delta.txt | gamma.txt'
    && (await pressed('.own-toggle')) === 'false' && (await pressed('.sort-btn[data-sort="name"]')) === 'true', await top());
  await click('.own-toggle');
  await waitFor(`document.querySelectorAll('.list .grip').length === 9`, 'the handles again');
  check('the switch brings the arrangement back', (await top()) === 'Default | Big | gamma.txt | Docs | Photos | alpha.txt | beta.txt | Music | delta.txt', await top());
  await shot('view-own-order.png');

  console.log('== every person has their own');
  await signOut();
  check('another person signs in', await signIn(userPin));
  await waitFor(hasRow('gamma.txt'), 'the list of the other person');
  check('they see the folder the usual way: by name, flat, no handles', (await rows()) === 'Default | Big | Docs | Music | Photos | alpha.txt | beta.txt | delta.txt | gamma.txt'
    && (await pressed('.own-toggle')) === 'false' && (await pressed('.tree-toggle')) === 'false', await rows());
  check('and have the tree at the side too', (await side()) === 'Files* | Default | Big | Docs[+] | Music[+] | Photos', await side());
  await signOut();
  check('the administrator comes back', await signIn(adminPassword));
  await waitFor(`document.querySelectorAll('.list .grip').length === 9`, 'the own order of the administrator');
  check('and finds their own order untouched', (await top()) === 'Default | Big | gamma.txt | Docs | Photos | alpha.txt | beta.txt | Music | delta.txt', await top());

  console.log('== the general settings of the list');
  await evaluate(`location.hash = '#~settings'`);
  await waitFor(`!!document.querySelector('input[name="page_size"]')`, 'the settings');
  const form = await evaluate(`(() => { const s = document.querySelector('.list-section'); const i = s.querySelector('input[name="page_size"]'); return { title: s.querySelector('h2').textContent, size: i.value, min: i.min, max: i.max,
    tree: s.querySelector('input[name="tree_default"]').checked, label: s.querySelector('.private-title').textContent }; })()`);
  check('the settings have a section about the list: 100 on a page, the tree off', form.title === 'List of files' && form.size === '100' && form.min === '10' && form.max === '1000' && form.tree === false
    && form.label === 'Show subfolders as a tree', JSON.stringify(form));
  await evaluate(`(() => { const i = document.querySelector('input[name="page_size"]'); i.value = '5'; i.form.requestSubmit(); })()`);
  await waitFor(`document.querySelector('.list-section .form-error').textContent !== ''`, 'the refusal');
  check('a number out of range is refused in plain words', (await evaluate(`document.querySelector('.list-section .form-error').textContent`)) === 'One page must hold from 10 to 1000 files and folders.');
  await evaluate(`(() => { const s = document.querySelector('.list-section'); s.querySelector('input[name="tree_default"]').click(); const i = s.querySelector('input[name="page_size"]'); i.value = '20'; i.form.requestSubmit(); })()`);
  await waitFor(`[...document.querySelectorAll('.toast')].some((t) => t.textContent === 'Saved')`, 'the saving');
  await reload();
  await waitFor(fresh(`!!document.querySelector('input[name="page_size"]')`), 'the settings after a reload');
  check('20 on a page and the tree for everybody are saved', await evaluate(`document.querySelector('input[name="page_size"]').value === '20' && document.querySelector('input[name="tree_default"]').checked`));
  await go('#/Docs', 'note.txt');
  await waitFor(`document.querySelectorAll('.list .sub-row').length === 1`, 'the tree by the general setting');
  check('where a person has not chosen, the general setting shows the tree', (await rows()) === 'Work | >Reports | note.txt' && (await pressed('.tree-toggle')) === 'true', await rows());
  await click('.tree-toggle');
  await waitFor(`!document.querySelector('.list .sub-row')`, 'the flat list');
  await go('#/Music', 'Rock');
  await waitFor(`document.querySelectorAll('.list .sub-row').length === 3`, 'the tree in Music');
  await go('#/Docs', 'note.txt');
  await sleep(300);
  check('a person switches it off in one folder for themselves, the others keep it', (await rows()) === 'Work | note.txt' && (await pressed('.tree-toggle')) === 'false', await rows());

  console.log('== pages of a long folder');
  await go('#/Big', 'f01.txt');
  const names = (from, to) => Array.from({ length: to - from + 1 }, (_, i) => `f${two(from + i)}.txt`).join(' | ');
  let pages = await pagerState();
  check('a folder of 45 files shows 20 of them', (await top()) === names(1, 20), await top());
  check('page buttons stand above and below the list and tell what is shown', pages?.count === 2 && pages.buttons === '1* 2 3' && pages.range === '1–20 of 45' && pages.prev && !pages.next, JSON.stringify(pages));
  await click('.pager[data-where="bottom"] .pager-btn[data-page="1"]');
  pages = await pagerState();
  check('a click on 2 shows the next twenty from the top', (await top()) === names(21, 40) && pages.buttons === '1 2* 3' && pages.range === '21–40 of 45' && (await evaluate(`window.scrollY === 0`)), await top());
  await click('.list-head .check');
  check('"select all" ticks the rows of this page only', (await evaluate(`document.querySelector('.bar-count').textContent`)) === 'Selected: 20');
  await evaluate(`[...document.querySelectorAll('.pager[data-where="top"] .pager-btn.step')].pop().click()`);
  pages = await pagerState();
  check('the arrow goes to the last page; nothing stays ticked there', (await top()) === names(41, 45) && pages.range === '41–45 of 45' && pages.next && !pages.prev
    && (await evaluate(`!document.querySelector('.bar.selection') && !document.querySelector('.row.selected')`)), JSON.stringify(pages));
  await shot('view-pages.png');
  await evaluate(`(() => { const i = document.querySelector('.search-input'); i.focus(); i.value = 'f33'; i.dispatchEvent(new Event('input', { bubbles: true })); })()`);
  await waitFor(`document.querySelectorAll('.search-panel:not([hidden]) .hit').length === 1`, 'the hit');
  await click('.search-panel .hit-go');
  await waitFor(hasRow('f33.txt'), 'the page with the file');
  check('"Go to folder" from the search opens the page the file is on', (await top()) === names(21, 40) && (await evaluate(`!!document.querySelector('.row.flash[data-name="f33.txt"]')`)), await top());
  await click('.sort-btn[data-sort="name"]');
  check('sorting goes over the whole folder and starts from the first page', (await top()) === Array.from({ length: 20 }, (_, i) => `f${two(45 - i)}.txt`).join(' | ') && (await pagerState()).buttons === '1* 2 3', await top());
  await click('.sort-btn[data-sort="name"]');
  await click('.own-toggle');
  await waitFor(`document.querySelectorAll('.list .grip').length === 20`, 'the handles in the long folder');
  g = await grab('f01.txt');
  const second = await box('.pager[data-where="bottom"] .pager-btn[data-page="1"]');
  await carry(second.x, second.y);
  await mouse('mouseMoved', second.x + 1, second.y, true);
  const turned = await waitFor(hasRow('f25.txt'), 'the page to turn under the dragged row', 4000);
  const mid = await box(rowSel('f25.txt'));
  await carry(mid.x, mid.top + 4);
  await release(mid.x, mid.top + 4);
  await waitFor(`!document.body.classList.contains('dragging')`, 'the end of the drag');
  check('a row held over a page button turns the page and can be dropped there', turned && (await top()) === 'f22.txt | f23.txt | f24.txt | f01.txt | ' + names(25, 40) && (await pagerState()).range === '21–40 of 45', await top());
  await click('.pager[data-where="top"] .pager-btn[data-page="0"]');
  check('the first page closed up', (await top()) === names(2, 21), await top());
  // The first row of a page goes one row up: to the page before.
  await click('.pager[data-where="top"] .pager-btn[data-page="1"]');
  await evaluate(`document.querySelector('${rowSel('f22.txt')} .grip').focus()`);
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'ArrowUp', code: 'ArrowUp', windowsVirtualKeyCode: 38 });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'ArrowUp', code: 'ArrowUp', windowsVirtualKeyCode: 38 });
  check('the arrow key carries a row over the edge of a page and the page follows', (await top()) === names(2, 20) + ' | f22.txt' && (await pagerState()).range === '1–20 of 45'
    && (await evaluate(`document.activeElement === document.querySelector('${rowSel('f22.txt')} .grip')`)), await top());

  console.log('== while another folder is on its way');
  const waiting = await evaluate(`(() => { location.hash = '#/Docs'; return new Promise((resolve) => setTimeout(() => { const m = document.getElementById('main');
    resolve({ stale: m.classList.contains('stale'), clicks: getComputedStyle(m).pointerEvents, old: !!document.querySelector('.list .row[data-name="f02.txt"]') }); }, 0)); })()`);
  await waitFor(hasRow('note.txt'), 'the folder Docs');
  const arrived = await evaluate(`(() => { const m = document.getElementById('main'); return { stale: m.classList.contains('stale'), clicks: getComputedStyle(m).pointerEvents }; })()`);
  check('the old list takes no clicks until the new folder is there', waiting.stale && waiting.clicks === 'none' && waiting.old && !arrived.stale && arrived.clicks === 'auto', JSON.stringify({ waiting, arrived }));
  await go('#/Big', 'f02.txt');

  console.log('== a narrower window');
  await desktop(1050);
  await evaluate(`document.cookie = 'fs_lang=de; Max-Age=600; Path=/; SameSite=Lax'`);
  await reload();
  await waitFor(fresh(`typeof S === 'object' && S.lang === 'de' && document.querySelectorAll('.list .grip').length === 20`), 'the German page');
  const narrow = await evaluate(`(() => { const bar = document.querySelector('.bar'); const b = bar.getBoundingClientRect(); const kids = [...bar.querySelectorAll('.btn')].map((x) => x.getBoundingClientRect());
    return { inside: kids.every((r) => r.left >= b.left - 1 && r.right <= b.right + 1), oneLine: kids.every((r) => Math.abs(r.top - kids[0].top) < 2), side: document.querySelector('.side').getBoundingClientRect().width,
      texts: [...bar.querySelectorAll('.view-toggle .btn-text')].map((x) => x.textContent).join(' / ') }; })()`);
  check(`with the long German words the bar keeps to one line next to the tree (${narrow.texts})`, narrow.inside && narrow.oneLine && narrow.side >= 240 && (await fits()), JSON.stringify(narrow));
  await shot('view-desktop-de.png');
  await evaluate(`document.cookie = 'fs_lang=en; Max-Age=600; Path=/; SameSite=Lax'`);

  console.log('== on a phone');
  await phone();
  await evaluate(`location.hash = '#/'`);
  await reload();
  await waitFor(fresh(`typeof S === 'object' && S.lang === 'en' && document.querySelectorAll('.list .grip').length === 9`), 'the list on a phone');
  const closed = await evaluate(`(() => { const s = document.querySelector('.side'); const t = document.querySelector('.side-toggle').getBoundingClientRect();
    return { hidden: getComputedStyle(s).visibility === 'hidden', button: t.width >= 44 && t.height >= 44, title: document.querySelector('.side-toggle').title }; })()`);
  check('the tree is put away, a button in the header opens it', closed.hidden && closed.button && closed.title === 'Folders' && (await fits()), JSON.stringify(closed));
  await click('.side-toggle');
  await sleep(350);
  const opened = await evaluate(`(() => { const s = document.querySelector('.side').getBoundingClientRect(); const sh = document.querySelector('.side-shade');
    return { left: s.left, width: s.width, seen: getComputedStyle(document.querySelector('.side')).visibility === 'visible', shade: getComputedStyle(sh).display === 'block',
      tall: [...document.querySelectorAll('.tree .tree-link')].every((l) => l.getBoundingClientRect().height >= 40) }; })()`);
  check('it slides in from the left over the page, with rows tall enough for a finger', opened.left === 0 && opened.width >= 280 && opened.width <= 320 && opened.seen && opened.shade && opened.tall, JSON.stringify(opened));
  await shot('view-phone-tree.png');
  await click('.tree-link[href="#/Docs"]');
  await waitFor(hasRow('note.txt'), 'the folder Docs');
  await sleep(350);
  check('a tap on a folder goes there and puts the tree away', await evaluate(`!document.body.classList.contains('side-open') && getComputedStyle(document.querySelector('.side')).visibility === 'hidden'`));
  await click('.side-toggle');
  await click('.side-shade');
  check('a tap beside the tree puts it away too', await evaluate(`!document.body.classList.contains('side-open')`));
  await evaluate(`location.hash = '#/'`);
  await waitFor(`document.querySelectorAll('.list .grip').length === 9`, 'the main page on a phone');
  const bar = await evaluate(`(() => { const t = [...document.querySelectorAll('.view-toggle')].map((b) => b.getBoundingClientRect()); const bar = document.querySelector('.bar').getBoundingClientRect();
    return { two: t.length === 2, big: t.every((r) => r.width >= 44 && r.height >= 44), inside: t.every((r) => r.right <= bar.right + 1 && r.left >= bar.left - 1),
      noText: [...document.querySelectorAll('.view-toggle .btn-text')].every((x) => x.getBoundingClientRect().width === 0),
      upload: document.querySelector('.bar .btn.primary').getBoundingClientRect().width, folder: document.querySelector('.new-folder-btn').title, grips: [...document.querySelectorAll('.grip')].every((x) => x.getBoundingClientRect().height >= 44) }; })()`);
  check('the two switches are icons a finger can hit, the handles are tall', bar.two && bar.big && bar.inside && bar.noText && bar.upload >= 150 && bar.folder === 'New folder' && bar.grips && (await fits()), JSON.stringify(bar));
  // A finger drags a row by its handle.
  const from = await box(rowSel('beta.txt') + ' .grip');
  await send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: from.x, y: from.y }] });
  await send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: from.x, y: from.y - 20 }] });
  await sleep(200);
  check('a row taken at the edge of the screen does not make the page run', (await evaluate(`document.body.classList.contains('dragging') && window.scrollY`)) === (await evaluate(`window.scrollY`)));
  const to = await evaluate(`(() => { const r = document.querySelector('${rowSel('Photos')}').getBoundingClientRect(); return { top: r.top }; })()`);
  await send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: from.x, y: to.top + 6 }] });
  await send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: from.x, y: to.top + 4 }] });
  await send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
  await waitFor(`!document.body.classList.contains('dragging')`, 'the end of the drag');
  check('a finger drags a row by its handle', (await top()) === 'Default | Big | gamma.txt | Docs | beta.txt | Photos | alpha.txt | Music | delta.txt', await top());
  await shot('view-phone-own-order.png');
  await go('#/Music', 'Rock');
  check('subfolders as a tree fit a phone', (await rows()) === 'Jazz | Rock | >Live | >>2019 | >Studio' && (await fits()), await rows());
  await shot('view-phone-tree-list.png');
  await go('#/Big', 'f02.txt');
  const phonePager = await evaluate(`(() => { const p = document.querySelector('.pager[data-where="bottom"]'); const r = p.getBoundingClientRect();
    return { inside: [...p.children].every((c) => c.getBoundingClientRect().right <= 361), big: [...p.querySelectorAll('.pager-btn')].every((b) => b.getBoundingClientRect().height >= 40), width: r.width }; })()`);
  check('the page buttons fit a phone and are big enough', phonePager.inside && phonePager.big && (await fits()), JSON.stringify(phonePager));
  await shot('view-phone-pages.png');

  console.log('== every language');
  for (const lang of ['en', 'ru', 'uk', 'es', 'fr', 'it', 'de']) {
    await evaluate(`document.cookie = 'fs_lang=${lang}; Max-Age=600; Path=/; SameSite=Lax'`);
    await reload();
    await waitFor(fresh(`typeof S === 'object' && S.lang === '${lang}' && document.querySelectorAll('.list .grip').length === 20 && !!document.querySelector('.tree-title')`), 'the page in ' + lang);
    const seen = await evaluate(`(() => { const own = document.querySelector('.own-toggle'); const tree = document.querySelector('.tree-toggle'); const range = document.querySelector('.pager-range').textContent;
      const all = [own.title, own.textContent, tree.title, tree.textContent, document.querySelector('.tree-title').textContent, document.querySelector('.side-toggle').title, document.querySelector('.grip').title,
        document.querySelector('.pager').getAttribute('aria-label'), document.querySelector('.pager-btn.step').title, document.querySelector('.pager-btn[data-page="1"]').title, range];
      return { own: own.textContent, tree: tree.textContent, title: document.querySelector('.tree-title').textContent, range: range, tip: own.title,
        mine: own.title === S.own_order_title && own.textContent === S.own_order && tree.textContent === S.tree_view && tree.title === S.tree_view_title && document.querySelector('.tree-title').textContent === S.tree_title
          && document.querySelector('.grip').title === S.drag_handle && document.querySelector('.pager-btn.step').title === S.page_prev,
        bad: all.some((x) => !x || /undefined|\\{[a-z]+\\}/.test(x)) }; })()`);
    const translated = lang === 'en' || (seen.tip !== 'Arrange this folder by hand: drag the rows by their handles. Only you see this order.' && seen.own !== 'My order' && seen.title !== 'Folders');
    check(`${lang}: own texts (${seen.own} / ${seen.tree} / ${seen.title} / ${seen.range})`, seen.mine && !seen.bad && translated && /1–20 .+ 45/.test(seen.range) && (await fits()), JSON.stringify(seen));
  }
  await desktop();
  await evaluate(`document.cookie = 'fs_lang=ru; Max-Age=600; Path=/; SameSite=Lax'`);
  await evaluate(`location.hash = '#/'`);
  await reload();
  await waitFor(fresh(`typeof S === 'object' && S.lang === 'ru' && document.querySelectorAll('.list .grip').length === 9`), 'the Russian page');
  await click('.tree-plus[data-path="Music"]');
  await waitFor(`[...document.querySelectorAll('.tree .tree-name')].some((n) => n.textContent === 'Jazz')`, 'the folders inside Music');
  await shot('view-desktop-ru.png');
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
