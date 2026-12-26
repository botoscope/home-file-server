// Plays the agent against a running mailbox with a home server connected
// to it: status, ping, list, a folder, a file there and back, refusals.
// Use it to check a real installation from the agent's side.
//
//   node tests/mailbox-agent.mjs <mailbox address> <file with the agent key>
//
// The key file may be the saved output of "fserver-mailbox init": the first
// fma_ key in it is used. The key is never printed.
// It leaves one small folder at home, "Mailbox check <time>", with one text
// file: the agent cannot delete, so remove it on the page afterwards.

import { readFileSync } from 'node:fs';
import { createHash, randomBytes } from 'node:crypto';

const [baseArg, keyFile] = process.argv.slice(2);
if (!baseArg || !keyFile) {
  console.error('usage: node tests/mailbox-agent.mjs <mailbox address> <file with the agent key>');
  process.exit(2);
}
const base = baseArg.replace(/\/+$/, '');
const key = (readFileSync(keyFile, 'utf8').match(/fma_[0-9a-f]{64}/) || [])[0];
if (!key) {
  console.error('no agent key (fma_...) in ' + keyFile);
  process.exit(2);
}
const sha = (buf) => createHash('sha256').update(buf).digest('hex');
let failed = 0;
const check = (name, ok, detail = '') => {
  if (!ok) failed++;
  console.log(`${ok ? '  ok  ' : '  FAIL'} ${name}${detail ? ' :: ' + String(detail).slice(0, 300) : ''}`);
};
async function call(method, path, body, raw, withKey = true) {
  const headers = withKey ? { Authorization: `Bearer ${key}` } : {};
  if (body && !raw) headers['Content-Type'] = 'application/json';
  const res = await fetch(base + path, { method, headers, body: raw ? body : body ? JSON.stringify(body) : undefined });
  const buf = Buffer.from(await res.arrayBuffer());
  let data = null;
  try { data = JSON.parse(buf.toString('utf8')); } catch { /* not JSON */ }
  return { status: res.status, data, buf };
}
async function wait(id, seconds = 120) {
  const end = Date.now() + seconds * 1000;
  let letter;
  do {
    letter = (await call('GET', `/v1/letters/${id}?wait=25`)).data;
  } while (letter && ['queued', 'taken'].includes(letter.status) && Date.now() < end);
  return letter || {};
}
const send = async (letter) => {
  const posted = await call('POST', '/v1/letters', letter);
  return posted.status === 200 ? wait(posted.data.id) : { status: 'refused', error: posted.data };
};

try {
  const help = await call('GET', '/help', null, false, false);
  const text = help.buf.toString('utf8');
  check('the protocol is served at /help, with this address in it', help.status === 200 && text.includes('# Mailbox protocol') && text.includes(`${base}/v1/letters`), text.slice(0, 80));
  check('without a key: refused', (await call('GET', '/v1/status', null, false, false)).status === 401);
  const status = (await call('GET', '/v1/status')).data || {};
  check('the key is accepted', status.service === 'fserver-mailbox', JSON.stringify(status));
  check('the home server comes by', status.home_online === true, `last seen ${status.home_last_seen}, every ${status.home_comes_every_seconds} s`);
  if (status.home_online !== true) throw new Error('the home server is not connected: switch the mailbox on in its settings');

  const started = Date.now();
  const pong = await send({ command: 'ping' });
  check('ping is answered', pong.status === 'done', `home server ${pong.answer?.version}, ${((Date.now() - started) / 1000).toFixed(1)} s`);
  const listing = await send({ command: 'list' });
  check('list: the storage has the folder Default', listing.status === 'done' && listing.answer.entries.some((e) => e.name === 'Default'), `${listing.answer?.count} entries in the root`);
  check('a command that does not exist is refused by the mailbox', (await call('POST', '/v1/letters', { command: 'delete', path: 'Default' })).data?.error === 'unknown_command');
  check('a missing file: failed with words', (await send({ command: 'get', path: 'Default/no-such-file-' + randomBytes(4).toString('hex') })).error?.code === 'not_found');

  const stamp = new Date().toISOString().slice(0, 19).replace(/[-:]/g, '').replace('T', '-');
  const folder = `Mailbox check ${stamp}`;
  const made = await send({ command: 'mkdir', path: folder });
  if (made.status === 'failed' && made.error.code === 'forbidden') {
    check('the agent is read only here: creating is refused, as set', true);
  } else {
    check('mkdir: the folder is made', made.status === 'done' && made.answer.created === true, JSON.stringify(made.answer || made.error));
    const body = Buffer.concat([Buffer.from(`mailbox check ${stamp}\n`), randomBytes(200_000)]);
    const put = await call('PUT', '/v1/files?' + new URLSearchParams({ name: 'check.bin', folder: made.answer.path, description: 'Test file of the mailbox check; safe to delete' }), body, true);
    check('the mailbox takes a file', put.status === 200 && put.data.file.sha256 === sha(body), JSON.stringify(put.data).slice(0, 200));
    const stored = await wait(put.data.id);
    check('the home server stores it', stored.status === 'done' && stored.answer.sha256 === sha(body), JSON.stringify(stored.answer || stored.error));
    const got = await send({ command: 'get', path: stored.answer.path });
    check('get: the file comes back to the mailbox', got.status === 'done' && got.file.sha256 === sha(body), JSON.stringify(got.file || got.error));
    const fetched = await call('GET', got.download);
    check('the fetched bytes are the same', fetched.status === 200 && sha(fetched.buf) === sha(body));
    check('the letter and its copy are removed from the mailbox', (await call('DELETE', `/v1/letters/${got.id}`)).data?.deleted === true);
    const described = await send({ command: 'describe', path: made.answer.path, description: 'Made by the mailbox check; safe to delete' });
    check('describe: the folder gets a description', described.status === 'done', JSON.stringify(described.answer || described.error));
    const inside = await send({ command: 'list', path: made.answer.path });
    check('list: the file is there, marked as stored through the agent', inside.status === 'done' && inside.answer.entries.some((e) => e.name === 'check.bin' && e.uploaded_through), JSON.stringify(inside.answer?.entries));
    console.log(`\n  left at home: the folder "${made.answer.path}" with check.bin (delete it on the page)`);
  }
} catch (e) {
  failed++;
  console.log('  FAIL ' + e.message);
}
console.log(failed ? `\nfailed: ${failed}` : '\nall checks passed');
process.exit(failed ? 1 : 0);
