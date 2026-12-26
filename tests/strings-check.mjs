// Compares the files with the interface texts: every web/strings.<code>.js
// must have the same keys, the same {placeholders} and lists of the same
// length as the English file, and must name its own language.
//
//   node tests/strings-check.mjs
import { readdirSync, readFileSync } from 'node:fs';
import vm from 'node:vm';

const dir = new URL('../web/', import.meta.url);

function load(file) {
  const context = {};
  vm.runInNewContext(readFileSync(new URL(file, dir), 'utf8') + '\nthis.S = S;', context);
  return context.S;
}

function flat(value, prefix, out) {
  for (const [key, item] of Object.entries(value)) {
    const name = prefix ? prefix + '.' + key : key;
    if (item && typeof item === 'object' && !Array.isArray(item)) flat(item, name, out);
    else out.set(name, item);
  }
  return out;
}

const holes = (text) => (String(text).match(/\{[a-z_]+\}/g) || []).sort().join(' ');
const files = readdirSync(dir).filter((name) => /^strings\.[a-z]{2}\.js$/.test(name)).sort();
const en = flat(load('strings.en.js'), '', new Map());
let failed = 0;
const fail = (file, text) => {
  failed++;
  console.log(`${file}: ${text}`);
};

for (const file of files) {
  const code = file.split('.')[1];
  let texts;
  try {
    texts = flat(load(file), '', new Map());
  } catch (e) {
    fail(file, 'does not load: ' + e.message);
    continue;
  }
  if (texts.get('lang') !== code) fail(file, `lang must be '${code}'`);
  try {
    new Intl.DateTimeFormat(texts.get('locale'));
  } catch {
    fail(file, 'locale is not a valid locale: ' + texts.get('locale'));
  }
  for (const [key, value] of en) {
    if (!texts.has(key)) {
      fail(file, 'missing: ' + key);
      continue;
    }
    const other = texts.get(key);
    if (Array.isArray(value) !== Array.isArray(other) || typeof value !== typeof other) fail(file, 'different kind of value: ' + key);
    else if (Array.isArray(value) && value.length !== other.length) fail(file, 'different length: ' + key);
    else if (holes(value) !== holes(other)) fail(file, 'different placeholders: ' + key);
    else if (typeof other === 'string' && value.trim() && !other.trim()) fail(file, 'empty: ' + key);
  }
  for (const key of texts.keys()) {
    if (!en.has(key)) fail(file, 'not in strings.en.js: ' + key);
  }
}
if (failed) {
  console.log('failed: ' + failed);
  process.exit(1);
}
console.log(`ok: ${en.size} texts in ${files.length} languages (${files.map((f) => f.split('.')[1]).join(', ')})`);
