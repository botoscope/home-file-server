// Checks the "Mailbox for an agent" section of the settings page in a
// headless Chrome: off by default, saving, a wrong key, the right key,
// "Check the connection", the status line, the key never shown again, a
// letter answered while the page is open, a phone screen, another language.
//
//   node tests/browser-mailbox.mjs <fserver.exe> <fserver-mailbox.exe> <empty work folder> <shots-dir>
//
// Starts its own mailbox service and a fresh server on the loopback
// address and stops them at the end. Keys are never printed.
// Environment: CHROME (path to chrome.exe).

import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const [homeExe, boxExe, workArg, shotsDir] = process.argv.slice(2);
if (!homeExe || !boxExe || !workArg || !shotsDir) {
  console.error('usage: node tests/browser-mailbox.mjs <fserver.exe> <fserver-mailbox.exe> <empty work folder> <shots-dir>');
  process.exit(2);
}
const work = resolve(workArg);
const srv = join(work, 'srv');
const root = join(work, 'root');
const boxDir = join(work, 'box');
for (const dir of [srv, root, shotsDir]) mkdirSync(dir, { recursive: true });
copyFileSync(homeExe, join(srv, 'fserver.exe'));

const BOX = 'http://127.0.0.1:8789';
const chromePath = process.env.CHROME || 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const port = 9337;
const profile = mkdtempSync(join(tmpdir(), 'fserver-chrome-'));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let failed = 0;
const check = (name, ok, detail = '') => {
  if (!ok) failed++;
  console.log(`${ok ? '  ok  ' : '  FAIL'} ${name}${detail ? ' :: ' + String(detail).slice(0, 300) : ''}`);
};

const made = spawnSync(boxExe, ['init', '--dir', boxDir, '--listen', '127.0.0.1:8789'], { encoding: 'utf8', windowsHide: true });
const agentKey = (made.stdout.match(/fma_[0-9a-f]{64}/) || [])[0];
const homeKey = (made.stdout.match(/fmh_[0-9a-f]{64}/) || [])[0];
const children = [
  spawn(boxExe, ['run', '--dir', boxDir], { stdio: 'ignore', windowsHide: true }),
  spawn(join(srv, 'fserver.exe'), ['run'], {
    cwd: srv, stdio: 'ignore', windowsHide: true,
    env: { ...process.env, FSERVER_BIND: '127.0.0.1', FSERVER_MDNS: '0' },
  }),
  spawn(chromePath, [
    '--headless=new', `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`,
    '--no-first-run', '--mute-audio', '--window-size=1280,900', 'about:blank',
  ], { stdio: 'ignore', windowsHide: true }),
];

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

try {
  check('the mailbox service made its keys', !!agentKey && !!homeKey, made.stderr);
  let base = '';
  for (let i = 0; i < 50 && !base; i++) {
    await sleep(200);
    const log = existsSync(join(srv, 'fserver.log')) ? readFileSync(join(srv, 'fserver.log'), 'utf8') : '';
    const p = (log.match(/listening on 127\.0\.0\.1:(\d+)/) || [])[1];
    if (p) base = `http://127.0.0.1:${p}`;
  }
  check('the home server started', !!base);
  const adminPassword = 'adm-' + randomBytes(9).toString('hex');
  await fetch(base + '/api/setup', {
    method: 'POST', headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ password: adminPassword, root_dir: root.replace(/\\/g, '/') }),
  });

  const socket = new WebSocket(await pageSocket());
  await new Promise((res, rej) => {
    socket.onopen = res;
    socket.onerror = rej;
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
  const send = (method, params = {}) => new Promise((res, rej) => {
    const id = ++nextId;
    pending.set(id, { resolve: res, reject: rej });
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
  const shot = async (name, selector) => {
    let clip;
    if (selector) {
      await evaluate(`document.querySelector(${JSON.stringify(selector)}).scrollIntoView({ block: 'start' })`);
      await sleep(250);
      const r = await evaluate(`(() => { const r = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return { x: r.x + scrollX, y: r.y + scrollY, width: r.width, height: r.height }; })()`);
      clip = { x: Math.max(0, r.x - 12), y: Math.max(0, r.y - 12), width: r.width + 24, height: r.height + 24, scale: 1 };
    }
    const { data } = await send('Page.captureScreenshot', { format: 'png', clip, captureBeyondViewport: !!clip });
    writeFileSync(join(shotsDir, name), Buffer.from(data, 'base64'));
  };
  const box = `document.querySelector('.mailbox-section')`;
  // Fills the named fields of the section and saves.
  const fill = (values) => evaluate(`(() => {
    const s = ${box};
    const v = ${JSON.stringify(values)};
    const field = (name) => s.querySelector('[name=mb_' + name + ']');
    if ('on' in v) field('on').checked = v.on;
    for (const name of ['url', 'key', 'every', 'name']) if (name in v) field(name).value = v[name];
    if ('write' in v) field('rights').value = v.write ? '1' : '0';
    s.querySelector('form').requestSubmit();
    return true;
  })()`);
  const stateText = () => evaluate(`${box}.querySelector('.mailbox-state').textContent`);
  const stateClass = () => evaluate(`${box}.querySelector('.mailbox-state').className`);
  const errorText = () => evaluate(`${box}.querySelector('.form-error').textContent`);
  const openSettings = async () => {
    await evaluate(`location.hash = '#~settings'`);
    await waitFor(`!!(${box})`, 'the mailbox section');
    await sleep(300);
  };

  await send('Page.enable');
  await send('Runtime.enable');
  await send('Network.enable');
  await send('Network.setCookie', { name: 'fs_lang', value: 'en', url: base });
  await send('Page.navigate', { url: base + '/' });
  await waitFor(`!!document.querySelector('.pin-input')`, 'the sign-in page');
  const T = await evaluate('S');
  await evaluate(`(() => { const i = document.querySelector('.pin-input'); i.value = ${JSON.stringify(adminPassword)}; i.form.requestSubmit(); })()`);
  await waitFor(`!!document.querySelector('.user-btn')`, 'sign-in');

  // ---- off by default
  await openSettings();
  check('the section is on the settings page', (await evaluate(`${box}.querySelector('h2').textContent`)) === T.mailbox_title);
  check('it is switched off by default', (await evaluate(`${box}.querySelector('[name=mb_on]').checked`)) === false && (await stateText()) === T.mailbox_state_off);
  check('the interval is 10 seconds by default', (await evaluate(`${box}.querySelector('[name=mb_every]').value`)) === '10');
  check('the check button waits for an address and a key', await evaluate(`[...${box}.querySelectorAll('button')].some((b) => b.textContent === S.mailbox_check && b.disabled)`));
  await shot('mailbox-off.png', '.mailbox-section');

  // ---- mistakes are said in words
  await fill({ on: true, url: BOX, key: '' });
  await waitFor(`${box}.querySelector('.form-error').textContent !== ''`, 'an error');
  check('switching on without a key: an error in words', (await errorText()) === T.errors.mailbox_no_key, await errorText());
  await fill({ on: true, url: 'mailbox.example.com', key: 'x' });
  await waitFor(`${box}.querySelector('.form-error').textContent === S.errors.bad_mailbox_url`, 'the address error');
  check('an address without https: an error in words', (await errorText()) === T.errors.bad_mailbox_url);
  await fill({ on: true, url: BOX, key: 'x', every: '0' });
  await waitFor(`${box}.querySelector('.form-error').textContent === S.errors.bad_mailbox_every`, 'the interval error');
  check('an interval of 0: an error in words', (await errorText()) === T.errors.bad_mailbox_every);

  // ---- the key of the agent instead of the key of the home server
  await fill({ on: true, url: BOX + '/', key: agentKey, every: '1', name: 'Hermes', write: true });
  await waitFor(`${box}.querySelector('.mailbox-state').classList.contains('error')`, 'the error state');
  check('a wrong key: the status line says the key was refused', (await stateText()).includes(T.errors.mailbox_auth), await stateText());
  check('the key field is emptied after saving', (await evaluate(`${box}.querySelector('[name=mb_key]').value`)) === '');
  check('the address is tidied', (await evaluate(`${box}.querySelector('input[type=url]').value`)) === BOX);
  await evaluate(`[...${box}.querySelectorAll('button')].find((b) => b.textContent === S.mailbox_check).click()`);
  await waitFor(`${box}.querySelector('.form-error').textContent !== ''`, 'the check answer');
  check('"Check the connection" says the same', (await errorText()) === T.errors.mailbox_auth);
  await shot('mailbox-wrong-key.png', '.mailbox-section');

  // ---- the right key
  await fill({ key: homeKey });
  check('the right key: the status line says connected', await waitFor(`${box}.querySelector('.mailbox-state').classList.contains('ok')`, 'the connected state'), await stateClass());
  await evaluate(`[...${box}.querySelectorAll('button')].find((b) => b.textContent === S.mailbox_check).click()`);
  check('"Check the connection" confirms', await waitFor(`[...document.querySelectorAll('.toast')].some((t) => t.textContent === S.mailbox_check_ok)`, 'the toast'));
  await sleep(600);
  await shot('mailbox-connected.png', '.mailbox-section');

  // ---- a letter is answered while the page is open
  const posted = await (await fetch(BOX + '/v1/files?name=' + encodeURIComponent('Привет из интернета.txt'), {
    method: 'PUT', headers: { Authorization: `Bearer ${agentKey}` }, body: 'hello from the agent\n',
  })).json();
  let letter;
  for (let i = 0; i < 10; i++) {
    letter = await (await fetch(`${BOX}/v1/letters/${posted.id}?wait=5`, { headers: { Authorization: `Bearer ${agentKey}` } })).json();
    if (letter.status === 'done' || letter.status === 'failed') break;
  }
  check('a file from the agent is stored at home', letter.status === 'done' && letter.answer.path === 'Default/Privet iz interneta.txt', JSON.stringify(letter.answer || letter.error));

  // ---- after a reload nothing of the key is on the page
  await reload();
  await waitFor(`!!document.querySelector('.user-btn')`, 'the page');
  await openSettings();
  const html = await evaluate(`document.documentElement.outerHTML`);
  check('after a reload the key is nowhere on the page', !html.includes(homeKey) && !html.includes(homeKey.slice(4, 24)));
  check('the key field says a key is saved', (await evaluate(`${box}.querySelector('[name=mb_key]').placeholder`)) === T.mailbox_key_saved);
  check('the saved values are shown', await evaluate(`(() => { const s = ${box}; return s.querySelector('[name=mb_on]').checked && s.querySelector('[name=mb_url]').value === ${JSON.stringify(BOX)} && s.querySelector('[name=mb_every]').value === '1' && s.querySelector('[name=mb_rights]').value === '1' && s.querySelector('[name=mb_mode]').value === 'direct'; })()`));
  check('still connected', await waitFor(`${box}.querySelector('.mailbox-state').classList.contains('ok')`, 'the connected state'));

  // ---- the file is in the list, marked as stored through the agent
  await evaluate(`location.hash = '#/Default'`);
  await waitFor(`document.body.textContent.includes('Привет из интернета.txt')`, 'the file in the list');
  check('the list shows the name the agent gave', await evaluate(`document.body.textContent.includes('Привет из интернета.txt')`));
  await shot('mailbox-file-in-default.png');
  await evaluate(`location.hash = '#~log'`);
  await waitFor(`document.body.textContent.includes(S.log_actions.mailbox_on)`, 'the journal');
  const journal = await evaluate(`document.querySelector('main').textContent`);
  check('the journal has the mailbox switched on and the upload through the agent', journal.includes(T.log_actions.mailbox_on) && journal.includes('Hermes'), journal.slice(0, 200));
  await shot('mailbox-journal.png');

  // ---- a phone, and a language with long words
  await openSettings();
  await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
  await sleep(500);
  check('phone: the section fits the screen', await evaluate(`${box}.scrollWidth <= document.documentElement.clientWidth && document.documentElement.scrollWidth <= document.documentElement.clientWidth`));
  await shot('mailbox-phone.png', '.mailbox-section');
  for (const lang of ['de', 'ru']) {
    await send('Network.setCookie', { name: 'fs_lang', value: lang, url: base });
    await reload();
    await waitFor(`!!document.querySelector('.user-btn')`, 'the page');
    await openSettings();
    check(`phone, ${lang}: the section fits the screen`, await evaluate(`${box}.scrollWidth <= document.documentElement.clientWidth && document.documentElement.scrollWidth <= document.documentElement.clientWidth`));
    check(`phone, ${lang}: no English left in the section`, await evaluate(`!${box}.textContent.includes('Mailbox') && !${box}.textContent.includes('Check the connection')`));
    await shot(`mailbox-phone-${lang}.png`, '.mailbox-section');
  }
  await send('Network.setCookie', { name: 'fs_lang', value: 'en', url: base });
  await send('Emulation.clearDeviceMetricsOverride');
  await reload();
  await waitFor(`!!document.querySelector('.user-btn')`, 'the page');
  await openSettings();

  // ---- switching off
  await fill({ on: false });
  check('switched off: the status line says so', await waitFor(`${box}.querySelector('.mailbox-state').textContent === S.mailbox_state_off`, 'the off state'));
  socket.close();
} catch (e) {
  failed++;
  console.log('  FAIL ' + (e.stack || e.message));
} finally {
  for (const child of children) child.kill();
  await sleep(800);
  try {
    rmSync(profile, { recursive: true, force: true });
  } catch { /* Chrome may still hold a file for a moment */ }
}
console.log(failed ? `\nfailed: ${failed}` : '\nall checks passed');
process.exit(failed ? 1 : 0);
