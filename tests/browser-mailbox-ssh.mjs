// Checks the SSH way of the "Mailbox for an agent" section in a headless
// Chrome, against a real SSH server: the selector shows and hides the right
// fields, the form refuses nonsense in words, a key file connects, a
// password connects, a wrong password is named, the remembered key of the
// server is shown and can be forgotten, nothing secret comes back to the
// page, and the form fits a phone in every language.
//
//   node tests/browser-mailbox-ssh.mjs <fserver.exe> <linux fserver-mailbox> <empty work folder> <shots-dir>
//
// Needs Docker (the stand of tests/ssh-stand) and Chrome. Starts a fresh
// server on the loopback address; everything is stopped and removed at the
// end. Keys and passwords are never printed.
// Environment: CHROME (path to chrome.exe).

import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const [homeExe, boxBinary, workArg, shotsDir] = process.argv.slice(2);
if (!homeExe || !boxBinary || !workArg || !shotsDir) {
  console.error('usage: node tests/browser-mailbox-ssh.mjs <fserver.exe> <linux fserver-mailbox> <empty work folder> <shots-dir>');
  process.exit(2);
}
const work = resolve(workArg);
const srv = join(work, 'srv');
const root = join(work, 'root');
const keys = join(work, 'keys');
for (const dir of [srv, root, shotsDir]) mkdirSync(dir, { recursive: true });
copyFileSync(homeExe, join(srv, 'fserver.exe'));

const SSH_PORT = 2423;
const BOX_PORT = 8790;
const BOX = `http://127.0.0.1:${BOX_PORT}`;
const IMAGE = 'fserver-ssh-stand';
const CONTAINER = `fserver-ssh-stand-${process.pid}`;
const password = 'pw-' + randomBytes(9).toString('hex');
const chromePath = process.env.CHROME || 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const port = 9338;
const profile = mkdtempSync(join(tmpdir(), 'fserver-chrome-'));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let failed = 0;
const check = (name, ok, detail = '') => {
  if (!ok) failed++;
  console.log(`${ok ? '  ok  ' : '  FAIL'} ${name}${detail ? ' :: ' + String(detail).slice(0, 300) : ''}`);
};
const docker = (...args) => spawnSync('docker', args, { encoding: 'utf8', windowsHide: true, env: { ...process.env, MSYS_NO_PATHCONV: '1' } });

const standDir = join(dirname(fileURLToPath(import.meta.url)), 'ssh-stand');
check('the test image is built', docker('build', '-q', '-t', IMAGE, standDir).status === 0);
docker('create', '--name', CONTAINER, '-p', `127.0.0.1:${SSH_PORT}:22`, '-p', `127.0.0.1:${BOX_PORT}:8787`,
  '-e', `STAND_PASSWORD=${password}`, '-e', `STAND_PASSPHRASE=phrase-${randomBytes(6).toString('hex')}`, IMAGE);
docker('cp', resolve(boxBinary), `${CONTAINER}:/fserver-mailbox`);
check('the stand started', docker('start', CONTAINER).status === 0);

const children = [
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
  let up = false;
  for (let i = 0; i < 100 && !up; i++) {
    try {
      up = (await fetch(BOX + '/help')).status === 200;
    } catch { /* not up yet */ }
    if (!up) await sleep(300);
  }
  check('the SSH server and the mailbox answer', up);
  await sleep(500);
  const homeKey = (docker('exec', CONTAINER, 'cat', '/box-keys.txt').stdout.match(/fmh_[0-9a-f]{64}/) || [])[0];
  check('the stand gave its key and key files', !!homeKey && docker('cp', `${CONTAINER}:/keys`, keys).status === 0 && existsSync(join(keys, 'id_plain')));
  const keyPath = join(keys, 'id_plain');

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
  const waitFor = async (expression, what, timeout = 20000) => {
    const end = Date.now() + timeout;
    while (Date.now() < end) {
      if (await evaluate(expression)) return true;
      await sleep(150);
    }
    console.log('  (timed out waiting for ' + what + ')');
    return false;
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
  const f = (name) => `${box}.querySelector('[name=mb_${name}]')`;
  // A field counts as shown when it takes room on the page.
  const shown = (name) => evaluate(`${f(name)}.getClientRects().length > 0`);
  // Picks an option the way a person does: the page reacts to the change.
  const choose = (name, value) => evaluate(`(() => { const s = ${f(name)}; s.value = ${JSON.stringify(value)}; s.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
  // Fills the named fields and saves.
  const fill = (values, save = true) => evaluate(`(() => {
    const s = ${box};
    const v = ${JSON.stringify(values)};
    for (const name in v) {
      const el = s.querySelector('[name=mb_' + name + ']');
      if (el.type === 'checkbox') el.checked = v[name];
      else el.value = v[name];
    }
    if (${save}) s.querySelector('form').requestSubmit();
    return true;
  })()`);
  const stateText = () => evaluate(`${box}.querySelector('.mailbox-state').textContent`);
  const errorText = () => evaluate(`${box}.querySelector('.form-error').textContent`);
  const isConnected = () => waitFor(`${box}.querySelector('.mailbox-state').classList.contains('ok')`, 'the connected state', 30000);
  const openSettings = async () => {
    await evaluate(`location.hash = '#~settings'`);
    await waitFor(`!!(${box})`, 'the mailbox section');
    await sleep(300);
  };
  const reload = async () => {
    // The old page carries a mark, so that the wait cannot take it for the new one.
    await evaluate(`window.leaving = true`);
    await send('Page.reload');
    await waitFor(`!window.leaving && !!document.querySelector('.user-btn')`, 'the page');
    await openSettings();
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
  await openSettings();

  // ---- the selector
  check('a plain address is the way by default', (await evaluate(`${f('mode')}.value`)) === 'direct');
  check('with a plain address: the address and the pace are shown, the SSH fields are not',
    (await shown('url')) && (await shown('every')) && !(await shown('ssh_host')) && !(await shown('ssh_key_path')) && !(await shown('ssh_secret')));
  await choose('mode', 'ssh');
  check('with SSH: the SSH fields are shown, the address and the pace are not',
    (await shown('ssh_host')) && (await shown('ssh_port')) && (await shown('ssh_user')) && (await shown('ssh_auth')) && (await shown('ssh_target')) && !(await shown('url')) && !(await shown('every')));
  check('a key file is the usual way to sign in: its path is asked, and a passphrase',
    (await evaluate(`${f('ssh_auth')}.value`)) === 'key' && (await shown('ssh_key_path')) && (await evaluate(`${f('ssh_secret')}.closest('label').querySelector('.field-label').textContent`)) === T.mailbox_ssh_passphrase);
  check('the usual port and place of the mailbox are filled in', (await evaluate(`${f('ssh_port')}.value`)) === '22' && (await evaluate(`${f('ssh_target')}.value`)) === '127.0.0.1:8787');
  await choose('ssh_auth', 'password');
  check('with a password: the path is gone, the field is called Password',
    !(await shown('ssh_key_path')) && (await shown('ssh_secret')) && (await evaluate(`${f('ssh_secret')}.closest('label').querySelector('.field-label').textContent`)) === T.mailbox_ssh_password);
  check('the key and the name of the agent stay in both ways', (await shown('key')) && (await shown('name')) && (await shown('rights')));
  await shot('mailbox-ssh-empty.png', '.mailbox-section');
  await choose('ssh_auth', 'key');

  // ---- what the form refuses, in words
  await fill({ on: true, key: homeKey });
  check('no server address: an error in words', (await waitFor(`${box}.querySelector('.form-error').textContent !== ''`, 'an error')) && (await errorText()) === T.errors.bad_mailbox_ssh_host, await errorText());
  await fill({ ssh_host: '127.0.0.1', ssh_port: String(SSH_PORT) });
  await sleep(600);
  check('no user name: an error in words', (await errorText()) === T.errors.bad_mailbox_ssh_user, await errorText());
  await fill({ ssh_user: 'box' });
  await sleep(600);
  check('no path to the key: an error in words', (await errorText()) === T.errors.bad_mailbox_ssh_key_path, await errorText());
  await fill({ ssh_key_path: join(keys, 'no-such-key') });
  await sleep(600);
  check('a path with no file behind it: an error in words', (await errorText()) === T.errors.mailbox_ssh_key_file, await errorText());

  // ---- a key file
  await fill({ ssh_key_path: keyPath });
  check('with the key file: the status line says connected', await isConnected(), await stateText());
  check('the remembered key of the server is shown', await waitFor(`(() => { const p = ${box}.querySelector('.server-key'); return p.getClientRects().length > 0 && p.textContent.includes('SHA256:'); })()`, 'the server key line'));
  await evaluate(`[...${box}.querySelectorAll('button')].find((b) => b.textContent === S.mailbox_check).click()`);
  check('"Check the connection" confirms', await waitFor(`[...document.querySelectorAll('.toast')].some((t) => t.textContent === S.mailbox_check_ok)`, 'the toast'));
  await sleep(4500);
  await shot('mailbox-ssh.png', '.mailbox-section');
  // The same connected form with example values typed over the test ones
  // (not saved): the picture for the documentation.
  await fill({ ssh_host: '203.0.113.10', ssh_port: '22', ssh_user: 'mailbox', ssh_key_path: 'C:\\Keys\\id_ed25519', name: 'Hermes' }, false);
  await shot('mailbox-ssh-docs.png', '.mailbox-section');
  await reload();

  check('after a reload the SSH way and its fields are shown',
    (await evaluate(`${f('mode')}.value`)) === 'ssh' && (await evaluate(`${f('ssh_host')}.value`)) === '127.0.0.1' && (await evaluate(`${f('ssh_port')}.value`)) === String(SSH_PORT) &&
    (await evaluate(`${f('ssh_user')}.value`)) === 'box' && (await evaluate(`${f('ssh_key_path')}.value`)) === keyPath && (await shown('ssh_host')) && !(await shown('url')));
  check('still connected', await isConnected());

  // ---- "Forget it"
  await evaluate(`${box}.querySelector('.server-key button').click()`);
  check('"Forget it" says what happens next', await waitFor(`[...document.querySelectorAll('.toast')].some((t) => t.textContent === S.mailbox_ssh_forget_done)`, 'the toast'));
  check('the server is connected again and its key is remembered again', (await isConnected()) && (await waitFor(`${box}.querySelector('.server-key').getClientRects().length > 0`, 'the server key line')));

  // ---- the key file chosen with the button
  const chooseFile = async (path) => {
    const { root } = await send('DOM.getDocument', { depth: 0 });
    const { nodeId } = await send('DOM.querySelector', { nodeId: root.nodeId, selector: '.mailbox-section [name=mb_ssh_key_file]' });
    await send('DOM.setFileInputFiles', { nodeId, files: [path] });
  };
  const chosenLine = `${box}.querySelector('.key-chosen')`;
  check('next to the path there is a button to choose the file', (await shown('ssh_key_choose')) && (await evaluate(`${f('ssh_key_choose')}.textContent`)) === T.mailbox_ssh_key_choose && (await evaluate(`${f('ssh_key_file')}.type`)) === 'file');
  await chooseFile(join(keys, 'id_plain.pub'));
  check('a chosen file is named, and the path box steps aside', (await waitFor(`${chosenLine}.getClientRects().length > 0`, 'the chosen line')) && (await evaluate(`${chosenLine}.textContent`)).includes('id_plain.pub') && (await evaluate(`${f('ssh_key_path')}.disabled && ${f('ssh_key_path')}.value === ''`)));
  await fill({});
  check('the public half instead of the key: an error in words', (await waitFor(`${box}.querySelector('.form-error').textContent !== ''`, 'an error')) && (await errorText()) === T.errors.mailbox_ssh_key_bad, await errorText());
  await evaluate(`${chosenLine}.querySelector('button').click()`);
  check('"Cancel" gives the path box back with the typed path', (await evaluate(`${chosenLine}.getClientRects().length === 0 && !${f('ssh_key_path')}.disabled && ${f('ssh_key_path')}.value === ${JSON.stringify(keyPath)}`)));
  await chooseFile(join(keys, 'id_plain'));
  await waitFor(`${chosenLine}.getClientRects().length > 0`, 'the chosen line');
  await shot('mailbox-ssh-chosen.png', '.mailbox-section');
  await fill({});
  check('the chosen key is saved and the server connects with it', (await waitFor(`${chosenLine}.getClientRects().length === 0 && ${f('ssh_key_path')}.placeholder.includes('id_plain')`, 'the saved key')) && (await isConnected()), await stateText());
  await reload();
  const keyLine = readFileSync(join(keys, 'id_plain'), 'utf8').split('\n')[1];
  check('after a reload the box says a key is kept, and the key itself is nowhere on the page',
    (await evaluate(`${f('ssh_key_path')}.value === '' && ${f('ssh_key_path')}.placeholder`)) === T.mailbox_ssh_key_stored.replace('{name}', 'id_plain') && !(await evaluate('document.documentElement.outerHTML')).includes(keyLine));
  check('still connected with the kept key', await isConnected());
  await fill({ ssh_key_path: keyPath });
  check('a typed path replaces the kept key', (await waitFor(`${f('ssh_key_path')}.value === ${JSON.stringify(keyPath)} && ${f('ssh_key_path')}.placeholder === ''`, 'the path')) && (await isConnected()));

  // ---- a password
  await choose('ssh_auth', 'password');
  await fill({ ssh_secret: password });
  check('with the password: connected', (await waitFor(`${f('ssh_secret')}.value === ''`, 'the saved form')) && (await isConnected()), await stateText());
  await reload();
  const html = await evaluate('document.documentElement.outerHTML');
  check('after a reload neither the password nor the key is on the page', !html.includes(password) && !html.includes(homeKey));
  check('the password field says one is saved', (await evaluate(`${f('ssh_auth')}.value`)) === 'password' && (await evaluate(`${f('ssh_secret')}.placeholder`)) === T.mailbox_ssh_secret_saved && !(await shown('ssh_key_path')));
  await fill({ ssh_secret: 'wrong-' + password });
  check('a wrong password: the status line says the server did not let the user in', await waitFor(`${box}.querySelector('.mailbox-state').textContent.includes(S.errors.mailbox_ssh_auth)`, 'the refusal', 30000), await stateText());
  await shot('mailbox-ssh-refused.png', '.mailbox-section');
  await fill({ ssh_secret: password });
  check('the right password again: connected', await isConnected(), await stateText());

  // ---- a phone, every language
  await send('Emulation.setDeviceMetricsOverride', { width: 360, height: 800, deviceScaleFactor: 2, mobile: true });
  const english = [T.mailbox_mode_ssh, T.mailbox_ssh_auth, T.mailbox_ssh_host, T.mailbox_ssh_target, T.mailbox_mode];
  for (const lang of ['en', 'ru', 'uk', 'es', 'fr', 'it', 'de']) {
    await send('Network.setCookie', { name: 'fs_lang', value: lang, url: base });
    await reload();
    const fits = `${box}.scrollWidth <= document.documentElement.clientWidth && document.documentElement.scrollWidth <= document.documentElement.clientWidth`;
    check(`phone, ${lang}: the form with a password fits the screen`, await evaluate(fits));
    await choose('ssh_auth', 'key');
    await sleep(200);
    check(`phone, ${lang}: the form with a key file fits the screen`, await evaluate(fits));
    const text = await evaluate(`${box}.textContent`);
    check(`phone, ${lang}: nothing is missing in the texts`, !text.includes('undefined') && (await evaluate(`[...${box}.querySelectorAll('option')].every((o) => o.textContent && o.textContent !== 'undefined')`)));
    if (lang !== 'en') {
      const options = await evaluate(`[...${box}.querySelectorAll('option')].map((o) => o.textContent).join('|')`);
      check(`phone, ${lang}: no English left in the form`, !english.some((words) => text.includes(words) || options.includes(words)), english.filter((words) => text.includes(words) || options.includes(words)).join(', '));
    }
    if (['en', 'ru', 'de'].includes(lang)) await shot(`mailbox-ssh-phone-${lang}.png`, '.mailbox-section');
  }
  await send('Network.setCookie', { name: 'fs_lang', value: 'en', url: base });
  await send('Emulation.clearDeviceMetricsOverride');
  await reload();

  // ---- the way back
  await choose('mode', 'direct');
  check('choosing a plain address shows its fields again', (await shown('url')) && (await shown('every')) && !(await shown('ssh_host')));
  await fill({ on: false });
  check('switched off: the status line says so', await waitFor(`${box}.querySelector('.mailbox-state').textContent === S.mailbox_state_off`, 'the off state'));
  socket.close();
} catch (e) {
  failed++;
  console.log('  FAIL ' + (e.stack || e.message));
} finally {
  for (const child of children) child.kill();
  docker('rm', '-f', CONTAINER);
  await sleep(800);
  try {
    rmSync(profile, { recursive: true, force: true });
  } catch { /* Chrome may still hold a file for a moment */ }
}
console.log(failed ? `\nfailed: ${failed}` : '\nall checks passed');
process.exit(failed ? 1 : 0);
