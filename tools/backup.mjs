#!/usr/bin/env node
// Sends a folder (as one zip archive) or a single file to the home file
// server, with the secret key the administrator made on the settings page.
// Meant to be run by a coding agent such as Claude Code, or by hand.
// Node 18 or newer, no packages.
//
//   node backup.mjs <folder or file> [options]
//
//   --to <folder>        folder on the server (default: Backups/<name>)
//   --name <file name>   name on the server (default: <name>-YYYY-MM-DD-HHMM.zip)
//   --note <text>        description shown next to the file on the server
//   --exclude a,b,c      more folder or file names to leave out of the archive
//   --all                leave nothing out
//   --server <url>       default: $HOME_SERVER_URL, else http://f.local
//   --key-file <path>    default: $HOME_SERVER_KEY_FILE, else ~/.claude/home-server-key.txt
//   --keep               keep the local archive (its path is printed)
//
// The key file holds one line, either "Authorization: Bearer fsk_..." (the
// file the settings page offers to download) or just the key. The key is
// never printed.
//
// Exit code 0: stored and the checksum matches. Anything else: not stored,
// the reason is printed.

import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream, existsSync, mkdtempSync, readFileSync, rmSync, statSync } from 'node:fs';
import http from 'node:http';
import { homedir, tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';

// Folders that can be rebuilt and only make a backup heavy.
const REBUILDABLE = ['node_modules', 'target', '.venv', 'venv', '__pycache__', '.next', '.nuxt', '.cache', '.gradle'];

function fail(message) {
  console.error('NOT STORED: ' + message);
  process.exit(1);
}

function options(argv) {
  const out = { exclude: [] };
  const rest = [];
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    const value = () => {
      if (i + 1 >= argv.length) fail(`${arg} needs a value`);
      return argv[++i];
    };
    if (arg === '--to') out.to = value();
    else if (arg === '--name') out.name = value();
    else if (arg === '--note') out.note = value();
    else if (arg === '--exclude') out.exclude.push(...value().split(',').map((s) => s.trim()).filter(Boolean));
    else if (arg === '--all') out.all = true;
    else if (arg === '--server') out.server = value();
    else if (arg === '--key-file') out.keyFile = value();
    else if (arg === '--keep') out.keep = true;
    else if (arg.startsWith('--')) fail(`unknown option ${arg}`);
    else rest.push(arg);
  }
  if (rest.length !== 1) fail('give one folder or file to send. Usage: node backup.mjs <folder or file> [--to <server folder>] [--note <text>]');
  out.source = resolve(rest[0]);
  return out;
}

function readKey(file) {
  if (!existsSync(file)) {
    fail(`there is no key file at ${file}. Ask the user to open the home server page as the administrator, ` +
      'Settings, "Keys for Claude Code", make a key, download the key file and put it there.');
  }
  const match = readFileSync(file, 'utf8').match(/fsk_[0-9a-f]{16,}/);
  if (!match) fail(`the key file ${file} holds no key (a line with fsk_... is expected).`);
  return match[0];
}

function stamp(date) {
  const p = (n) => String(n).padStart(2, '0');
  return `${date.getFullYear()}-${p(date.getMonth() + 1)}-${p(date.getDate())}-${p(date.getHours())}${p(date.getMinutes())}`;
}

function size(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let value = bytes;
  let unit = -1;
  do {
    value /= 1024;
    unit++;
  } while (value >= 1024 && unit < units.length - 1);
  return `${value.toFixed(value < 10 ? 1 : 0)} ${units[unit]}`;
}

function find7z() {
  const places = ['7z', 'C:/Program Files/7-Zip/7z.exe', 'C:/Program Files (x86)/7-Zip/7z.exe'];
  return places.find((p) => spawnSync(p, ['i'], { stdio: 'ignore', windowsHide: true }).status === 0);
}

// Packs the folder into one zip that holds it under its own name.
function pack(folder, archive, excluded) {
  const notes = [];
  const sevenZip = find7z();
  if (sevenZip) {
    // -mcu=on: names that are not ASCII are stored as UTF-8.
    // -ssw: also read files another program has open for writing.
    const args = ['a', '-tzip', '-mx=5', '-mcu=on', '-ssw', '-bso0', '-bsp0', archive, folder, ...excluded.map((name) => `-xr!${name}`)];
    const run = spawnSync(sevenZip, args, { encoding: 'utf8', windowsHide: true });
    if (run.status === 1) notes.push('some files could not be read and were left out: ' + (run.stderr || '').trim().split(/\r?\n/).slice(0, 5).join(' | '));
    else if (run.status !== 0) fail(`7-Zip could not make the archive (exit code ${run.status}): ${(run.stderr || '').trim().slice(0, 500)}`);
    return notes;
  }
  const parent = dirname(folder);
  const name = basename(folder);
  if (process.platform === 'win32') {
    // Windows ships bsdtar, which writes zip when the name ends with .zip.
    const args = ['-a', '-c', '-f', archive, ...excluded.map((e) => `--exclude=${e}`), '-C', parent, name];
    const run = spawnSync('tar', args, { encoding: 'utf8', windowsHide: true });
    if (run.status !== 0) fail(`tar could not make the archive: ${(run.stderr || '').trim().slice(0, 500)}`);
    return notes;
  }
  const args = ['-r', '-q', archive, name, ...excluded.flatMap((e) => ['-x', `*/${e}/*`, '-x', `${name}/${e}/*`])];
  const run = spawnSync('zip', args, { cwd: parent, encoding: 'utf8' });
  if (run.status !== 0) fail(`zip could not make the archive (is it installed?): ${(run.stderr || run.error?.message || '').trim().slice(0, 500)}`);
  return notes;
}

function request(method, url, key, body) {
  return new Promise((resolveRequest, reject) => {
    const headers = { Authorization: `Bearer ${key}` };
    if (body && body.length !== undefined) headers['Content-Length'] = body.length;
    if (body && body.json) headers['Content-Type'] = 'application/json';
    const req = http.request(url, { method, headers }, (res) => {
      const chunks = [];
      res.on('data', (chunk) => chunks.push(chunk));
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8');
        let json = null;
        try {
          json = JSON.parse(text);
        } catch { /* not JSON */ }
        resolveRequest({ status: res.statusCode, json, text });
      });
    });
    req.on('error', reject);
    if (body && body.stream) body.stream.pipe(req);
    else req.end(body && body.text ? body.text : undefined);
  });
}

function explainNetwork(error, server) {
  if (error.code === 'ENOTFOUND' || error.code === 'EAI_AGAIN') {
    return `this computer cannot find ${server}. Is it on the home network? If the name does not resolve here, ` +
      'set HOME_SERVER_URL to the address with numbers (it is listed on the Settings page of the server), e.g. http://192.168.1.20';
  }
  if (error.code === 'ECONNREFUSED' || error.code === 'ETIMEDOUT' || error.code === 'EHOSTUNREACH') {
    return `the server at ${server} does not answer (${error.code}). Is the server computer on and on the same network?`;
  }
  return `network error talking to ${server}: ${error.message}`;
}

const opt = options(process.argv.slice(2));
const server = (opt.server || process.env.HOME_SERVER_URL || 'http://f.local').replace(/\/+$/, '');
const key = readKey(opt.keyFile || process.env.HOME_SERVER_KEY_FILE || join(homedir(), '.claude', 'home-server-key.txt'));

if (!existsSync(opt.source)) fail(`${opt.source} does not exist.`);
const isFolder = statSync(opt.source).isDirectory();
const project = basename(opt.source).replace(/\.[^.]+$/, (ext) => (isFolder ? ext : ''));

// Ask first: a wrong key or a read-only key should not cost an archive.
let who;
try {
  who = await request('GET', `${server}/api/agent/whoami`, key);
} catch (e) {
  fail(explainNetwork(e, server));
}
if (who.status === 401) fail('the server refused the key: it is wrong or the administrator destroyed it. Ask the user for a new key file.');
if (who.status !== 200 || !who.json) fail(`unexpected answer from ${server} (HTTP ${who.status}). Is this the home file server, version with keys for programs?`);
if (!who.json.may_create) fail('this key is read only: the administrator did not allow creating anything. Ask the user for a key with "Read and create".');

let file = opt.source;
let temp = null;
let excluded = [];
let notes = [];
if (isFolder) {
  excluded = opt.all ? [] : [...new Set([...REBUILDABLE, ...opt.exclude])];
  temp = mkdtempSync(join(tmpdir(), 'home-backup-'));
  file = join(temp, opt.name || `${project}-${stamp(new Date())}.zip`);
  notes = pack(opt.source, file, excluded);
}
const remoteName = opt.name || basename(file);
const folder = opt.to || `Backups/${project}`;
const bytes = statSync(file).size;

const query = new URLSearchParams({ folder, name: remoteName });
if (opt.note) query.set('description', opt.note);
const hash = createHash('sha256');
const stream = createReadStream(file);
stream.on('data', (chunk) => hash.update(chunk));

let answer;
try {
  answer = await request('PUT', `${server}/api/agent/upload?${query}`, key, { stream, length: bytes });
} catch (e) {
  if (temp && !opt.keep) rmSync(temp, { recursive: true, force: true });
  fail(explainNetwork(e, server));
}
const local = hash.digest('hex');
const cleanUp = () => {
  if (temp && !opt.keep) rmSync(temp, { recursive: true, force: true });
};

if (answer.status !== 200 || !answer.json || !answer.json.stored) {
  cleanUp();
  fail(answer.json && answer.json.message ? answer.json.message : `HTTP ${answer.status} ${answer.text.slice(0, 300)}`);
}
if (answer.json.sha256 !== local || answer.json.size !== bytes) {
  cleanUp();
  fail(`the file arrived damaged (size ${answer.json.size} of ${bytes}, checksum differs). It is on the server as ${answer.json.path}: tell the user and send again.`);
}
cleanUp();

console.log('STORED on the home server');
console.log(`  path:     ${answer.json.path}`);
if (answer.json.shown_as) console.log(`  shown as: ${answer.json.shown_as}`);
console.log(`  size:     ${size(bytes)} (${bytes} bytes)`);
console.log(`  sha256:   ${local} (matches)`);
console.log(`  open:     ${server}/#/${answer.json.path.split('/').slice(0, -1).map(encodeURIComponent).join('/')}`);
console.log(`  marked:   uploaded by the administrator through "${who.json.key_name}"`);
if (isFolder) console.log(`  left out: ${excluded.length ? excluded.join(', ') : 'nothing'}`);
if (temp && opt.keep) console.log(`  local archive kept: ${file}`);
for (const note of notes) console.log(`  warning:  ${note}`);
