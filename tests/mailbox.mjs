// End-to-end check of the mailbox: starts the mailbox service and a fresh
// home server on the loopback address, connects them through the settings
// of the home server and then plays the agent: letters, files in both
// directions, refusals, read-only rights, switching off, a restart.
//
//   node tests/mailbox.mjs <fserver.exe> <fserver-mailbox.exe> <empty work folder>
//
// Nothing outside the work folder is touched. Both programs are stopped at
// the end; the folder is left for inspection.

import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createHash, randomBytes } from 'node:crypto';
import { join, resolve } from 'node:path';

const [homeExe, boxExe, workArg] = process.argv.slice(2);
if (!homeExe || !boxExe || !workArg) {
  console.error('usage: node tests/mailbox.mjs <fserver.exe> <fserver-mailbox.exe> <empty work folder>');
  process.exit(2);
}
const work = resolve(workArg);
const srv = join(work, 'srv');
const root = join(work, 'root');
const boxDir = join(work, 'box');
for (const dir of [srv, root]) mkdirSync(dir, { recursive: true });
copyFileSync(homeExe, join(srv, 'fserver.exe'));

const BOX = 'http://127.0.0.1:8788';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const sha = (buf) => createHash('sha256').update(buf).digest('hex');
let failed = 0;
const check = (name, ok, detail = '') => {
  if (!ok) failed++;
  console.log(`${ok ? '  ok  ' : '  FAIL'} ${name}${detail ? ' :: ' + String(detail).slice(0, 300) : ''}`);
};

// ------------------------------------------------------------ the mailbox
const made = spawnSync(boxExe, ['init', '--dir', boxDir, '--listen', '127.0.0.1:8788'], { encoding: 'utf8', windowsHide: true });
const agentKey = (made.stdout.match(/fma_[0-9a-f]{64}/) || [])[0];
const homeKey = (made.stdout.match(/fmh_[0-9a-f]{64}/) || [])[0];
check('the mailbox is set up and shows two keys', made.status === 0 && !!agentKey && !!homeKey, made.stderr);
check('its config keeps hashes, not the keys', !readFileSync(join(boxDir, 'config.json'), 'utf8').includes(agentKey.slice(4)));
check('a second init does not overwrite the keys', spawnSync(boxExe, ['init', '--dir', boxDir], { windowsHide: true }).status !== 0);
// A small limit, to see a file that is too big being refused.
const config = JSON.parse(readFileSync(join(boxDir, 'config.json'), 'utf8'));
config.max_file_mb = 2;
writeFileSync(join(boxDir, 'config.json'), JSON.stringify(config, null, 2));

const children = [];
function startBox() {
  const child = spawn(boxExe, ['run', '--dir', boxDir], { stdio: 'ignore', windowsHide: true });
  children.push(child);
  return child;
}
let box = startBox();

// --------------------------------------------------------- the home server
const home = spawn(join(srv, 'fserver.exe'), ['run'], {
  cwd: srv, stdio: 'ignore', windowsHide: true,
  env: { ...process.env, FSERVER_BIND: '127.0.0.1', FSERVER_MDNS: '0' },
});
children.push(home);
let HOME = '';
for (let i = 0; i < 50 && !HOME; i++) {
  await sleep(200);
  const log = existsSync(join(srv, 'fserver.log')) ? readFileSync(join(srv, 'fserver.log'), 'utf8') : '';
  const port = (log.match(/listening on 127\.0\.0\.1:(\d+)/) || [])[1];
  if (port) HOME = `http://127.0.0.1:${port}`;
}

const adminPassword = 'adm-' + randomBytes(9).toString('hex');
let cookie = '';
async function admin(method, path, body) {
  const res = await fetch(HOME + path, { method, headers: { Cookie: cookie, 'Content-Type': 'application/json' }, body: body ? JSON.stringify(body) : undefined });
  const set = res.headers.get('set-cookie');
  if (set) cookie = set.split(';')[0];
  const text = await res.text();
  let data = null;
  try { data = JSON.parse(text); } catch { /* not JSON */ }
  return { status: res.status, data };
}
async function call(key, method, path, body, raw) {
  const headers = key ? { Authorization: `Bearer ${key}` } : {};
  if (body && !raw) headers['Content-Type'] = 'application/json';
  const res = await fetch(BOX + path, { method, headers, body: raw ? body : body ? JSON.stringify(body) : undefined });
  const buf = Buffer.from(await res.arrayBuffer());
  let data = null;
  try { data = JSON.parse(buf.toString('utf8')); } catch { /* not JSON */ }
  return { status: res.status, data, buf, headers: res.headers };
}
const agent = (method, path, body, raw) => call(agentKey, method, path, body, raw);
const post = (letter) => agent('POST', '/v1/letters', letter);
// Posts a letter and waits for its final state.
async function send(letter, seconds = 20) {
  const posted = await post(letter);
  if (posted.status !== 200) return { status: 'refused', http: posted.status, ...posted.data };
  return wait(posted.data.id, seconds);
}
async function wait(id, seconds = 20) {
  const end = Date.now() + seconds * 1000;
  let letter;
  do {
    letter = (await agent('GET', `/v1/letters/${id}?wait=5`)).data;
  } while (letter && ['queued', 'taken'].includes(letter.status) && Date.now() < end);
  return letter;
}
const mailbox = (settings) => admin('POST', '/api/admin/mailbox', { on: true, url: BOX, key: '', every: 1, name: 'Hermes', write: true, ...settings });
const mailboxState = async () => (await admin('GET', '/api/admin/settings')).data.mailbox;
async function until(test, seconds = 15) {
  const end = Date.now() + seconds * 1000;
  while (Date.now() < end) {
    if (await test()) return true;
    await sleep(300);
  }
  return false;
}

try {
  check('the home server started', !!HOME, HOME);
  await admin('POST', '/api/setup', { password: adminPassword, root_dir: root.replace(/\\/g, '/') });
  check('the administrator is signed in', (await admin('GET', '/api/admin/settings')).status === 200);

  // ---- the mailbox alone
  const help = await call(null, 'GET', '/help');
  const helpText = help.buf.toString('utf8');
  check('the protocol is served without a key, with this address in it', help.status === 200 && helpText.includes('# Mailbox protocol') && helpText.includes(`${BOX}/v1/letters`) && !helpText.includes('{base}') && !helpText.includes('{keep_hours}'));
  check('no key: refused', (await call(null, 'GET', '/v1/status')).status === 401);
  check('a wrong key: refused', (await call('fma_' + '0'.repeat(64), 'GET', '/v1/status')).data.error === 'auth');
  check('the key of the home server does not open the requests of the agent', (await call(homeKey, 'GET', '/v1/status')).status === 401);
  check('the key of the agent does not open the requests of the home server', (await call(agentKey, 'GET', '/v1/home/next')).status === 401);
  let status = (await agent('GET', '/v1/status')).data;
  check('the status says nobody comes by yet', status.home_online === false && status.home_last_seen === null && status.protocol === 1 && status.max_file_bytes === 2 * 1024 * 1024, JSON.stringify(status));
  check('an unknown address answers in the same shape', (await agent('GET', '/v1/nothing')).data.error === 'not_found');

  // ---- strict letters
  const bad = async (body, code, word) => {
    const res = await agent('POST', '/v1/letters', body);
    return res.status === 400 && res.data.error === code && (!word || res.data.message.includes(word));
  };
  check('an unknown command is refused', await bad({ command: 'delete', path: 'Default' }, 'unknown_command', 'no command to delete'));
  check('an extra field is refused, by name', await bad({ command: 'list', path: 'Default', deep: 'yes' }, 'bad_letter', 'deep'));
  check('a missing path is refused', await bad({ command: 'get' }, 'bad_letter', 'path'));
  check('a path with ".." is refused', await bad({ command: 'get', path: '../secret.txt' }, 'bad_letter'));
  check('a number where text belongs is refused', await bad({ command: 'list', path: 5 }, 'bad_letter'));
  check('a file is not sent as a letter', await bad({ command: 'put', path: 'x' }, 'bad_letter', 'PUT /v1/files'));
  const notJson = await call(agentKey, 'POST', '/v1/letters', Buffer.from('list Default'), true);
  check('a body that is not JSON is refused with an example', notJson.status === 400 && notJson.data.message.includes('Example'));
  check('a file without a name is refused', (await agent('PUT', '/v1/files', randomBytes(10), true)).data.error === 'bad_name');
  check('a file name with a slash is refused', (await agent('PUT', '/v1/files?name=' + encodeURIComponent('a/b.txt'), randomBytes(10), true)).data.error === 'bad_name');

  // ---- a letter posted while the home server does not come by
  const early = (await post({ command: 'ping' })).data;
  check('a letter waits in the queue', early.status === 'queued' && /^[0-9a-f]{16}$/.test(early.id), JSON.stringify(early));
  await sleep(1500);
  check('it still waits: the mailbox is off at home', (await agent('GET', `/v1/letters/${early.id}`)).data.status === 'queued');
  check('the settings say the mailbox is off', (await mailboxState()).state === 'off');

  // ---- connecting the home server
  check('switching on without a key is refused', (await mailbox({})).data.error === 'mailbox_no_key');
  check('an address without http is refused', (await mailbox({ url: 'mailbox.example.com', key: homeKey })).data.error === 'bad_mailbox_url');
  check('a pace of 0 seconds is refused', (await mailbox({ key: homeKey, every: 0 })).data.error === 'bad_mailbox_every');
  const wrong = await mailbox({ key: agentKey });
  check('the settings are saved', wrong.status === 200 && wrong.data.mailbox.key_set === true && wrong.data.mailbox.url === BOX, JSON.stringify(wrong.data));
  check('with the key of the agent: the page says the key is refused', await until(async () => (await mailboxState()).last_error?.code === 'mailbox_auth'));
  check('the check button says the same', (await admin('POST', '/api/admin/mailbox/check')).data.error === 'mailbox_auth');
  await mailbox({ url: 'http://127.0.0.1:9', key: homeKey });
  check('a dead address: the check says the mailbox does not answer', (await admin('POST', '/api/admin/mailbox/check')).data.error === 'mailbox_unreachable');
  await mailbox({ url: HOME, key: homeKey });
  check('an address of something else: not a mailbox', (await admin('POST', '/api/admin/mailbox/check')).data.error === 'mailbox_bad_answer');
  const saved = await mailbox({ key: homeKey });
  check('the right address and key are saved; the key never comes back', saved.status === 200 && !JSON.stringify(saved.data).includes(homeKey.slice(4, 30)));
  check('the check button: the mailbox answers', (await admin('POST', '/api/admin/mailbox/check')).data.ok === true);
  check('the page says connected', await until(async () => (await mailboxState()).state === 'ok'));
  const database = Buffer.concat(readdirSync(srv).filter((f) => f.startsWith('fserver.db')).map((f) => readFileSync(join(srv, f))));
  check('the key is not in the database as text', !database.includes(homeKey) && !database.includes(homeKey.slice(4)));
  status = (await agent('GET', '/v1/status')).data;
  check('the status says the home server comes by', status.home_online === true && status.home_comes_every_seconds === 1 && !!status.home_version, JSON.stringify(status));

  // ---- letters get answers
  const pong = await wait(early.id);
  check('the early letter is answered', pong.status === 'done' && pong.answer.server === 'home file server' && /^\d+\.\d+\.\d+$/.test(pong.answer.version) && !!pong.taken && !!pong.answered, JSON.stringify(pong));
  const listRoot = await send({ command: 'list' });
  check('list: the root has the Default folder', listRoot.status === 'done' && listRoot.answer.entries.some((e) => e.name === 'Default' && e.type === 'folder'), JSON.stringify(listRoot.answer));

  // ---- a file for the home server
  const report = randomBytes(300_000);
  const sent = await agent('PUT', '/v1/files?' + new URLSearchParams({ name: 'Отчёт за май.pdf', description: 'From the agent' }), report, true);
  check('the mailbox takes the file and tells its checksum', sent.status === 200 && sent.data.command === 'put' && sent.data.file.sha256 === sha(report) && sent.data.args.folder === 'Default', JSON.stringify(sent.data));
  const stored = await wait(sent.data.id);
  check('the home server stored it in Default under a Latin name', stored.status === 'done' && stored.answer.path === 'Default/Otchiot za mai.pdf' && stored.answer.shown_as === 'Отчёт за май.pdf' && stored.answer.sha256 === sha(report), JSON.stringify(stored.answer || stored.error));
  check('the bytes on disk are the same', existsSync(join(root, 'Default', 'Otchiot za mai.pdf')) && sha(readFileSync(join(root, 'Default', 'Otchiot za mai.pdf'))) === sha(report));
  check('the file is erased from the mailbox', readdirSync(join(boxDir, 'files')).length === 0, readdirSync(join(boxDir, 'files')).join(', '));
  const inFolder = await agent('PUT', '/v1/files?' + new URLSearchParams({ name: 'notes.txt', folder: 'Inbox/2026', title: 'Notes' }), Buffer.from('hello from the agent\n'), true);
  const stored2 = await wait(inFolder.data.id);
  check('a file for another folder: the folder is made', stored2.status === 'done' && stored2.answer.path === 'Inbox/2026/notes.txt' && existsSync(join(root, 'Inbox', '2026', 'notes.txt')), JSON.stringify(stored2.answer || stored2.error));
  const listed = await send({ command: 'list', path: 'Default' });
  const entry = (listed.answer.entries || []).find((e) => e.name === 'Otchiot za mai.pdf');
  check('the file is marked as stored by the administrator through the agent', !!entry && entry.uploaded_through === 'Hermes' && entry.shown_as === 'Отчёт за май.pdf' && entry.description === 'From the agent', JSON.stringify(entry));

  // ---- a file from the home server
  const got = await send({ command: 'get', path: 'Default/Otchiot za mai.pdf' });
  check('get: the file is in the mailbox, with the name people see', got.status === 'done' && got.file.name === 'Отчёт за май.pdf' && got.file.size === report.length && got.file.sha256 === sha(report) && got.download === `/v1/letters/${got.id}/file`, JSON.stringify(got));
  const fetched = await agent('GET', got.download);
  check('the fetched bytes are the same', fetched.status === 200 && sha(fetched.buf) === sha(report) && (fetched.headers.get('content-disposition') || '').includes("filename*=UTF-8''"));
  check('the home key cannot fetch it', (await call(homeKey, 'GET', got.download)).status === 401);
  const removed = await agent('DELETE', `/v1/letters/${got.id}`);
  check('deleting the letter removes the copy in the mailbox only', removed.data.deleted === true && readdirSync(join(boxDir, 'files')).length === 0 && existsSync(join(root, 'Default', 'Otchiot za mai.pdf')));
  check('the deleted letter is gone', (await agent('GET', `/v1/letters/${got.id}`)).status === 404);

  // ---- folders and descriptions
  const folder = await send({ command: 'mkdir', path: 'Reports/Май 2026' });
  check('mkdir: made with parents, Latin on disk', folder.status === 'done' && folder.answer.path === 'Reports/Mai 2026' && existsSync(join(root, 'Reports', 'Mai 2026')), JSON.stringify(folder.answer || folder.error));
  const described = await send({ command: 'describe', path: 'Reports', title: 'Reports', description: 'Monthly reports of the agent' });
  check('describe: title and description are set', described.status === 'done' && described.answer.title === 'Reports', JSON.stringify(described.answer || described.error));

  // ---- refusals from the home server
  const missing = await send({ command: 'get', path: 'Default/nothing.txt' });
  check('get of a missing file: failed, with words', missing.status === 'failed' && missing.error.code === 'not_found' && missing.error.message.includes('no such file'), JSON.stringify(missing.error));
  check('get of a folder: failed', (await send({ command: 'get', path: 'Default' })).error?.code === 'is_folder');
  check('list of a missing folder: failed', (await send({ command: 'list', path: 'No such folder' })).error?.code === 'not_found');
  check('a failed get leaves no file in the mailbox', readdirSync(join(boxDir, 'files')).length === 0);

  // ---- a file that is too big
  const big = randomBytes(3 * 1024 * 1024);
  check('the mailbox refuses a file over its limit', (await agent('PUT', '/v1/files?name=big.bin', big, true)).data.error === 'too_big');
  writeFileSync(join(root, 'Default', 'big.bin'), big);
  const tooBig = await send({ command: 'get', path: 'Default/big.bin' }, 30);
  check('get of a file over the limit: failed, nothing left behind', tooBig.status === 'failed' && tooBig.error.code === 'too_big' && readdirSync(join(boxDir, 'files')).length === 0, JSON.stringify(tooBig.error));

  // ---- read only
  await mailbox({ write: false });
  check('read only: listing still works', (await send({ command: 'list', path: 'Default' })).status === 'done');
  check('read only: mkdir is refused', (await send({ command: 'mkdir', path: 'Nope' })).error?.code === 'forbidden' && !existsSync(join(root, 'Nope')));
  const refusedFile = await agent('PUT', '/v1/files?name=nope.txt', Buffer.from('no'), true);
  const refused = await wait(refusedFile.data.id);
  check('read only: a file is refused and erased from the mailbox', refused.status === 'failed' && refused.error.code === 'forbidden' && !existsSync(join(root, 'Default', 'nope.txt')) && readdirSync(join(boxDir, 'files')).length === 0, JSON.stringify(refused.error));
  await mailbox({ write: true });

  // ---- switched off at home, then on again
  await mailbox({ on: false });
  check('the page says switched off', await until(async () => (await mailboxState()).state === 'off', 5));
  const parked = (await post({ command: 'list', path: 'Inbox' })).data;
  await sleep(3500);
  check('switched off: letters wait', (await agent('GET', `/v1/letters/${parked.id}`)).data.status === 'queued');
  check('the status notices that nobody comes by', await until(async () => (await agent('GET', '/v1/status')).data.home_online === false, 40));

  // ---- the mailbox restarts while a letter waits
  box.kill();
  await sleep(800);
  check('the mailbox is down', await fetch(BOX + '/help').then(() => false, () => true));
  box = startBox();
  check('the mailbox is up again', await until(async () => fetch(BOX + '/help').then((r) => r.ok, () => false), 10));
  check('the waiting letter survived the restart', (await agent('GET', `/v1/letters/${parked.id}`)).data.status === 'queued');
  await mailbox({});
  const late = await wait(parked.id, 30);
  check('switched on again: the letter is answered', late.status === 'done' && late.answer.entries.some((e) => e.name === '2026'), JSON.stringify(late.answer || late.error));

  // ---- a letter taken and never answered goes back when the home server greets again
  const stuck = (await post({ command: 'ping' })).data;
  await mailbox({ on: false });
  await sleep(1500);
  let state = (await agent('GET', `/v1/letters/${stuck.id}`)).data.status;
  if (state === 'queued') {
    const hand = await call(homeKey, 'GET', '/v1/home/next');
    check('a letter is taken by hand', hand.data.letters.some((l) => l.id === stuck.id));
    check('a taken letter cannot be deleted', (await agent('DELETE', `/v1/letters/${stuck.id}`)).data.error === 'not_ready');
    await mailbox({});
    check('after the greeting it is done by the home server', (await wait(stuck.id, 30)).status === 'done');
  } else {
    check('the letter was answered before the switch', state === 'done');
    await mailbox({});
  }

  // ---- lists and the journal
  const recent = (await agent('GET', '/v1/letters?limit=5')).data;
  check('recent letters, newest first', recent.count === 5 && recent.letters[0].created >= recent.letters[4].created, JSON.stringify(recent.letters.map((l) => l.command)));
  const journal = (await admin('GET', '/api/admin/log')).data;
  const rows = journal.items || journal.rows || [];
  check('the journal has the mailbox being switched on and an upload through the agent', rows.some((r) => r.action === 'mailbox_on') && rows.some((r) => r.action === 'upload' && r.via === 'Hermes'), JSON.stringify(rows.slice(0, 3)));
  const log = readFileSync(join(srv, 'fserver.log'), 'utf8');
  check('the log of the home server has no key in it', !log.includes(homeKey) && !log.includes(agentKey) && log.includes('mailbox: connected'));
} catch (e) {
  failed++;
  console.log('  FAIL ' + (e.stack || e.message));
} finally {
  for (const child of children) child.kill();
}
console.log(failed ? `\nfailed: ${failed}` : '\nall checks passed');
process.exit(failed ? 1 : 0);
