// Checks the language of the interface in a headless Chrome: the page opens
// in the language of the browser, a person changes it on the sign-in page
// and in the settings (the gear), the choice stays, the settings page shows
// a person only the language and the administrator everything, and every
// language fits a phone screen.
//
//   node tests/browser-lang.mjs <base-url> <admin-password> <user-pin> <shots-dir>
//
// The server must be set up, with one person whose PIN is given.
// Environment: CHROME (path to chrome.exe).

import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [base, adminPassword, userPin, shotsDir] = process.argv.slice(2);
if (!base || !adminPassword || !userPin || !shotsDir) {
  console.error('usage: node tests/browser-lang.mjs <base-url> <admin-password> <user-pin> <shots-dir>');
  process.exit(2);
}
const chromePath = process.env.CHROME || 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const port = 9339;
const profile = mkdtempSync(join(tmpdir(), 'fserver-chrome-'));
mkdirSync(shotsDir, { recursive: true });
const LANGS = ['en', 'ru', 'uk', 'es', 'fr', 'it', 'de'];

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
  const pageErrors = [];
  socket.onmessage = (event) => {
    const message = JSON.parse(event.data);
    if (message.method === 'Runtime.exceptionThrown') pageErrors.push(message.params.exceptionDetails.text);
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
      } catch { /* the page is reloading */ }
      await sleep(150);
    }
    console.log('  (timed out waiting for ' + what + ')');
    return false;
  };
  const shot = async (name, clip) => {
    const { data } = await send('Page.captureScreenshot', { format: 'png', ...(clip ? { clip: { ...clip, scale: 1 } } : {}) });
    writeFileSync(join(shotsDir, name), Buffer.from(data, 'base64'));
  };
  const browserSpeaks = (lang) => send('Emulation.setUserAgentOverride', {
    userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36',
    acceptLanguage: lang,
  });
  const open = async () => {
    await send('Page.navigate', { url: base + '/' });
    await waitFor(`typeof S === 'object' && (!!document.querySelector('.pin-input') || !!document.querySelector('.user-btn'))`, 'the page');
    await sleep(300);
  };
  const pick = async (lang) => {
    await evaluate(`(() => { const s = document.querySelector('.lang-select'); s.value = ${JSON.stringify(lang)}; s.dispatchEvent(new Event('change', { bubbles: true })); })()`);
    await waitFor(`typeof S === 'object' && S.lang === ${JSON.stringify(lang)} && document.readyState === 'complete'`, 'the page in ' + lang);
    await sleep(400);
  };
  const signIn = async (secret) => {
    await evaluate(`(() => { const i = document.querySelector('.pin-input'); i.value = ${JSON.stringify(secret)}; i.form.requestSubmit(); })()`);
    await waitFor(`!!document.querySelector('.user-btn') && !!document.querySelector('.list')`, 'sign-in');
    await sleep(300);
  };
  const signOut = async () => {
    await evaluate(`fetch('/api/logout', { method: 'POST' })`);
    await open();
  };
  const fits = `document.documentElement.scrollWidth <= document.documentElement.clientWidth`;

  await send('Page.enable');
  await send('Runtime.enable');
  await send('Network.enable');

  // ---- the language of the browser
  await browserSpeaks('de-DE,de;q=0.9,en;q=0.8');
  await open();
  check('a German browser gets the German page', (await evaluate(`S.lang + '|' + document.documentElement.lang`)) === 'de|de');
  check('the tab is named in that language', (await evaluate(`document.title === S.app_title`)));
  await browserSpeaks('ja-JP,ja;q=0.9');
  await open();
  check('a language the page does not have: English', (await evaluate(`S.lang`)) === 'en');
  check('the sign-in page offers all seven languages', (await evaluate(`[...document.querySelectorAll('.auth-lang option')].map((o) => o.value).join(',')`)) === LANGS.join(','));

  // ---- chosen on the sign-in page, kept after sign-in and after a reload
  await pick('uk');
  check('chosen on the sign-in page', (await evaluate(`S.lang + '|' + document.querySelector('.lang-select').value`)) === 'uk|uk');
  await signIn(userPin);
  check('still that language after signing in', (await evaluate(`S.lang`)) === 'uk');
  check('the header has the gear', await evaluate(`!!document.querySelector('header .settings-btn')`));

  // ---- a person: the settings page has the language and nothing else
  await evaluate(`document.querySelector('header .settings-btn').click()`);
  await waitFor(`location.hash === '#~settings' && !!document.querySelector('.lang-select')`, 'the settings page');
  await sleep(400);
  check('a person sees one section: the language', (await evaluate(`document.querySelectorAll('main section.card').length`)) === 1);
  check('its heading is in the chosen language', (await evaluate(`document.querySelector('main section.card h2').textContent === S.settings_lang`)));
  await pick('es');
  check('changed in the settings: the page is Spanish at once', (await evaluate(`S.lang + '|' + location.hash + '|' + document.querySelector('.lang-select').value`)) === 'es|#~settings|es');
  await open();
  check('and stays Spanish after a reload', (await evaluate(`S.lang`)) === 'es');
  await evaluate(`fetch('/api/admin/settings').then((r) => r.status)`).then((status) => check('the rest of the settings is closed to a person', status === 403, String(status)));

  // ---- the administrator: language first, then everything else, on one page
  await signOut();
  await pick('en');
  await signIn(adminPassword);
  await evaluate(`document.querySelector('header .settings-btn').click()`);
  await waitFor(`document.querySelectorAll('main section.card').length >= 4`, 'the settings of the administrator');
  await sleep(500);
  const headings = await evaluate(`[...document.querySelectorAll('main section.card h2')].map((h) => h.textContent)`);
  check('the administrator sees the language first, then the rest', headings[0] === 'Language' && headings.length >= 4, headings.join(' | '));
  await shot('settings.png');
  const box = await evaluate(`(() => { const r = document.querySelector('main section.card').getBoundingClientRect(); return { x: r.x - 12, y: 0, width: r.width + 24, height: r.bottom + 12 }; })()`);
  await shot('language.png', box);

  // ---- every language: loads, no errors, fits a phone
  await send('Emulation.setDeviceMetricsOverride', { width: 360, height: 760, deviceScaleFactor: 2, mobile: true });
  for (const lang of LANGS) {
    await evaluate(`location.hash = '#~settings'`);
    await waitFor(`!!document.querySelector('.lang-select')`, 'the settings page');
    await pick(lang);
    await waitFor(`document.querySelectorAll('main section.card').length >= 4`, 'the settings in ' + lang);
    const settingsFit = await evaluate(fits);
    await evaluate(`location.hash = '#/'`);
    await waitFor(`!!document.querySelector('.list .row[data-name]')`, 'the list in ' + lang);
    await sleep(300);
    const listFit = await evaluate(fits);
    const buttons = await evaluate(`[...document.querySelectorAll('.btn')].filter((b) => b.scrollWidth > b.clientWidth + 1).map((b) => b.textContent.trim()).join(' | ')`);
    check(`${lang}: settings and list fit a 360 px phone, no cut buttons`, settingsFit && listFit && !buttons, `settings ${settingsFit}, list ${listFit}${buttons ? ', cut: ' + buttons : ''}`);
    await shot(`lang-${lang}-phone.png`);
  }
  check('no script errors on the way', pageErrors.length === 0, pageErrors.join(' | '));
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
