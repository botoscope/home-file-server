// End-to-end check of the storage index: a folder that was full before the
// server came is taken in once, nothing in it is renamed, folders show
// their size and number of files, files put there behind the server's back
// are noticed by themselves, a restart reads only what changed, and the
// server does no disk work while nothing happens.
//
//   node tests/index.mjs <fserver.exe> <empty work folder>
//
// Nothing outside the work folder is touched. The server is stopped at the
// end; the folder is left for inspection.

import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { join, resolve } from 'node:path';

const [exe, workArg] = process.argv.slice(2);
if (!exe || !workArg) {
  console.error('usage: node tests/index.mjs <fserver.exe> <empty work folder>');
  process.exit(2);
}
const work = resolve(workArg);
const srv = join(work, 'srv');
const root = join(work, 'root');
const root2 = join(work, 'root2');
for (const dir of [srv, root, root2]) mkdirSync(dir, { recursive: true });
copyFileSync(exe, join(srv, 'fserver.exe'));

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let failed = 0;
const check = (name, ok, detail = '') => {
  if (!ok) failed++;
  console.log(`${ok ? '  ok  ' : '  FAIL'} ${name}${detail ? ' :: ' + String(detail).slice(0, 300) : ''}`);
};
const bytes = (n) => Buffer.alloc(n, 0x61);
const logText = () => (existsSync(join(srv, 'fserver.log')) ? readFileSync(join(srv, 'fserver.log'), 'utf8') : '');
const count = (text, part) => text.split(part).length - 1;

// The storage as somebody had it before the server: names in Russian, a
// nested folder, an empty one.
mkdirSync(join(root, 'Фото', 'Отпуск'), { recursive: true });
mkdirSync(join(root, 'Пустая'));
writeFileSync(join(root, 'Фото', 'Отпуск', 'море.jpg'), bytes(1000));
writeFileSync(join(root, 'Фото', 'кот.png'), bytes(300));
writeFileSync(join(root, 'readme.txt'), bytes(5));
mkdirSync(join(root2, 'Second'));
writeFileSync(join(root2, 'Second', 'two.txt'), bytes(22));
writeFileSync(join(root2, 'one.txt'), bytes(11));

let home = null;
let HOME = '';
async function start() {
  const seen = count(logText(), 'listening on');
  home = spawn(join(srv, 'fserver.exe'), ['run'], {
    cwd: srv, stdio: 'ignore', windowsHide: true,
    env: { ...process.env, FSERVER_BIND: '127.0.0.1', FSERVER_MDNS: '0' },
  });
  for (let i = 0; i < 50; i++) {
    await sleep(200);
    const ports = [...logText().matchAll(/listening on 127\.0\.0\.1:(\d+)/g)];
    if (ports.length > seen) {
      HOME = `http://127.0.0.1:${ports[ports.length - 1][1]}`;
      return true;
    }
  }
  return false;
}
async function stop() {
  const gone = new Promise((r) => home.once('exit', r));
  home.kill();
  await gone;
}

const adminPassword = 'adm-' + randomBytes(9).toString('hex');
const userPin = 'pin-' + randomBytes(6).toString('hex');
const jars = { admin: '', user: '' };
async function as(who, method, path, body, raw) {
  const headers = { Cookie: jars[who] };
  if (body && !raw) headers['Content-Type'] = 'application/json';
  const res = await fetch(HOME + path, { method, headers, body: raw ? body : body ? JSON.stringify(body) : undefined });
  const set = res.headers.get('set-cookie');
  if (set) jars[who] = set.split(';')[0];
  const text = await res.text();
  let data = null;
  try { data = JSON.parse(text); } catch { /* not JSON */ }
  return { status: res.status, data };
}
const q = encodeURIComponent;
const list = async (who, path) => (await as(who, 'GET', '/api/list?path=' + q(path))).data;
const entry = async (who, path, name) => ((await list(who, path))?.entries || []).find((e) => e.name === name);
const find = async (who, words) => (await as(who, 'GET', '/api/search?q=' + q(words))).data;
// Waits until the test holds; tells how long it took.
async function until(test, seconds = 8) {
  const started = Date.now();
  while (Date.now() - started < seconds * 1000) {
    if (await test()) return Date.now() - started;
    await sleep(100);
  }
  return -1;
}
const totals = (e) => (e ? `${e.files} files, ${e.size} bytes` : 'no such folder');
// Disk work of the server process so far: reads, writes and other requests.
function diskWork() {
  const out = spawnSync('powershell', ['-NoProfile', '-Command',
    `$p = Get-CimInstance Win32_Process -Filter "ProcessId=${home.pid}"; "$($p.ReadOperationCount) $($p.WriteOperationCount) $($p.OtherOperationCount)"`],
  { encoding: 'utf8', windowsHide: true });
  return out.stdout.trim().split(/\s+/).map(Number);
}

try {
  check('the server starts', await start());

  console.log('== a storage that was full before the server came');
  check('setup', (await as('admin', 'POST', '/api/setup', { password: adminPassword, root_dir: root })).data?.ok === true);
  check('the storage is taken in', (await until(() => logText().includes('index: the storage is taken in: 3 files in 4 folders'))) >= 0, logText().split('\n').filter((l) => l.includes('index')).join(' | '));
  check('names on disk stay as they were', existsSync(join(root, 'Фото', 'Отпуск', 'море.jpg')) && readdirSync(root).includes('Пустая'), readdirSync(root).join(', '));
  let photos = await entry('admin', '', 'Фото');
  check('a folder shows what is in it with the folders below', photos?.size === 1300 && photos?.files === 2, totals(photos));
  const inner = await entry('admin', 'Фото', 'Отпуск');
  check('a folder inside shows its own', inner?.size === 1000 && inner?.files === 1, totals(inner));
  const empty = await entry('admin', '', 'Пустая');
  check('an empty folder shows zero', empty?.size === 0 && empty?.files === 0, totals(empty));
  const sea = await find('admin', 'море');
  check('a file that was there before is found by its name', sea?.hits?.[0]?.path === 'Фото/Отпуск/море.jpg' && sea.partial === false, JSON.stringify(sea));
  check('and by a part of the name in other letters', (await find('admin', 'МОР'))?.total === 1);

  console.log('== a change made through the server shows at once');
  const up = await as('admin', 'PUT', `/api/upload?dir=${q('Фото/Отпуск')}&name=${q('новый.txt')}`, bytes(40), true);
  check('upload', up.status === 200, JSON.stringify(up.data));
  photos = await entry('admin', '', 'Фото');
  check('the folders above count the new file in the very next listing', photos?.size === 1340 && photos?.files === 3, totals(photos));
  const fresh = await find('admin', 'новый');
  check('and the very next search finds it', fresh?.total === 1 && fresh.hits[0].folder === 'Фото/Отпуск', JSON.stringify(fresh));
  check('an uploaded file gets a Latin name on disk, as before', fresh?.hits?.[0]?.name === 'novyi.txt' && fresh.hits[0].label === 'новый.txt', JSON.stringify(fresh?.hits?.[0]));
  check('a new folder made through the server', (await as('admin', 'POST', '/api/mkdir', { dir: '', name: 'Общее' })).status === 200);
  const common = (await list('admin', '')).entries.find((e) => e.label === 'Общее');
  check('shows zero at once', common?.size === 0 && common?.files === 0, totals(common));

  console.log('== files put there behind the back of the server');
  writeFileSync(join(root, 'Фото', 'Отпуск', 'direct.bin'), bytes(50));
  let took = await until(async () => (await entry('admin', '', 'Фото'))?.files === 4);
  photos = await entry('admin', '', 'Фото');
  check(`a file copied in is counted by itself (${took} ms)`, took >= 0 && photos?.size === 1390, totals(photos));
  check('and found', (await find('admin', 'direct'))?.hits?.[0]?.path === 'Фото/Отпуск/direct.bin');

  mkdirSync(join(root, 'Новая папка', 'a', 'b'), { recursive: true });
  writeFileSync(join(root, 'Новая папка', 'a', 'b', 'глубоко.txt'), bytes(70));
  writeFileSync(join(root, 'Новая папка', 'рядом.txt'), bytes(30));
  took = await until(async () => (await entry('admin', '', 'Новая папка'))?.files === 2);
  const copied = await entry('admin', '', 'Новая папка');
  check(`a folder copied in is taken in whole (${took} ms)`, took >= 0 && copied?.size === 100, totals(copied));
  check('it is not renamed on disk', existsSync(join(root, 'Новая папка', 'a', 'b', 'глубоко.txt')) && !copied?.label, JSON.stringify(copied));
  const deep = await find('admin', 'глубоко');
  check('a file deep inside it is found, with the way to it', deep?.hits?.[0]?.path === 'Новая папка/a/b/глубоко.txt' && deep.hits[0].trail.join('/') === 'Новая папка/a/b', JSON.stringify(deep));

  rmSync(join(root, 'Фото', 'кот.png'));
  took = await until(async () => (await entry('admin', '', 'Фото'))?.files === 3);
  photos = await entry('admin', '', 'Фото');
  check(`a file taken away is not counted any more (${took} ms)`, took >= 0 && photos?.size === 1090, totals(photos));
  check('and not found', (await find('admin', 'кот'))?.total === 0);

  writeFileSync(join(root, 'Фото', 'Отпуск', 'direct.bin'), bytes(450));
  took = await until(async () => (await entry('admin', '', 'Фото'))?.size === 1490);
  check(`a file that grew is measured again (${took} ms)`, took >= 0, totals(await entry('admin', '', 'Фото')));

  renameSync(join(root, 'Фото', 'Отпуск'), join(root, 'Фото', 'Лето'));
  took = await until(async () => (await find('admin', 'море'))?.hits?.[0]?.path === 'Фото/Лето/море.jpg');
  photos = await entry('admin', '', 'Фото');
  check(`a folder renamed in Explorer is followed (${took} ms)`, took >= 0 && photos?.size === 1490 && photos?.files === 3, totals(photos));
  check('nothing is left under the old name', (await find('admin', 'direct'))?.hits?.map((h) => h.path).join() === 'Фото/Лето/direct.bin');

  rmSync(join(root, 'Новая папка'), { recursive: true });
  took = await until(async () => !(await entry('admin', '', 'Новая папка')) && (await find('admin', 'глубоко'))?.total === 0);
  check(`a folder taken away is forgotten with all it held (${took} ms)`, took >= 0);

  console.log('== private folders');
  check('a user', (await as('admin', 'POST', '/api/admin/users', { name: 'Anna', pin: userPin, perms: 63 })).status === 200);
  check('signs in', (await as('user', 'POST', '/api/login', { pin: userPin })).data?.ok === true);
  check('the admin makes a folder inside Фото', (await as('admin', 'POST', '/api/mkdir', { dir: 'Фото', name: 'Secret' })).status === 200);
  check('and puts a file there', (await as('admin', 'PUT', `/api/upload?dir=${q('Фото/Secret')}&name=hidden.bin`, bytes(500), true)).status === 200);
  check('and makes it private', (await as('admin', 'POST', '/api/private', { path: 'Фото/Secret', private: true })).data?.ok === true);
  photos = await entry('admin', '', 'Фото');
  check('the admin sees everything counted', photos?.size === 1990 && photos?.files === 4, totals(photos));
  const forUser = await entry('user', '', 'Фото');
  check('a user sees the folder without what is private in it', forUser?.size === 1490 && forUser?.files === 3, totals(forUser));

  console.log('== programs with a key');
  const key = (await as('admin', 'POST', '/api/admin/agent-keys', { name: 'Test', write: false })).data?.key;
  const res = await fetch(HOME + '/api/agent/list?path=', { headers: { Authorization: `Bearer ${key}` } });
  const forProgram = ((await res.json()).entries || []).find((e) => e.name === 'Фото');
  check('a program sees the size and the number of files of a folder', forProgram?.size === 1990 && forProgram?.files === 4, JSON.stringify(forProgram));

  console.log('== no disk work while nothing happens');
  await sleep(2500);
  const before = diskWork();
  const lines = logText().length;
  await sleep(8000);
  const after = diskWork();
  const delta = after.map((n, i) => n - before[i]);
  check(`8 quiet seconds: reads +${delta[0]}, writes +${delta[1]}, other +${delta[2]}`, delta.every((n) => n >= 0 && n <= 5));
  check('and nothing new in the log', logText().length === lines);
  check('the storage was taken in once', count(logText(), 'index: taking in the storage') === 1);

  console.log('== a restart reads only what changed');
  await stop();
  writeFileSync(join(root, 'Фото', 'Лето', 'offline.txt'), bytes(7));
  rmSync(join(root, 'readme.txt'));
  check('the server starts again', await start());
  check('the folders are asked, the storage is not walked again',
    (await until(() => /index: 7 folders asked in [\d.]+ s, 2 to read again/.test(logText()))) >= 0 && count(logText(), 'index: taking in the storage') === 1,
    logText().split('\n').filter((l) => l.includes('index')).join(' | '));
  took = await until(async () => (await entry('admin', '', 'Фото'))?.files === 5);
  photos = await entry('admin', '', 'Фото');
  check(`a file added while the server was off is counted (${took} ms)`, took >= 0 && photos?.size === 1997, totals(photos));
  check('and found', (await find('admin', 'offline'))?.total === 1);
  check('a file taken away while the server was off is not found', (await until(async () => (await find('admin', 'readme'))?.total === 0)) >= 0);

  console.log('== another storage folder');
  check('the admin changes the storage folder', (await as('admin', 'POST', '/api/admin/settings', { root_dir: root2 })).status === 200);
  // Written at once, while the server is only turning to the new storage:
  // whether the first reading or the listening catches it, it must not be lost.
  writeFileSync(join(root2, 'Second', 'early.txt'), bytes(9));
  check('the new storage is taken in', (await until(() => /index: the storage is taken in: [23] files in 2 folders/.test(logText().split('storage folder changed to')[1] || ''))) >= 0, logText().split('\n').filter((l) => l.includes('index')).slice(-3).join(' | '));
  took = await until(async () => (await entry('admin', '', 'Second'))?.files === 2);
  const second = await entry('admin', '', 'Second');
  check(`its folders are counted, with a file written during the change (${took} ms)`, took >= 0 && second?.size === 31, totals(second));
  check('the old storage is forgotten', (await find('admin', 'море'))?.total === 0 && (await find('admin', 'two'))?.total === 1);
  writeFileSync(join(root2, 'Second', 'more.txt'), bytes(8));
  took = await until(async () => (await entry('admin', '', 'Second'))?.files === 3);
  check(`changes in the new storage are listened to (${took} ms)`, took >= 0, totals(await entry('admin', '', 'Second')));
  writeFileSync(join(root, 'late.txt'), bytes(9));
  await sleep(1500);
  check('changes in the old one are not', (await find('admin', 'late'))?.total === 0);
} catch (e) {
  check('the test ran to the end', false, e.stack || e);
} finally {
  if (home) home.kill();
}
console.log(failed ? `FAILED: ${failed}` : 'all checks passed');
process.exit(failed ? 1 : 0);
