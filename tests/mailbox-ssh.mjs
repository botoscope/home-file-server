// End-to-end check of the mailbox reached through SSH. Builds a small test
// image with an SSH server and the mailbox service (tests/ssh-stand), starts
// it in Docker on loopback ports, starts a fresh home server and connects
// it through the settings: with a key file, a key with a passphrase, an RSA
// key, a password; then the refusals, a restart of the server, a changed
// server key, switching off and the way back to a plain address.
//
//   node tests/mailbox-ssh.mjs <fserver.exe> <linux fserver-mailbox> <empty work folder>
//
// Needs Docker. Nothing outside the work folder is touched; the container
// is removed and the home server stopped at the end.

import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync } from 'node:fs';
import { createHash, randomBytes } from 'node:crypto';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const [homeExe, boxBinary, workArg] = process.argv.slice(2);
if (!homeExe || !boxBinary || !workArg) {
  console.error('usage: node tests/mailbox-ssh.mjs <fserver.exe> <linux fserver-mailbox> <empty work folder>');
  process.exit(2);
}
const work = resolve(workArg);
const srv = join(work, 'srv');
const root = join(work, 'root');
const keys = join(work, 'keys');
for (const dir of [srv, root]) mkdirSync(dir, { recursive: true });
copyFileSync(homeExe, join(srv, 'fserver.exe'));

const SSH_PORT = 2422;
const BOX_PORT = 8789;
const BOX = `http://127.0.0.1:${BOX_PORT}`;
const IMAGE = 'fserver-ssh-stand';
const CONTAINER = `fserver-ssh-stand-${process.pid}`;
const password = 'pw-' + randomBytes(9).toString('hex');
const passphrase = 'phrase-' + randomBytes(9).toString('hex');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const sha = (buf) => createHash('sha256').update(buf).digest('hex');
let failed = 0;
const check = (name, ok, detail = '') => {
  if (!ok) failed++;
  console.log(`${ok ? '  ok  ' : '  FAIL'} ${name}${detail ? ' :: ' + String(detail).slice(0, 300) : ''}`);
};
const docker = (...args) => spawnSync('docker', args, { encoding: 'utf8', windowsHide: true, env: { ...process.env, MSYS_NO_PATHCONV: '1' } });

// ---------------------------------------------------------------- the stand
const standDir = join(dirname(fileURLToPath(import.meta.url)), 'ssh-stand');
const built = docker('build', '-q', '-t', IMAGE, standDir);
check('the test image is built', built.status === 0, built.stderr);
const created = docker('create', '--name', CONTAINER, '-p', `127.0.0.1:${SSH_PORT}:22`, '-p', `127.0.0.1:${BOX_PORT}:8787`,
  '-e', `STAND_PASSWORD=${password}`, '-e', `STAND_PASSPHRASE=${passphrase}`, IMAGE);
check('the container is created', created.status === 0, created.stderr);
docker('cp', resolve(boxBinary), `${CONTAINER}:/fserver-mailbox`);
check('the container started', docker('start', CONTAINER).status === 0);

const children = [];
let cookie = '';
let HOME = '';
async function admin(method, path, body) {
  const res = await fetch(HOME + path, { method, headers: { Cookie: cookie, 'Content-Type': 'application/json' }, body: body ? JSON.stringify(body) : undefined });
  const set = res.headers.get('set-cookie');
  if (set) cookie = set.split(';')[0];
  const text = await res.text();
  let data = null;
  try { data = JSON.parse(text); } catch { /* not JSON */ }
  return { status: res.status, data };
}
let agentKey = '';
let homeKey = '';
async function agent(method, path, body, raw) {
  const headers = { Authorization: `Bearer ${agentKey}` };
  if (body && !raw) headers['Content-Type'] = 'application/json';
  const res = await fetch(BOX + path, { method, headers, body: raw ? body : body ? JSON.stringify(body) : undefined });
  const buf = Buffer.from(await res.arrayBuffer());
  let data = null;
  try { data = JSON.parse(buf.toString('utf8')); } catch { /* not JSON */ }
  return { status: res.status, data, buf };
}
async function wait(id, seconds = 20) {
  const end = Date.now() + seconds * 1000;
  let letter;
  do {
    letter = (await agent('GET', `/v1/letters/${id}?wait=5`)).data;
  } while (letter && ['queued', 'taken'].includes(letter.status) && Date.now() < end);
  return letter;
}
async function send(letter, seconds = 20) {
  const posted = await agent('POST', '/v1/letters', letter);
  if (posted.status !== 200) return { status: 'refused', http: posted.status, ...posted.data };
  return wait(posted.data.id, seconds);
}
async function until(test, seconds = 20) {
  const end = Date.now() + seconds * 1000;
  while (Date.now() < end) {
    try {
      if (await test()) return true;
    } catch { /* the stand may be restarting */ }
    await sleep(300);
  }
  return false;
}
const keyFile = (name) => join(keys, name).replace(/\\/g, '/');
// The settings of the SSH way; `every` is long on purpose: only letters
// taken at once can be answered quickly.
const viaSsh = (settings) => admin('POST', '/api/admin/mailbox', {
  on: true, url: '', key: '', every: 30, name: 'Hermes', write: true,
  mode: 'ssh', ssh_host: '127.0.0.1', ssh_port: SSH_PORT, ssh_user: 'box',
  ssh_auth: 'key', ssh_key_path: keyFile('id_plain'), ssh_secret: '', ssh_target: '', ...settings,
});
const state = async () => (await admin('GET', '/api/admin/settings')).data.mailbox;
const connectionCheck = async () => {
  const res = await admin('POST', '/api/admin/mailbox/check');
  return res.status === 200 ? 'ok' : res.data && res.data.error;
};
const connected = (seconds = 25) => until(async () => (await state()).state === 'ok', seconds);
// How many SSH sessions of the user the server holds right now.
const sessions = () => Number(docker('exec', CONTAINER, 'sh', '-c', "ps | grep -c '[s]shd.*box'").stdout.trim() || 0);
const fingerprints = () => docker('exec', CONTAINER, 'sh', '-c', 'for f in /etc/ssh/ssh_host_*_key.pub; do ssh-keygen -lf $f; done').stdout;

try {
  // The stand makes its keys at the first start; take them out.
  check('the SSH server and the mailbox answer', await until(async () => (await fetch(BOX + '/help')).status === 200, 30));
  await sleep(500);
  const shown = docker('exec', CONTAINER, 'cat', '/box-keys.txt').stdout;
  agentKey = (shown.match(/fma_[0-9a-f]{64}/) || [])[0];
  homeKey = (shown.match(/fmh_[0-9a-f]{64}/) || [])[0];
  check('the mailbox showed its two keys', !!agentKey && !!homeKey);
  check('the key files are copied out', docker('cp', `${CONTAINER}:/keys`, keys).status === 0 && existsSync(join(keys, 'id_plain')));

  const home = spawn(join(srv, 'fserver.exe'), ['run'], {
    cwd: srv, stdio: 'ignore', windowsHide: true,
    env: { ...process.env, FSERVER_BIND: '127.0.0.1', FSERVER_MDNS: '0' },
  });
  children.push(home);
  for (let i = 0; i < 50 && !HOME; i++) {
    await sleep(200);
    const log = existsSync(join(srv, 'fserver.log')) ? readFileSync(join(srv, 'fserver.log'), 'utf8') : '';
    const port = (log.match(/listening on 127\.0\.0\.1:(\d+)/) || [])[1];
    if (port) HOME = `http://127.0.0.1:${port}`;
  }
  check('the home server started', !!HOME, HOME);
  await admin('POST', '/api/setup', { password: 'adm-' + randomBytes(9).toString('hex'), root_dir: root.replace(/\\/g, '/') });
  let box = await state();
  check('a fresh server: a plain address is the way, the SSH fields are empty', box.mode === 'direct' && box.ssh.host === '' && box.ssh.port === 22 && box.ssh.auth === 'key' && box.ssh.target === '127.0.0.1:8787' && box.ssh.secret_set === false, JSON.stringify(box));

  // ---- what the form refuses
  const refused = async (settings, code) => {
    const res = await viaSsh({ key: homeKey, ...settings });
    return res.status === 400 && res.data.error === code ? true : (console.log('     got', res.status, JSON.stringify(res.data)), false);
  };
  check('no server address: refused', await refused({ ssh_host: '' }, 'bad_mailbox_ssh_host'));
  check('an address with a space: refused', await refused({ ssh_host: 'my server' }, 'bad_mailbox_ssh_host'));
  check('a port out of range: refused', await refused({ ssh_port: 70000 }, 'bad_mailbox_ssh_host'));
  check('no user name: refused', await refused({ ssh_user: ' ' }, 'bad_mailbox_ssh_user'));
  check('a user name with an at sign: refused', await refused({ ssh_user: 'box@host' }, 'bad_mailbox_ssh_user'));
  check('no path to the key: refused', await refused({ ssh_key_path: '' }, 'bad_mailbox_ssh_key_path'));
  check('a path with no file behind it: refused', await refused({ ssh_key_path: keyFile('no-such-key') }, 'mailbox_ssh_key_file'));
  check('the password way without a password: refused', await refused({ ssh_auth: 'password' }, 'mailbox_ssh_no_password'));
  check('a place of the mailbox without a port: refused', await refused({ ssh_target: '127.0.0.1' }, 'bad_mailbox_ssh_target'));
  check('an unknown way: refused', await refused({ mode: 'pigeon' }, 'bad_request'));
  check('nothing of that was stored', (await state()).mode === 'direct' && (await state()).key_set === false);

  // ---- a key file
  let saved = await viaSsh({ key: homeKey, ssh_key_path: `"${keyFile('id_plain')}"` });
  check('the SSH way with a key file is saved', saved.status === 200 && saved.data.mailbox.mode === 'ssh' && saved.data.mailbox.ssh.user === 'box', JSON.stringify(saved.data));
  check('quotes around the path are dropped', saved.data.mailbox.ssh.key_path === keyFile('id_plain'), saved.data.mailbox.ssh.key_path);
  check('"Check the connection" passes', (await connectionCheck()) === 'ok');
  check('the home server connects by itself', await connected());
  box = await state();
  const hostKeys = fingerprints();
  check('the key of the server is remembered and is really its key', /^SHA256:/.test(box.ssh.server_key) && hostKeys.includes(box.ssh.server_key), `${box.ssh.server_key} :: ${hostKeys}`);
  let status = (await agent('GET', '/v1/status')).data;
  check('one SSH connection is open on the server', sessions() >= 1, String(sessions()));
  check('the mailbox sees the home server waiting for letters', status.home_online === true && status.home_instant === true && status.version === '1.2.0', JSON.stringify(status));

  let started = Date.now();
  let ping = await send({ command: 'ping' });
  let took = Date.now() - started;
  check('a letter is answered at once, not at the next visit', ping.status === 'done' && took < 3000, `${took} ms, ${JSON.stringify(ping)}`);
  const quick = [];
  for (let i = 0; i < 5; i++) {
    started = Date.now();
    const again = await send({ command: 'ping' });
    quick.push(again.status === 'done' ? Date.now() - started : 99999);
  }
  check('five more letters, each answered at once', Math.max(...quick) < 3000, quick.join(' ms, ') + ' ms');
  check('a folder is created through the tunnel', (await send({ command: 'mkdir', path: 'Default/SSH way' })).status === 'done');
  const payload = randomBytes(300 * 1024);
  const put = await agent('PUT', `/v1/files?folder=${encodeURIComponent('Default/SSH way')}&name=tunnel.bin&sha256=${sha(payload)}`, payload, true);
  const stored = put.status === 200 ? await wait(put.data.id, 30) : null;
  check('a 300 KB file travels home through the tunnel', !!stored && stored.status === 'done' && stored.answer.sha256 === sha(payload), JSON.stringify(stored || put.data));
  const asked = await send({ command: 'get', path: 'Default/SSH way/tunnel.bin' }, 30);
  const fetched = asked.status === 'done' ? await agent('GET', `/v1/letters/${asked.id}/file`) : null;
  check('and comes back the same', !!fetched && sha(fetched.buf) === sha(payload), JSON.stringify(asked));

  // ---- the server goes away and comes back
  docker('restart', '-t', '1', CONTAINER);
  check('after a restart of the server the home server connects again by itself', await until(async () => {
    const s = (await agent('GET', '/v1/status')).data;
    return s.home_instant === true;
  }, 60));
  ping = await send({ command: 'ping' });
  check('and letters are answered again', ping.status === 'done', JSON.stringify(ping));
  check('the settings page shows the connection', await connected(15));

  // ---- a key with a passphrase
  saved = await viaSsh({ ssh_key_path: keyFile('id_locked') });
  check('a protected key without its passphrase: the check says so', saved.status === 200 && (await connectionCheck()) === 'mailbox_ssh_key_locked');
  check('the settings page shows the same reason', await until(async () => {
    const s = await state();
    return s.state === 'error' && s.last_error && s.last_error.code === 'mailbox_ssh_key_locked';
  }));
  await viaSsh({ ssh_key_path: keyFile('id_locked'), ssh_secret: 'not the passphrase' });
  check('a wrong passphrase: the check says so', (await connectionCheck()) === 'mailbox_ssh_key_locked');
  saved = await viaSsh({ ssh_key_path: keyFile('id_locked'), ssh_secret: passphrase });
  check('the right passphrase: connected', saved.data.mailbox.ssh.secret_set === true && (await connectionCheck()) === 'ok' && (await connected()));
  saved = await viaSsh({ ssh_key_path: keyFile('id_locked') });
  check('saving again without typing it keeps the passphrase', saved.data.mailbox.ssh.secret_set === true && (await connectionCheck()) === 'ok');
  check('a letter goes through', (await send({ command: 'ping' })).status === 'done');

  // ---- other keys
  saved = await viaSsh({ ssh_key_path: keyFile('id_rsa') });
  check('another key file drops the stored passphrase', saved.data.mailbox.ssh.secret_set === false);
  check('an RSA key: connected', (await connectionCheck()) === 'ok' && (await connected()) && (await send({ command: 'ping' })).status === 'done');
  await viaSsh({ ssh_key_path: keyFile('id_stranger') });
  check('a key the server does not know: refused, said in words', (await connectionCheck()) === 'mailbox_ssh_auth');
  await viaSsh({ ssh_key_path: keyFile('id_plain.pub') });
  check('the public half instead of the key: said in words', (await connectionCheck()) === 'mailbox_ssh_key_bad');

  // ---- a key chosen on the page: its text is sent and kept on the server
  const plainText = readFileSync(join(keys, 'id_plain'), 'utf8');
  const keyBody = plainText.split('\n')[1];
  saved = await viaSsh({ ssh_key_path: '', ssh_key_text: plainText, ssh_key_name: 'C:\\fakepath\\id_plain' });
  check('a chosen key is taken: kept on the server under its file name, no path', saved.status === 200 && saved.data.mailbox.ssh.key_stored === true && saved.data.mailbox.ssh.key_name === 'id_plain' && saved.data.mailbox.ssh.key_path === '', JSON.stringify(saved.data));
  check('with the kept key: connected', (await connectionCheck()) === 'ok' && (await connected()) && (await send({ command: 'ping' })).status === 'done');
  saved = await viaSsh({ ssh_key_path: '' });
  check('saving again without a file keeps the key', saved.status === 200 && saved.data.mailbox.ssh.key_stored === true && (await connectionCheck()) === 'ok');
  check('the kept key is never given back', !JSON.stringify((await admin('GET', '/api/admin/settings')).data).includes(keyBody) && !JSON.stringify(saved.data).includes(keyBody));
  await sleep(500);
  check('and is not in the database as plain text', !readdirSync(srv).filter((name) => name.startsWith('fserver.db')).map((name) => readFileSync(join(srv, name)).toString('latin1')).join('').includes(keyBody));
  const lockedText = readFileSync(join(keys, 'id_locked'), 'utf8').replace(/\n/g, '\r\n');
  saved = await viaSsh({ ssh_key_path: '', ssh_key_text: lockedText, ssh_key_name: 'id_locked' });
  check('a chosen protected key without its passphrase: taken, and the check says what is missing', saved.status === 200 && saved.data.mailbox.ssh.key_name === 'id_locked' && (await connectionCheck()) === 'mailbox_ssh_key_locked');
  saved = await viaSsh({ ssh_key_path: '', ssh_secret: passphrase });
  check('the passphrase added later: connected', saved.status === 200 && (await connectionCheck()) === 'ok' && (await connected()));
  const refusedKey = async (text, code) => {
    const res = await viaSsh({ ssh_key_path: '', ssh_key_text: text, ssh_key_name: 'some file' });
    return res.status === 400 && res.data.error === code ? true : (console.log('     got', res.status, JSON.stringify(res.data)), false);
  };
  check('the public half is not taken as a key', await refusedKey(readFileSync(join(keys, 'id_plain.pub'), 'utf8'), 'mailbox_ssh_key_bad'));
  check('some other file is not taken as a key', await refusedKey('Shopping list:\n- bread\n- milk\n', 'mailbox_ssh_key_bad'));
  check('a big file is not taken as a key', await refusedKey('-----BEGIN OPENSSH PRIVATE KEY-----\n' + 'A'.repeat(40 * 1024), 'mailbox_ssh_key_big'));
  box = await state();
  check('after a refused file the kept key is still there and works', box.ssh.key_stored === true && box.ssh.key_name === 'id_locked' && (await connectionCheck()) === 'ok');
  saved = await viaSsh({ ssh_key_path: keyFile('id_rsa') });
  check('a typed path replaces the kept key', saved.status === 200 && saved.data.mailbox.ssh.key_stored === false && saved.data.mailbox.ssh.key_name === '' && saved.data.mailbox.ssh.key_path === keyFile('id_rsa') && saved.data.mailbox.ssh.secret_set === false && (await connectionCheck()) === 'ok');
  check('no path and no kept key: refused', (await viaSsh({ ssh_key_path: '' })).data.error === 'bad_mailbox_ssh_key_path');

  // ---- a user that may only reach the mailbox
  await viaSsh({ ssh_user: 'tunnel', ssh_key_path: keyFile('id_tunnel') });
  check('a user without a shell, with a key limited to the mailbox: connected', (await connectionCheck()) === 'ok' && (await connected()) && (await send({ command: 'ping' })).status === 'done');
  await viaSsh({ ssh_user: 'tunnel', ssh_key_path: keyFile('id_tunnel'), ssh_target: '127.0.0.1:22' });
  check('that key reaches nothing else on the server', (await connectionCheck()) === 'mailbox_ssh_forward');
  await viaSsh({ ssh_user: 'tunnel', ssh_key_path: keyFile('id_plain') });
  check('and the user takes no other key', (await connectionCheck()) === 'mailbox_ssh_auth');

  // ---- a password
  saved = await viaSsh({ ssh_auth: 'password', ssh_secret: password });
  check('the password way is saved', saved.status === 200 && saved.data.mailbox.ssh.auth === 'password' && saved.data.mailbox.ssh.secret_set === true, JSON.stringify(saved.data));
  check('with the password: connected', (await connectionCheck()) === 'ok' && (await connected()));
  started = Date.now();
  ping = await send({ command: 'ping' });
  check('a letter is answered at once this way too', ping.status === 'done' && Date.now() - started < 3000);
  saved = await viaSsh({ ssh_auth: 'password' });
  check('saving again without typing it keeps the password', saved.status === 200 && (await connectionCheck()) === 'ok');
  await viaSsh({ ssh_auth: 'password', ssh_secret: 'wrong-' + password });
  check('a wrong password: refused, said in words', (await connectionCheck()) === 'mailbox_ssh_auth');
  check('the settings page shows the same reason', await until(async () => {
    const s = await state();
    return s.state === 'error' && s.last_error && s.last_error.code === 'mailbox_ssh_auth';
  }));
  await viaSsh({ ssh_auth: 'password', ssh_secret: password, ssh_user: 'nobody-here' });
  check('an unknown user: refused', (await connectionCheck()) === 'mailbox_ssh_auth');

  // ---- wrong places
  await viaSsh({ ssh_port: 2499 });
  check('a port where no SSH server listens: said in words', (await connectionCheck()) === 'mailbox_ssh_unreachable');
  await viaSsh({ ssh_target: '127.0.0.1:9' });
  check('signed in, but no mailbox at that place: said in words', (await connectionCheck()) === 'mailbox_ssh_forward');
  check('the settings page shows the same reason', await until(async () => {
    const s = await state();
    return s.state === 'error' && s.last_error && s.last_error.code === 'mailbox_ssh_forward';
  }));

  // ---- the server shows another key
  await viaSsh({});
  check('back to the good settings: connected', (await connectionCheck()) === 'ok' && (await connected()));
  const firstKey = (await state()).ssh.server_key;
  docker('exec', CONTAINER, 'sh', '-c', 'rm -f /etc/ssh/ssh_host_*');
  docker('restart', '-t', '1', CONTAINER);
  await until(async () => (await fetch(BOX + '/help')).status === 200, 30);
  check('a server with another key is refused', await until(async () => {
    const s = await state();
    return s.state === 'error' && s.last_error && s.last_error.code === 'mailbox_ssh_host_changed';
  }, 60), JSON.stringify(await state()));
  check('the check names the reason', (await connectionCheck()) === 'mailbox_ssh_host_changed');
  check('nothing is taken from that server', (await agent('GET', '/v1/status')).data.home_instant === false);
  saved = await viaSsh({ ssh_forget_server: true });
  check('"Forget it" clears the remembered key', saved.status === 200 && saved.data.mailbox.ssh.server_key === '');
  check('and the home server connects to the new key', await connected(30));
  const secondKey = (await state()).ssh.server_key;
  check('the new key is remembered', /^SHA256:/.test(secondKey) && secondKey !== firstKey && fingerprints().includes(secondKey), `${firstKey} -> ${secondKey}`);
  check('letters go through again', (await send({ command: 'ping' })).status === 'done');

  // ---- switching off while a request is hanging
  await viaSsh({ on: false });
  await sleep(1500);
  const lonely = await agent('POST', '/v1/letters', { command: 'ping' });
  await sleep(4000);
  status = (await agent('GET', '/v1/status')).data;
  const waiting = (await agent('GET', `/v1/letters/${lonely.data.id}`)).data;
  check('switched off: the letter stays in the mailbox', waiting.status === 'queued' && (await state()).state === 'off', JSON.stringify(waiting));
  check('switched off: the SSH connection is closed', sessions() === 0 && status.home_instant === false, `${sessions()} session(s), ${JSON.stringify(status)}`);
  await viaSsh({});
  check('switched on: the letter is answered', (await wait(lonely.data.id, 40)).status === 'done');

  // ---- back to a plain address
  saved = await admin('POST', '/api/admin/mailbox', { on: true, url: BOX, key: '', every: 1, name: 'Hermes', write: true, mode: 'direct' });
  check('the way back to a plain address', saved.status === 200 && saved.data.mailbox.mode === 'direct' && saved.data.mailbox.url === BOX, JSON.stringify(saved.data));
  check('the SSH fields are kept for later', saved.data.mailbox.ssh.host === '127.0.0.1' && saved.data.mailbox.ssh.user === 'box' && saved.data.mailbox.ssh.key_path === keyFile('id_plain'));
  check('it works by visits again', (await connected()) && (await send({ command: 'ping' })).status === 'done');
  await sleep(1500);
  check('the mailbox sees visits, not a waiting request', (await agent('GET', '/v1/status')).data.home_instant === false);
  check('no SSH connection is left open', sessions() === 0, String(sessions()));
  saved = await viaSsh({});
  check('and to SSH again, the address is kept', saved.data.mailbox.mode === 'ssh' && saved.data.mailbox.url === BOX && (await connected()));
  // An old page does not send the way: it stays as it is.
  saved = await admin('POST', '/api/admin/mailbox', { on: true, url: BOX, key: '', every: 5, name: 'Hermes', write: true });
  check('a save without the way leaves it alone', saved.status === 200 && saved.data.mailbox.mode === 'ssh');

  // ---- secrets and traces
  await viaSsh({ ssh_auth: 'password', ssh_secret: password });
  const settingsText = JSON.stringify((await admin('GET', '/api/admin/settings')).data);
  check('the settings never give the password, the passphrase or the key back', ![password, passphrase, homeKey].some((secret) => settingsText.includes(secret)));
  await sleep(500);
  const onDisk = readdirSync(srv).filter((name) => name.startsWith('fserver.db')).map((name) => readFileSync(join(srv, name)).toString('latin1')).join('');
  check('the database does not hold them as plain text', onDisk.length > 0 && ![password, passphrase, homeKey].some((secret) => onDisk.includes(secret)));
  const logText = readFileSync(join(srv, 'fserver.log'), 'utf8');
  check('the log does not hold them either', ![password, passphrase, homeKey].some((secret) => logText.includes(secret)));
  check('the log names the server and how letters are taken', logText.includes(`connected to box@127.0.0.1:${SSH_PORT} (SSH), letters are taken at once`), logText.split('\n').filter((l) => l.includes('mailbox')).slice(-3).join(' | '));
  const journal = (await admin('GET', '/api/admin/log?limit=50')).data;
  const entries = JSON.stringify(journal);
  check('the journal names the server the mailbox was switched on for', entries.includes(`box@127.0.0.1:${SSH_PORT} (SSH)`), entries.slice(0, 300));
} catch (e) {
  check('the run went through without a crash', false, e && e.stack ? e.stack : e);
} finally {
  for (const child of children) child.kill();
  docker('rm', '-f', CONTAINER);
}

console.log(failed ? `\n${failed} check(s) FAILED` : '\nall checks passed');
process.exit(failed ? 1 : 0);
