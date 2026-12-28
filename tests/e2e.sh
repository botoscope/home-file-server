#!/usr/bin/env bash
# End-to-end test of the HTTP API against a freshly started server that has
# not been configured yet (no fserver.db next to the executable).
#
#   tests/e2e.sh <base-url> <storage-dir>
#   tests/e2e.sh http://127.0.0.1:7777 C:/fserver-test/root
#
# The last block locks the client address out for a minute (wrong PINs).
set -u
BASE=${1:?base url}
ROOT=${2:?storage dir}
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

pass=0
fail=0
ok() { pass=$((pass + 1)); echo "  ok   $1"; }
bad() { fail=$((fail + 1)); echo "  FAIL $1"; }
# check <name> <expected substring> <actual>
check() { if [[ "$3" == *"$2"* ]]; then ok "$1"; else bad "$1: expected '$2' in '$3'"; fi; }
# refute <name> <unexpected substring> <actual>
refute() { if [[ "$3" != *"$2"* ]]; then ok "$1"; else bad "$1: unexpected '$2' in '$3'"; fi; }

# Throwaway secrets, made up for this run.
ADMIN_PW="adm-$RANDOM$RANDOM-pw"
PIN_RW="rw$RANDOM$RANDOM"
PIN_RO="ro$RANDOM$RANDOM"

enc() { node -e 'process.stdout.write(encodeURIComponent(process.argv[1]))' "$1"; }

# req <cookie jar> <method> <path> [json body]  ->  body, newline, status
req() {
  local jar=$1 method=$2 path=$3
  shift 3
  if [ $# -gt 0 ]; then
    curl -s -m 60 -b "$TMP/$jar" -c "$TMP/$jar" -X "$method" -H 'Content-Type: application/json' -d "$1" -w '\n%{http_code}' "$BASE$path"
  else
    curl -s -m 60 -b "$TMP/$jar" -c "$TMP/$jar" -X "$method" -w '\n%{http_code}' "$BASE$path"
  fi
}
# put <cookie jar> <dir> <name> <local file>
put() {
  curl -s -m 600 -b "$TMP/$1" -T "$4" -w '\n%{http_code}' "$BASE/api/upload?dir=$(enc "$2")&name=$(enc "$3")"
}

echo "== first run"
check "state says setup is pending" '"setup":false' "$(req anon GET /api/state)"
check "list needs sign-in" 401 "$(req anon GET '/api/list?path=')"
check "short password refused" weak_password "$(req admin POST /api/setup "{\"password\":\"short\",\"root_dir\":\"$ROOT\"}")"
check "relative folder refused" bad_root "$(req admin POST /api/setup "{\"password\":\"$ADMIN_PW\",\"root_dir\":\"files\"}")"
check "setup" '"ok":true' "$(req admin POST /api/setup "{\"password\":\"$ADMIN_PW\",\"root_dir\":\"$ROOT\"}")"
check "setup cannot run twice" already_setup "$(req anon POST /api/setup "{\"password\":\"$ADMIN_PW\",\"root_dir\":\"$ROOT\"}")"
check "admin is signed in after setup" '"admin":true' "$(req admin GET /api/state)"
[ -d "$ROOT/Default" ] && ok "Default folder created" || bad "Default folder created"

echo "== users and PINs"
check "create full-access user" '"id"' "$(req admin POST /api/admin/users "{\"name\":\"Anna\",\"pin\":\"$PIN_RW\",\"perms\":63}")"
check "create read-only user" '"id"' "$(req admin POST /api/admin/users "{\"name\":\"Guest\",\"pin\":\"$PIN_RO\",\"perms\":0}")"
check "same PIN refused" pin_taken "$(req admin POST /api/admin/users "{\"name\":\"Other\",\"pin\":\"$PIN_RW\",\"perms\":0}")"
check "PIN equal to the super-password refused" pin_taken "$(req admin POST /api/admin/users "{\"name\":\"Other\",\"pin\":\"$ADMIN_PW\",\"perms\":0}")"
check "3-character PIN refused" pin_short "$(req admin POST /api/admin/users '{"name":"Other","pin":"123","perms":0}')"
check "same name refused" user_name_taken "$(req admin POST /api/admin/users '{"name":"anna","pin":"99990000","perms":0}')"
check "sign in by PIN (full)" '"ok":true' "$(req rw POST /api/login "{\"pin\":\"$PIN_RW\"}")"
check "PIN tells who it is" '"name":"Anna"' "$(req rw GET /api/state)"
check "full access flags" '"perms":63' "$(req rw GET /api/state)"
check "sign in by PIN (read only)" '"ok":true' "$(req ro POST /api/login "{\"pin\":\"$PIN_RO\"}")"
check "read-only identity" '"name":"Guest"' "$(req ro GET /api/state)"
check "session cookie is long-lived and HttpOnly" 'HttpOnly' "$(curl -s -i -X POST -H 'Content-Type: application/json' -d "{\"pin\":\"$PIN_RO\"}" "$BASE/api/login" | grep -i '^set-cookie' | grep 'Max-Age=34560000')"
check "users cannot open admin pages" 403 "$(req rw GET /api/admin/users)"
check "users cannot read the journal" 403 "$(req ro GET /api/admin/log)"
refute "no PIN or hash in the user list" pin "$(req admin GET /api/admin/users)"

echo "== folders and uploads"
printf 'hello world\n' > "$TMP/a.txt"
printf 'second\n' > "$TMP/b.txt"
check "mkdir" '"name":"Docs"' "$(req rw POST /api/mkdir '{"dir":"","name":"Docs"}')"
check "mkdir empty name refused" bad_name "$(req rw POST /api/mkdir '{"dir":"","name":"   "}')"
check "mkdir in a missing folder refused" not_found "$(req rw POST /api/mkdir '{"dir":"Nowhere","name":"x"}')"
check "nested mkdir" '"name":"2026"' "$(req rw POST /api/mkdir '{"dir":"Docs","name":"2026"}')"
check "upload" '"name":"note.txt"' "$(put rw Docs note.txt "$TMP/a.txt")"
check "same name gets (1)" '"name":"note (1).txt"' "$(put rw Docs note.txt "$TMP/b.txt")"
check "same name gets (2)" '"name":"note (2).txt"' "$(put rw Docs note.txt "$TMP/b.txt")"
check "cyrillic name" '"label":"Отчёт май.txt"' "$(put rw Docs 'Отчёт май.txt' "$TMP/a.txt")"
[ "$(cat "$ROOT/Docs/note.txt")" = "hello world" ] && ok "uploaded file is a plain file on disk" || bad "uploaded file on disk"
[ -z "$(ls -A "$ROOT/Docs" | grep '^\.~fsup-')" ] && ok "no temporary files left" || bad "temporary files left"
LIST=$(req rw GET '/api/list?path=Docs')
check "list shows the upload" '"name":"note.txt"' "$LIST"
check "list knows who uploaded" '"up_by":"Anna"' "$LIST"
check "list has the kind" '"kind":"text"' "$LIST"

echo "== files put into the folder directly"
mkdir -p "$ROOT/FromExplorer"
printf 'x' > "$ROOT/FromExplorer/direct.bin"
check "new folder appears by itself" '"name":"FromExplorer"' "$(req ro GET '/api/list?path=')"
DIRECT=$(req ro GET '/api/list?path=FromExplorer')
check "new file appears by itself" '"name":"direct.bin"' "$DIRECT"
check "unknown type is marked" '"kind":"unknown"' "$DIRECT"
check "no uploader for a direct file" '"up_by":null' "$DIRECT"
check "probe explains the unknown file" '"sniff":"text"' "$(req ro GET '/api/probe?path=FromExplorer/direct.bin')"

echo "== metadata follows rename and move"
check "set title" '"ok":true' "$(req rw POST /api/meta '{"path":"Docs/note.txt","title":"My note","desc":"About things"}')"
check "set folder title" '"ok":true' "$(req rw POST /api/meta '{"path":"Docs","title":"Documents","desc":"Papers"}')"
check "rename file" '"ok":true' "$(req rw POST /api/rename '{"path":"Docs/note.txt","name":"renamed.txt"}')"
check "title kept after rename" '"title":"My note"' "$(req rw GET '/api/list?path=Docs')"
check "rename onto existing refused" exists "$(req rw POST /api/rename '{"path":"Docs/renamed.txt","name":"note (1).txt"}')"
check "move file" '"done":1' "$(req rw POST /api/move '{"paths":["Docs/renamed.txt"],"dest":"Docs/2026"}')"
MOVED=$(req rw GET '/api/list?path=Docs/2026')
check "title kept after move" '"title":"My note"' "$MOVED"
check "uploader kept after move" '"up_by":"Anna"' "$MOVED"
check "rename folder" '"ok":true' "$(req rw POST /api/rename '{"path":"Docs","name":"Papers"}')"
ROOTLIST=$(req rw GET '/api/list?path=')
check "a renamed folder shows the new name" '"label":"Papers"' "$ROOTLIST"
check "a renamed folder keeps its name on disk" '"name":"Docs"' "$ROOTLIST"
[ -d "$ROOT/Docs" ] && [ ! -e "$ROOT/Papers" ] && ok "nothing was renamed on disk" || bad "nothing was renamed on disk"
check "folder title kept" '"title":"Documents"' "$(req rw GET '/api/list?path=Docs')"
check "the open folder knows its shown name" '"crumbs":["Papers"]' "$(req rw GET '/api/list?path=Docs')"
check "renaming back to the disk name clears the shown name" '"ok":true' "$(req rw POST /api/rename '{"path":"Docs","name":"Docs"}')"
check "shown name cleared" '"label":null' "$(req rw GET '/api/list?path=' | tr '{' '\n' | grep '"name":"Docs"')"
check "mkdir for the move" '"name":"Shelf"' "$(req rw POST /api/mkdir '{"dir":"","name":"Shelf"}')"
check "move a folder" '"done":1' "$(req rw POST /api/move '{"paths":["Docs/2026"],"dest":"Shelf"}')"
check "child metadata kept after a folder move" '"title":"My note"' "$(req rw GET '/api/list?path=Shelf/2026')"
check "move the folder back" '"done":1' "$(req rw POST /api/move '{"paths":["Shelf/2026"],"dest":"Docs"}')"
check "remove the helper folder" '"done":1' "$(req rw POST /api/delete '{"paths":["Shelf"]}')"
check "move into itself refused" into_itself "$(req rw POST /api/move '{"paths":["Docs"],"dest":"Docs/2026"}')"
check "move to the same place refused" same_place "$(req rw POST /api/move '{"paths":["Docs/2026"],"dest":"Docs"}')"

echo "== Default folder is protected"
check "rename Default refused" protected "$(req admin POST /api/rename '{"path":"Default","name":"Other"}')"
check "delete Default refused" protected "$(req admin POST /api/delete '{"paths":["Default"]}')"
check "move Default refused" protected "$(req admin POST /api/move '{"paths":["default"],"dest":"Docs"}')"
rmdir "$ROOT/Default" 2>/dev/null
req ro GET '/api/list?path=' > /dev/null
[ -d "$ROOT/Default" ] && ok "Default comes back if removed by hand" || bad "Default comes back"

echo "== read-only user"
check "ro can list" '"entries"' "$(req ro GET '/api/list?path=Docs')"
check "ro can download" 'second' "$(req ro GET "/f/Docs/$(enc 'note (1).txt')")"
check "ro cannot upload" 403 "$(put ro Docs x.txt "$TMP/a.txt")"
check "ro cannot mkdir" 403 "$(req ro POST /api/mkdir '{"dir":"","name":"X"}')"
check "ro cannot rename" 403 "$(req ro POST /api/rename '{"path":"Docs","name":"X"}')"
check "ro cannot move" 403 "$(req ro POST /api/move '{"paths":["Docs/2026"],"dest":""}')"
check "ro cannot delete" 403 "$(req ro POST /api/delete '{"paths":["Docs"]}')"
check "ro cannot edit metadata" 403 "$(req ro POST /api/meta '{"path":"Docs","title":"x"}')"
[ ! -e "$ROOT/Docs/x.txt" ] && ok "refused upload left nothing on disk" || bad "refused upload left a file"

echo "== paths stay inside the storage folder"
check "dot-dot in list" bad_path "$(req rw GET '/api/list?path=../')"
check "dot-dot in download" bad_path "$(curl -s -b "$TMP/rw" --path-as-is "$BASE/f/Docs/../../fserver.db")"
check "encoded dot-dot in download" bad_path "$(curl -s -b "$TMP/rw" --path-as-is "$BASE/f/Docs/%2e%2e/%2e%2e/fserver.db")"
check "backslash path" bad_path "$(req rw GET "/api/list?path=$(enc '..\..')")"
check "drive letter" bad_path "$(req rw GET "/api/list?path=$(enc 'C:')")"
check "upload with a path in the name" bad_name "$(put rw Docs '../evil.txt' "$TMP/a.txt")"
check "download without sign-in" 401 "$(req anon GET "/f/Docs/$(enc 'note (1).txt')")"

echo "== download, ranges, direct link"
head -c 3000000 /dev/urandom > "$TMP/blob.mp4"
check "upload binary" '"name":"clip.mp4"' "$(put rw Docs clip.mp4 "$TMP/blob.mp4")"
curl -s -b "$TMP/rw" -o "$TMP/full.bin" "$BASE/f/Docs/clip.mp4"
cmp -s "$TMP/blob.mp4" "$TMP/full.bin" && ok "download equals upload" || bad "download equals upload"
HEAD=$(curl -s -I -b "$TMP/rw" "$BASE/f/Docs/clip.mp4")
check "video content type" 'video/mp4' "$HEAD"
check "accept-ranges" 'accept-ranges: bytes' "$HEAD"
PART=$(curl -s -b "$TMP/rw" -H 'Range: bytes=1000000-1000099' -o "$TMP/part.bin" -D - "$BASE/f/Docs/clip.mp4")
check "range gives 206" '206' "$PART"
check "content-range" 'content-range: bytes 1000000-1000099/3000000' "$PART"
cmp -s <(dd if="$TMP/blob.mp4" bs=1 skip=1000000 count=100 2>/dev/null) "$TMP/part.bin" && ok "range bytes are right" || bad "range bytes are right"
TAIL=$(curl -s -b "$TMP/rw" -H 'Range: bytes=-16' -D - -o "$TMP/tail.bin" "$BASE/f/Docs/clip.mp4")
check "suffix range" 'content-range: bytes 2999984-2999999/3000000' "$TAIL"
check "range past the end gives 416" '416' "$(curl -s -o /dev/null -w '%{http_code}' -b "$TMP/rw" -H 'Range: bytes=3000000-' "$BASE/f/Docs/clip.mp4")"
check "attachment on ?dl=1" 'attachment' "$(curl -s -I -b "$TMP/rw" "$BASE/f/Docs/clip.mp4?dl=1")"
check "text is served as plain text" 'text/plain; charset=utf-8' "$(curl -s -I -b "$TMP/rw" "$BASE/f/Docs/$(enc 'note (1).txt')")"
LINK=$(req ro GET '/api/link?path=Docs/clip.mp4' | head -1 | sed 's/.*"url":"\([^"]*\)".*/\1/')
check "direct link works without a cookie" '206' "$(curl -s -o /dev/null -w '%{http_code}' -H 'Range: bytes=0-9' "$BASE$LINK")"
check "direct link is bound to its file" '401' "$(curl -s -o /dev/null -w '%{http_code}' "$BASE$(echo "$LINK" | sed 's/clip\.mp4/note%20%281%29.txt/')")"
check "tampered signature refused" '401' "$(curl -s -o /dev/null -w '%{http_code}' "$BASE${LINK%?}0")"
req ro POST /api/logout > /dev/null
check "direct link dies with the session" '401' "$(curl -s -o /dev/null -w '%{http_code}' "$BASE$LINK")"
check "signed-out cookie is useless" 401 "$(req ro GET '/api/list?path=')"

echo "== listening place, one per person"
check "no place yet" '"file":null' "$(req rw GET '/api/listen?dir=Docs')"
check "place saved" '"ok":true' "$(req rw POST /api/listen '{"dir":"Docs","file":"clip.mp4","position":42}')"
check "place read back" '"file":"clip.mp4","position":42' "$(req rw GET '/api/listen?dir=Docs')"
check "the admin has an own place" '"file":null' "$(req admin GET '/api/listen?dir=Docs')"
check "place for a missing file refused" not_found "$(req rw POST /api/listen '{"dir":"Docs","file":"nothing.mp3","position":1}')"
check "place outside the storage refused" bad_path "$(req rw POST /api/listen '{"dir":"../x","file":"clip.mp4","position":1}')"
check "place needs a session" 401 "$(req anon GET '/api/listen?dir=Docs')"
check "mkdir for the move" '"name":"Box"' "$(req rw POST /api/mkdir '{"dir":"","name":"Box"}')"
check "move the folder" '"done":1' "$(req rw POST /api/move '{"paths":["Docs"],"dest":"Box"}')"
check "place follows the moved folder" '"file":"clip.mp4","position":42' "$(req rw GET '/api/listen?dir=Box/Docs')"
check "move the folder back" '"done":1' "$(req rw POST /api/move '{"paths":["Box/Docs"],"dest":""}')"
check "remove the helper folder" '"done":1' "$(req rw POST /api/delete '{"paths":["Box"]}')"

echo "== refused upload leaves a reason for the page"
check "upload into a missing folder" not_found "$(curl -s -m 60 -b "$TMP/rw" -T "$TMP/blob.mp4" "$BASE/api/upload?dir=Nowhere&name=x.bin&id=e2e-refused-1")"
check "the page learns the reason" '"error":"not_found"' "$(req rw POST /api/upload-failed '{"id":"e2e-refused-1","name":"x.bin","size":3000000,"sent":0,"readable":true}')"
check "unknown upload id" '"known":false' "$(req rw POST /api/upload-failed '{"id":"e2e-nothing","name":"x.bin"}')"
check "odd file time does not break an upload" '"name":"odd-time.bin"' "$(curl -s -m 60 -b "$TMP/rw" -T "$TMP/blob.mp4" "$BASE/api/upload?dir=Docs&name=odd-time.bin&mtime=-11644473600000")"

echo "== language of the page"
check "English by default" 'strings.en.js' "$(curl -s "$BASE/")"
check "the language of the browser" 'strings.uk.js' "$(curl -s -H 'Accept-Language: uk-UA,uk;q=0.9,ru;q=0.8,en;q=0.7' "$BASE/")"
check "the first language the page has" 'strings.de.js' "$(curl -s -H 'Accept-Language: pl,de;q=0.8,en;q=0.5' "$BASE/")"
check "the choice from the settings wins" 'strings.es.js' "$(curl -s -H 'Accept-Language: ru' -H 'Cookie: fs_lang=es' "$BASE/")"
check "an unknown choice is ignored" 'strings.en.js' "$(curl -s -H 'Cookie: fs_lang=../x' "$BASE/")"
check "the page says its language" '<html lang="fr">' "$(curl -s -H 'Cookie: fs_lang=fr' "$BASE/")"
for L in en ru uk es fr it de; do
  check "texts in $L are served" "lang: '$L'" "$(curl -s "$BASE/assets/strings.$L.js")"
done
check "no texts in a language that is not there" 404 "$(curl -s -o /dev/null -w '%{http_code}' "$BASE/assets/strings.xx.js")"

echo "== folder names: any language on the page, Latin on disk"
# The request bodies are built by node, so that the shell cannot damage the letters.
body() { node -e 'process.stdout.write(JSON.stringify(JSON.parse(process.argv[1])))' "$1" > "$TMP/body.json"; }
post() { curl -s -m 60 -b "$TMP/$1" -X POST -H 'Content-Type: application/json' --data-binary "@$KEYDIR/body.json" -w '\n%{http_code}' "$BASE$2"; }
KEYDIR=$(cygpath -m "$TMP" 2>/dev/null || echo "$TMP")
body '{"dir":"","name":"Привет, мир"}'
MADE=$(post rw /api/mkdir)
check "a Cyrillic folder gets a Latin name on disk" '"name":"Privet, mir"' "$MADE"
[ -d "$ROOT/Privet, mir" ] && ok "the Latin folder is on disk" || bad "the Latin folder is on disk"
node -e 'const fs=require("fs");process.exit(fs.readdirSync(process.argv[1]).every((n)=>/^[\x20-\x7e]+$/.test(n))?0:1)' "$ROOT" && ok "only Latin names in the storage root" || bad "only Latin names in the storage root"
NAMES=$(curl -s -b "$TMP/rw" "$BASE/api/list?path=" | node -e 'let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>{const e=JSON.parse(s).entries.find((e)=>e.name==="Privet, mir");console.log(e&&e.label==="Привет, мир"?"label-ok":"label-bad")})')
check "people see the name they typed" label-ok "$NAMES"
check "the same typed name again gets a number on disk" '"name":"Privet, mir-2"' "$(post rw /api/mkdir)"
body '{"dir":"","name":"你好，世界"}'
HAN=$(post rw /api/mkdir | head -1)
echo "$HAN" | node -e 'let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>{const j=JSON.parse(s);process.exit(/^[\x20-\x7e]+$/.test(j.name)&&j.label==="你好，世界"?0:1)})' && ok "a Chinese name: Latin on disk, as typed on the page" || bad "a Chinese name: $HAN"
LONG=$(node -e 'process.stdout.write("я".repeat(180))')
body "{\"dir\":\"\",\"name\":\"$LONG\"}"
LONGMADE=$(post rw /api/mkdir | head -1)
echo "$LONGMADE" | node -e 'let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>{const j=JSON.parse(s);process.exit(j.name.length<=64&&j.label.length===180?0:1)})' && ok "a very long name: 64 characters on disk, all of it on the page" || bad "a very long name: $LONGMADE"
check "a name with characters Windows refuses" '"name":"a-b"' "$(req rw POST /api/mkdir '{"dir":"","name":"a:b"}')"
check "a taken disk name gets a number, silently" '"name":"docs-2"' "$(req rw POST /api/mkdir '{"dir":"","name":"docs"}')"
body '{"path":"Privet, mir","name":"Здравствуй, мир"}'
check "rename a folder" '"ok":true' "$(post rw /api/rename)"
[ -d "$ROOT/Privet, mir" ] && ok "the folder on disk kept its name" || bad "the folder on disk kept its name"
# Files: the same rule, with the extension kept.
UPRU=$(put rw Docs 'Смета ремонта.xlsx' "$TMP/a.txt")
check "a Cyrillic file gets a Latin name on disk" '"name":"Smeta remonta.xlsx"' "$UPRU"
check "and keeps its name for people" '"label":"Смета ремонта.xlsx"' "$UPRU"
[ -f "$ROOT/Docs/Smeta remonta.xlsx" ] && ok "the Latin file is on disk" || bad "the Latin file is on disk"
UPRU2=$(put rw Docs 'Смета ремонта.xlsx' "$TMP/b.txt")
check "the same name again: a number on disk" '"name":"Smeta remonta (1).xlsx"' "$UPRU2"
check "and the same number in the shown name" '"label":"Смета ремонта (1).xlsx"' "$UPRU2"
check "a download is saved under the original name" "filename*=UTF-8''%D0%A1%D0%BC%D0%B5%D1%82%D0%B0%20%D1%80%D0%B5%D0%BC%D0%BE%D0%BD%D1%82%D0%B0.xlsx" "$(curl -s -I -b "$TMP/rw" "$BASE/f/Docs/Smeta%20remonta.xlsx?dl=1")"
check "a plain name stays as it is" '"label":null' "$(put rw Docs 'plain name.txt' "$TMP/a.txt")"
body '{"path":"Docs/plain name.txt","name":"Список покупок.txt"}'
check "rename a file to a Cyrillic name" '"ok":true' "$(post rw /api/rename)"
[ -f "$ROOT/Docs/Spisok pokupok.txt" ] && [ ! -e "$ROOT/Docs/plain name.txt" ] && ok "the file is renamed on disk in Latin" || bad "the file is renamed on disk in Latin"
FILES=$(curl -s -b "$TMP/rw" "$BASE/api/list?path=Docs" | node -e 'let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>{const e=JSON.parse(s).entries.find((e)=>e.name==="Spisok pokupok.txt");console.log(e&&e.label==="Список покупок.txt"?"label-ok":"label-bad")})')
check "the renamed file shows the typed name" label-ok "$FILES"
put rw Docs 'Spisok.txt' "$TMP/b.txt" > /dev/null
body '{"path":"Docs/Spisok pokupok.txt","name":"Список.txt"}'
check "a rename whose Latin form is taken gets a number on disk" '"ok":true' "$(post rw /api/rename)"
[ -f "$ROOT/Docs/Spisok (1).txt" ] && [ -f "$ROOT/Docs/Spisok.txt" ] && ok "both files are on disk" || bad "both files are on disk"
check "a name that is really taken is refused" '"error":"exists"' "$(req rw POST /api/rename '{"path":"Docs/Spisok (1).txt","name":"Spisok.txt"}')"
put rw Docs 'other.txt' "$TMP/b.txt" > /dev/null
body '{"path":"Docs/other.txt","name":"Список.txt"}'
check "a shown name that is taken is refused" '"error":"exists"' "$(post rw /api/rename)"
body '{"path":"Docs/Spisok (1).txt","name":"Список покупок.txt"}'
check "rename it once more" '"ok":true' "$(post rw /api/rename)"
check "rename it back to a plain name" '"ok":true' "$(req rw POST /api/rename '{"path":"Docs/Spisok pokupok.txt","name":"list.txt"}')"
check "a plain name needs no shown name" '"label":null' "$(req rw GET '/api/list?path=Docs' | tr '{' '\n' | grep '"name":"list.txt"')"
check "the uploader is kept through the renames" '"up_by":"Anna"' "$(req rw GET '/api/list?path=Docs' | tr '{' '\n' | grep '"name":"list.txt"')"
node -e 'const fs=require("fs");const bad=[];(function walk(d){for(const n of fs.readdirSync(d)){if(!/^[\x20-\x7e]+$/.test(n))bad.push(n);const p=d+"/"+n;if(fs.statSync(p).isDirectory())walk(p)}})(process.argv[1]);process.exit(bad.length?1:0)' "$ROOT" && ok "everything made through the page is Latin on disk" || bad "everything made through the page is Latin on disk"
check "a 201-character name refused" bad_name "$(req rw POST /api/mkdir "{\"dir\":\"\",\"name\":\"$(printf 'x%.0s' $(seq 201))\"}")"

echo "== private folders"
# The read-only user signed out in the direct link checks above.
check "the read-only user signs in again" '"ok":true' "$(req ro POST /api/login "{\"pin\":\"$PIN_RO\"}")"
check "the admin makes a folder" '"name":"Secret"' "$(req admin POST /api/mkdir '{"dir":"","name":"Secret"}')"
check "a file goes in" '"name":"plan.txt"' "$(put admin Secret plan.txt "$TMP/a.txt")"
check "a subfolder goes in" '"name":"Deep"' "$(req admin POST /api/mkdir '{"dir":"Secret","name":"Deep"}')"
OLDLINK=$(req rw GET '/api/link?path=Secret/plan.txt' | head -1 | sed 's/.*"url":"\([^"]*\)".*/\1/')
check "before: others see it" '"name":"Secret"' "$(req rw GET '/api/list?path=')"
check "a user cannot make the admin's folder private" forbidden "$(req rw POST /api/private '{"path":"Secret","private":true}')"
check "the admin makes it private" '"ok":true' "$(req admin POST /api/private '{"path":"Secret","private":true}')"
check "the admin sees the mark" '"private":true' "$(req admin GET '/api/list?path=' | tr '{' '\n' | grep '"name":"Secret"')"
check "inside, the admin sees it is private" '"private":true' "$(req admin GET '/api/list?path=Secret/Deep')"
refute "gone from the list for a user" '"name":"Secret"' "$(req rw GET '/api/list?path=')"
ROLIST=$(req ro GET '/api/list?path=')
check "the read-only user still sees the rest" '"name":"Docs"' "$ROLIST"
refute "gone from the list for a read-only user" '"name":"Secret"' "$ROLIST"
for path in Secret secret SECRET Secret/Deep; do
  check "a user cannot list $path" not_found "$(req rw GET "/api/list?path=$path")"
done
check "a user cannot download" 404 "$(req rw GET /f/Secret/plan.txt)"
check "a user cannot download in another letter case" 404 "$(req rw GET /f/SECRET/PLAN.TXT)"
check "a direct link made earlier stops working" 404 "$(curl -s -o /dev/null -w '%{http_code}' "$BASE$OLDLINK")"
check "a user cannot make a link" not_found "$(req rw GET '/api/link?path=Secret/plan.txt')"
check "a user cannot probe" not_found "$(req rw GET '/api/probe?path=Secret/plan.txt')"
check "a user cannot upload into it" not_found "$(put rw Secret x.txt "$TMP/a.txt")"
check "a user cannot upload into it, other case" not_found "$(put rw secret/deep x.txt "$TMP/a.txt")"
check "a user cannot make a folder in it" not_found "$(req rw POST /api/mkdir '{"dir":"Secret","name":"Mine"}')"
check "a user cannot rename it" not_found "$(req rw POST /api/rename '{"path":"Secret","name":"Open"}')"
check "a user cannot rename a file in it" not_found "$(req rw POST /api/rename '{"path":"Secret/plan.txt","name":"p.txt"}')"
check "a user cannot move it" '"error":"not_found"' "$(req rw POST /api/move '{"paths":["Secret"],"dest":"Docs"}')"
check "a user cannot move a file out of it" '"error":"not_found"' "$(req rw POST /api/move '{"paths":["Secret/plan.txt"],"dest":"Docs"}')"
check "search: the admin finds the file in the private folder" '"path":"Secret/plan.txt"' "$(req admin GET '/api/search?q=plan')"
refute "search: a user does not" 'Secret' "$(req rw GET '/api/search?q=plan')"
refute "search: nor the private folder itself" 'Secret' "$(req rw GET '/api/search?q=secret')"
refute "search: nor what lies deeper" 'Deep' "$(req ro GET '/api/search?q=deep')"
check "search: a user cannot search inside it" not_found "$(req rw GET '/api/search?q=plan&path=Secret')"
TA=$(req admin GET '/api/list?path=' | grep -o '"total":{[^}]*}')
TU=$(req rw GET '/api/list?path=' | grep -o '"total":{[^}]*}')
check "list: the main page tells how much the whole storage holds" '"total":{"files":' "$TA"
if [[ -n "$TU" && "$TA" != "$TU" ]]; then ok "list: a user's total leaves out what others keep private"; else bad "list: a user's total leaves out what others keep private: admin '$TA', user '$TU'"; fi
check "a user cannot move anything into it" not_found "$(req rw POST /api/move '{"paths":["Docs/note (1).txt"],"dest":"Secret"}')"
check "a user cannot delete it" '"error":"not_found"' "$(req rw POST /api/delete '{"paths":["Secret","secret/plan.txt"]}')"
check "a user cannot describe it" not_found "$(req rw POST /api/meta '{"path":"Secret","title":"x"}')"
check "a user cannot keep a place in it" not_found "$(req rw POST /api/listen '{"dir":"Secret","file":"plan.txt","position":1}')"
check "a user cannot open it for everybody" not_found "$(req rw POST /api/private '{"path":"Secret","private":false}')"
[ -f "$ROOT/Secret/plan.txt" ] && [ -d "$ROOT/Secret/Deep" ] && [ ! -e "$ROOT/Secret/x.txt" ] && [ ! -e "$ROOT/Secret/Mine" ] && ok "nothing changed on disk" || bad "nothing changed on disk"
# The short 8.3 alias of the folder, on disks that make them.
mkdir -p "$ROOT/Secret/LongFolderName" && printf 'alias' > "$ROOT/Secret/LongFolderName/inside.txt"
check "the short alias of a folder name does not get in" 404 "$(req rw GET /f/Secret/LONGFO~1/inside.txt)"
refute "the short alias of the private folder itself does not get in" 'hello world' "$(req rw GET /f/SECRET~1/plan.txt)"
check "the admin still reads it" 'hello world' "$(req admin GET /f/Secret/plan.txt)"
check "the admin's key reads it too" '"name":"plan.txt"' "$(curl -s -b "$TMP/admin" "$BASE/api/list?path=Secret")"
check "the Default folder cannot be private" protected "$(req admin POST /api/private '{"path":"Default","private":true}')"

check "a user makes an own folder" '"name":"Anna diary"' "$(req rw POST /api/mkdir '{"dir":"Docs","name":"Anna diary"}')"
check "a file goes in" '"name":"day.txt"' "$(put rw 'Docs/Anna diary' day.txt "$TMP/b.txt")"
check "the user makes it private" '"ok":true' "$(req rw POST /api/private '{"path":"Docs/Anna diary","private":true}')"
check "the owner sees it and may change it" '"can_private":true' "$(req rw GET '/api/list?path=Docs' | tr '{' '\n' | grep 'Anna diary')"
check "the owner reads it" second "$(req rw GET "/f/Docs/$(enc 'Anna diary')/day.txt")"
RODOCS=$(req ro GET '/api/list?path=Docs')
check "another user sees the other files" '"name":"2026"' "$RODOCS"
refute "another user does not see it" 'Anna diary' "$RODOCS"
check "another user cannot read it" 404 "$(req ro GET "/f/Docs/$(enc 'Anna diary')/day.txt")"
check "the admin sees it and whose it is" '"private_by":"Anna"' "$(req admin GET '/api/list?path=Docs')"
check "the admin reads it" second "$(req admin GET "/f/Docs/$(enc 'Anna diary')/day.txt")"
check "the admin's private folder inside a shared one" '"name":"Vault"' "$(req admin POST /api/mkdir '{"dir":"Docs","name":"Vault"}')"
check "made private" '"ok":true' "$(req admin POST /api/private '{"path":"Docs/Vault","private":true}')"
check "the parent cannot be deleted by a user" has_private "$(req rw POST /api/delete '{"paths":["Docs"]}')"
check "the parent cannot be moved by a user" has_private "$(req rw POST /api/move '{"paths":["Docs"],"dest":"Privet, mir"}')"
[ -d "$ROOT/Docs/Vault" ] && ok "the parent is still there" || bad "the parent is still there"
check "the admin removes the vault" '"done":1' "$(req admin POST /api/delete '{"paths":["Docs/Vault"]}')"
check "a moved private folder stays private" '"done":1' "$(req rw POST /api/move "{\"paths\":[\"Docs/Anna diary\"],\"dest\":\"\"}")"
ROLIST=$(req ro GET '/api/list?path=')
check "the list is there" '"name":"Docs"' "$ROLIST"
refute "still hidden after the move" 'Anna diary' "$ROLIST"
check "still hidden by its new path" 404 "$(req ro GET "/f/$(enc 'Anna diary')/day.txt")"
check "the owner opens it for everybody" '"ok":true' "$(req rw POST /api/private '{"path":"Anna diary","private":false}')"
check "now everybody reads it" second "$(req ro GET "/f/$(enc 'Anna diary')/day.txt")"
check "the admin opens the first folder again" '"ok":true' "$(req admin POST /api/private '{"path":"Secret","private":false}')"
check "and it is back for everybody" '"name":"Secret"' "$(req rw GET '/api/list?path=')"
PRIVLOG=$(req admin GET /api/admin/log)
check "journal: made private" '"action":"private_on"' "$PRIVLOG"
check "journal: opened" '"action":"private_off"' "$PRIVLOG"

echo "== keys for programs (Claude Code)"
check "a user cannot make a key" forbidden "$(req rw POST /api/admin/agent-keys '{"name":"X","write":true}')"
check "a user cannot list keys" forbidden "$(req rw GET /api/admin/agent-keys)"
MADE=$(req admin POST /api/admin/agent-keys '{"name":"Claude Code","write":true}')
check "the admin makes a key" '"key":"fsk_' "$MADE"
KEY_ID=$(echo "$MADE" | head -1 | sed 's/.*"id":\([0-9]*\).*/\1/')
# The key goes into a header file, the way a program is told to keep it.
echo "$MADE" | head -1 | sed 's/.*"key":"\([^"]*\)".*/Authorization: Bearer \1/' > "$TMP/key.txt"
MADE_RO=$(req admin POST /api/admin/agent-keys '{"name":"Reader","write":false}')
echo "$MADE_RO" | head -1 | sed 's/.*"key":"\([^"]*\)".*/Authorization: Bearer \1/' > "$TMP/key-ro.txt"
check "keys are listed without the key itself" '"name":"Claude Code"' "$(req admin GET /api/admin/agent-keys)"
refute "the list has no key text" 'fsk_' "$(req admin GET /api/admin/agent-keys)"
# curl reads the header from the file; a native Windows curl needs a Windows path after "@".
KEYDIR=$(cygpath -m "$TMP" 2>/dev/null || echo "$TMP")
ag() { local keyfile=$1; shift; curl -s -m 60 -H @"$KEYDIR/$keyfile" -w '\n%{http_code}' "$@"; }
check "help needs no key" 'HOW TO STORE A BACKUP' "$(curl -s "$BASE/api/agent/help")"
check "no key, no entry" 401 "$(curl -s -w '\n%{http_code}' "$BASE/api/agent/whoami")"
check "a wrong key is refused" '"error":"auth"' "$(curl -s -H 'Authorization: Bearer fsk_0000' "$BASE/api/agent/whoami")"
check "a session cookie is not a key" 401 "$(curl -s -b "$TMP/admin" -w '\n%{http_code}' "$BASE/api/agent/list")"
check "whoami" '"access":"read and create"' "$(ag key.txt "$BASE/api/agent/whoami")"
check "whoami of the read-only key" '"access":"read only"' "$(ag key-ro.txt "$BASE/api/agent/whoami")"
check "list the root" '"name":"Default"' "$(ag key.txt "$BASE/api/agent/list")"
check "create nested folders" '"new_folders":["Backups","Backups/site"]' "$(ag key.txt -X POST -H 'Content-Type: application/json' -d '{"path":"Backups/site"}' "$BASE/api/agent/mkdir")"
check "create again is fine" '"created":false' "$(ag key.txt -X POST -H 'Content-Type: application/json' -d '{"path":"Backups/site"}' "$BASE/api/agent/mkdir")"
SUM=$(sha256sum "$TMP/blob.mp4" | cut -d' ' -f1)
UP=$(ag key.txt -T "$TMP/blob.mp4" "$BASE/api/agent/upload?folder=Backups/site/2026&name=site-2026-01-05.zip&title=Site&description=Before%20the%20move")
check "upload makes the folder and stores the file" '"path":"Backups/site/2026/site-2026-01-05.zip"' "$UP"
check "upload answers with the checksum" "\"sha256\":\"$SUM\"" "$UP"
check "same name gets a suffix" '"name":"site-2026-01-05 (1).zip"' "$(ag key.txt -T "$TMP/blob.mp4" "$BASE/api/agent/upload?folder=Backups/site/2026&name=site-2026-01-05.zip")"
LISTED=$(ag key.txt --get --data-urlencode 'path=Backups/site/2026' "$BASE/api/agent/list")
check "the program sees title and author" '"uploaded_through":"Claude Code"' "$LISTED"
check "the program sees the description" '"description":"Before the move"' "$LISTED"
check "the page marks the file" '"via":"Claude Code"' "$(req rw GET '/api/list?path=Backups/site/2026')"
check "the page shows the admin as the author" '"up_by":"@admin"' "$(req rw GET '/api/list?path=Backups/site/2026')"
ag key.txt -o "$TMP/back.bin" "$BASE/api/agent/download?path=Backups/site/2026/site-2026-01-05.zip" > /dev/null
cmp -s "$TMP/blob.mp4" "$TMP/back.bin" && ok "download gives the same bytes" || bad "download gives the same bytes"
AGQ="folder=$(enc 'Бэкапы/Мой сайт')&name=$(enc 'сайт-2026.zip')"
AGUP=$(ag key.txt -T "$TMP/blob.mp4" "$BASE/api/agent/upload?$AGQ")
check "a program's Cyrillic names become Latin on disk" '"path":"Bekapy/Moi sait/sait-2026.zip"' "$AGUP"
check "the program is told the shown name" '"shown_as":"сайт-2026.zip"' "$AGUP"
check "the same shown folder is found again, not made twice" '"path":"Bekapy/Moi sait/sait-2026 (1).zip"' "$(ag key.txt -T "$TMP/blob.mp4" "$BASE/api/agent/upload?$AGQ")"
[ "$(ls "$ROOT" | grep -c '^Bekapy')" = 1 ] && ok "one folder on disk" || bad "one folder on disk"
check "download of a folder refused" is_folder "$(ag key.txt "$BASE/api/agent/download?path=Backups")"
check "describe" '"title":"Old site"' "$(ag key.txt -X POST -H 'Content-Type: application/json' -d '{"path":"Backups/site","title":"Old site"}' "$BASE/api/agent/describe")"
check "path outside the storage refused" bad_path "$(ag key.txt --get --data-urlencode 'path=../x' "$BASE/api/agent/list")"
check "read-only key lists" '"name":"Backups"' "$(ag key-ro.txt "$BASE/api/agent/list")"
check "read-only key cannot upload" '"error":"forbidden"' "$(ag key-ro.txt -T "$TMP/blob.mp4" "$BASE/api/agent/upload?folder=Backups&name=x.bin")"
check "read-only key cannot create folders" 403 "$(ag key-ro.txt -X POST -H 'Content-Type: application/json' -d '{"path":"Nope"}' "$BASE/api/agent/mkdir")"
check "read-only key cannot describe" 403 "$(ag key-ro.txt -X POST -H 'Content-Type: application/json' -d '{"path":"Backups","title":"x"}' "$BASE/api/agent/describe")"
[ ! -e "$ROOT/Nope" ] && [ ! -e "$ROOT/Backups/x.bin" ] && ok "read-only key changed nothing on disk" || bad "read-only key changed nothing on disk"
check "a key does not open the page API" 401 "$(ag key.txt "$BASE/api/list?path=")"
check "a key does not open the admin API" 401 "$(ag key.txt "$BASE/api/admin/users")"
check "a key cannot delete" 401 "$(ag key.txt -X POST -H 'Content-Type: application/json' -d '{"paths":["Backups"]}' "$BASE/api/delete")"
check "no delete address for programs" 404 "$(ag key.txt -X POST -H 'Content-Type: application/json' -d '{"path":"Backups"}' "$BASE/api/agent/delete")"
echo "== search"
SR=$(req rw GET '/api/search?q=site-2026')
check "search by a part of the name" '"path":"Backups/site/2026/site-2026-01-05.zip"' "$SR"
check "search tells the folder" '"folder":"Backups/site/2026"' "$SR"
check "search tells the names of the folders on the way" '"trail":["Backups","site","2026"]' "$SR"
check "search counts what matched" '"total":2' "$SR"
check "search does not mind the letter case" '"total":2' "$(req rw GET '/api/search?q=SITE-2026')"
SR=$(req rw GET "/api/search?q=$(enc 'сайт-2026')")
check "search by the name people see" '"path":"Bekapy/Moi sait/sait-2026.zip"' "$SR"
ST=$(req rw GET '/api/search?q=bekapi')
check "search: Latin letters in another spelling find a Russian name" '"path":"Bekapy"' "$ST"
check "search tells which part of the name fitted" '"marks":["Бэкапы"]' "$ST"
check "search: Russian letters find a Latin name" '"path":"Backups/site"' "$(req rw GET "/api/search?q=$(enc 'сите')")"
check "search: a query typed with the wrong keyboard layout is understood" '"path":"Backups"' "$(req rw GET "/api/search?q=$(enc 'ифслгзы')")"
refute "search: another word stays another word" '"path"' "$(req rw GET '/api/search?q=bokapi')"
check "search gives the shown names of the folders" '"trail":["Бэкапы","Мой сайт"]' "$SR"
check "search by the name on disk" '"label":"сайт-2026.zip"' "$(req rw GET '/api/search?q=sait-2026.zip')"
SR=$(req rw GET "/api/search?q=$(enc 'мой сайт')")
check "search finds folders" '"path":"Bekapy/Moi sait"' "$SR"
check "and says it is a folder" '"dir":true' "$SR"
check "search by the title" '"path":"Backups/site"' "$(req rw GET '/api/search?q=old%20site')"
check "words in any order" '"total":2' "$(req rw GET '/api/search?q=zip%20site-2026')"
check "every word has to be there" '"total":0' "$(req rw GET '/api/search?q=site-2026%20flac')"
check "search inside a folder" '"total":2' "$(req rw GET '/api/search?q=2026&path=Bekapy')"
check "search inside a folder that is not there" not_found "$(req rw GET '/api/search?q=2026&path=Nowhere')"
[ "$(req rw GET '/api/search?q=2026&limit=1' | grep -o '"path":' | wc -l)" = 1 ] && ok "limit cuts the list, not the count" || bad "limit cuts the list, not the count"
echo "dropped in by hand" > "$ROOT/Docs/dropped-by-explorer.txt"
check "a file put there with Explorer is found at once" '"path":"Docs/dropped-by-explorer.txt"' "$(req rw GET '/api/search?q=explorer')"
rm -f "$ROOT/Docs/dropped-by-explorer.txt"
check "a one-letter query is refused" bad_query "$(req rw GET '/api/search?q=a')"
check "search needs sign-in" 401 "$(req anon GET '/api/search?q=site')"
check "the read-only user searches too" '"total":2' "$(req ro GET '/api/search?q=site-2026')"
AS=$(ag key-ro.txt "$BASE/api/agent/search?q=$(enc 'сайт-2026')")
check "a program searches" '"path":"Bekapy/Moi sait/sait-2026.zip"' "$AS"
check "a program is told the shown name and the folder" '"folder":"Bekapy/Moi sait"' "$AS"
check "a program is told the shown name" '"shown_as":"сайт-2026.zip"' "$AS"
check "a program is told how many matched" '"count":2' "$AS"
check "a program searches inside a folder" '"count":2' "$(ag key.txt "$BASE/api/agent/search?q=site-2026&path=Backups")"
check "a program's limit" 'Only the best 1 of 2' "$(ag key.txt "$BASE/api/agent/search?q=site-2026&limit=1")"
check "a program finds a name written in the other alphabet" '"path":"Bekapy"' "$(ag key.txt "$BASE/api/agent/search?q=bekapi")"
check "a program's short query is refused with advice" '2 to 100 characters' "$(ag key.txt "$BASE/api/agent/search?q=a")"
check "a program's search needs a key" 401 "$(curl -s -w '\n%{http_code}' "$BASE/api/agent/search?q=site")"
check "the help tells about the search" '/api/agent/search?q=' "$(curl -s "$BASE/api/agent/help")"
check "a user cannot destroy a key" forbidden "$(req rw DELETE "/api/admin/agent-keys/$KEY_ID")"
check "the admin destroys the key" '"ok":true' "$(req admin DELETE "/api/admin/agent-keys/$KEY_ID")"
check "a destroyed key stops working at once" 401 "$(ag key.txt "$BASE/api/agent/whoami")"
check "the other key still works" '"access":"read only"' "$(ag key-ro.txt "$BASE/api/agent/whoami")"
KEYLOG=$(req admin GET /api/admin/log)
check "journal: made through the program" '"via":"Claude Code"' "$KEYLOG"
check "journal: key made" '"action":"agent_add"' "$KEYLOG"
check "journal: key destroyed" '"action":"agent_remove"' "$KEYLOG"

echo "== the look of a folder: own order, subfolders as a tree, pages"
check "mkdir for the views" '"name":"Views"' "$(req rw POST /api/mkdir '{"dir":"","name":"Views"}')"
for n in One Two; do req rw POST /api/mkdir "{\"dir\":\"Views\",\"name\":\"$n\"}" > /dev/null; done
req rw POST /api/mkdir '{"dir":"Views/One","name":"Deep"}' > /dev/null
req rw POST /api/mkdir '{"dir":"Views/One/Deep","name":"Deeper"}' > /dev/null
for n in a b c; do put rw Views "$n.txt" "$TMP/a.txt" > /dev/null; done
VL=$(req rw GET '/api/list?path=Views')
check "at first: no own order, no tree, 100 on a page" '"view":{"custom":false,"ordered":false,"tree":false}' "$VL"
check "the page size comes with the list" '"page_size":100' "$VL"
refute "no places without an own order" '"pos"' "$VL"
refute "no subfolders without the tree" '"below"' "$VL"
check "view needs sign-in" 401 "$(req anon POST /api/view '{"dir":"Views","custom":true}')"
check "tree needs sign-in" 401 "$(req anon POST /api/tree '{"paths":[""]}')"
check "a missing folder has no view" not_found "$(req rw POST /api/view '{"dir":"Nowhere","custom":true}')"
check "a path in the order is refused" bad_request "$(req rw POST /api/view '{"dir":"Views","order":["One/Deep"]}')"
check "own order saved" '"ok":true' "$(req rw POST /api/view '{"dir":"Views","custom":true,"order":["c.txt","Two","a.txt","One","b.txt","c.txt"]}')"
VL=$(req rw GET '/api/list?path=Views')
check "the list tells the order is on" '"view":{"custom":true,"ordered":true,"tree":false}' "$VL"
PLACES=$(printf '%s' "$VL" | head -1 | node -e 'let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>{const e=JSON.parse(s).entries;process.stdout.write(e.map((x)=>x.name+"="+x.pos).sort().join(" "))})')
check "every item knows its place, a name given twice counts once" 'One=3 Two=1 a.txt=2 b.txt=4 c.txt=0' "$PLACES"
check "a read-only person may have an own order too" '"ok":true' "$(req ro POST /api/view '{"dir":"Views","custom":true,"order":["b.txt","a.txt"]}')"
check "it is their own: another person's order is not touched" 'One=3 Two=1 a.txt=2 b.txt=4 c.txt=0' "$(req rw GET '/api/list?path=Views' | head -1 | node -e 'let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>{const e=JSON.parse(s).entries;process.stdout.write(e.map((x)=>x.name+"="+x.pos).sort().join(" "))})')"
check "the administrator sees the folder the usual way" '"view":{"custom":false,"ordered":false,"tree":false}' "$(req admin GET '/api/list?path=Views')"
check "rename an ordered file" '"ok":true' "$(req rw POST /api/rename '{"path":"Views/a.txt","name":"z.txt"}')"
check "the renamed file keeps its place" 'One=3 Two=1 b.txt=4 c.txt=0 z.txt=2' "$(req rw GET '/api/list?path=Views' | head -1 | node -e 'let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>{const e=JSON.parse(s).entries;process.stdout.write(e.map((x)=>x.name+"="+x.pos).sort().join(" "))})')"
put rw Views new.txt "$TMP/a.txt" > /dev/null
check "a file that came later has no place yet" 'new.txt=null' "$(req rw GET '/api/list?path=Views' | head -1 | node -e 'let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>{const e=JSON.parse(s).entries;process.stdout.write(e.map((x)=>x.name+"="+x.pos).sort().join(" "))})')"
check "the order switched off" '"ok":true' "$(req rw POST /api/view '{"dir":"Views","custom":false}')"
VL=$(req rw GET '/api/list?path=Views')
check "off, but kept for the next time" '"view":{"custom":false,"ordered":true,"tree":false}' "$VL"
refute "no places while it is off" '"pos"' "$VL"
check "the tree switched on in one folder" '"ok":true' "$(req rw POST /api/view '{"dir":"Views","tree":true}')"
VL=$(req rw GET '/api/list?path=Views')
check "the list brings the deeper folders, the shallow first" '"path":"One/Deep"' "$VL"
check "all the way down" '"path":"One/Deep/Deeper"' "$VL"
refute "the folders of the list itself are not repeated below" '"path":"Two"' "$VL"
check "nothing is cut in a small folder" '"below_cut":false' "$VL"
refute "another folder is not shown as a tree" '"below"' "$(req rw GET '/api/list?path=Docs')"
check "rename a folder with a view" '"ok":true' "$(req rw POST /api/rename '{"path":"Views","name":"Looks"}')"
req rw POST /api/mkdir '{"dir":"","name":"Attic"}' > /dev/null
check "move the folder with a view" '"done":1' "$(req rw POST /api/move '{"paths":["Views"],"dest":"Attic"}')"
check "the view follows the moved folder" '"view":{"custom":false,"ordered":true,"tree":true}' "$(req rw GET '/api/list?path=Attic/Views')"
TREE=$(req rw POST /api/tree '{"paths":["","Attic","Attic/Views","Attic/Views/One","Nowhere","../x"]}')
check "tree: the top folders" '"name":"Attic"' "$TREE"
check "tree: a folder under the name people see" '{"kids":true,"label":"Looks","name":"Views","private":false}' "$TREE"
check "tree: a folder with folders inside says so" '{"kids":true,"label":null,"name":"One","private":false}' "$TREE"
check "tree: a folder without them too" '{"kids":false,"label":null,"name":"Two","private":false}' "$TREE"
check "tree: a deeper level" '"Attic/Views/One":[{"kids":true,"label":null,"name":"Deep","private":false}]' "$TREE"
refute "tree: a missing folder is left out" 'Nowhere' "$TREE"
refute "tree: files are not there" 'b.txt' "$TREE"
check "a private folder inside" '"ok":true' "$(req rw POST /api/private '{"path":"Attic/Views/One/Deep","private":true}')"
TREE=$(req ro POST /api/tree '{"paths":["Attic/Views/One","Attic/Views/One/Deep"]}')
check "tree: another person's private folder is not there" '"Attic/Views/One":[]' "$TREE"
refute "tree: and cannot be asked about" 'Deeper' "$TREE"
check "the owner sees it marked" '"name":"Deep","private":true' "$(req rw POST /api/tree '{"paths":["Attic/Views/One"]}')"
req ro POST /api/view '{"dir":"Attic/Views","tree":true}' > /dev/null
refute "list as a tree: another person's private folder is not there" 'Deep' "$(req ro GET '/api/list?path=Attic/Views')"
check "list as a tree: the owner has it, marked" '"path":"One/Deep","private":true' "$(req rw GET '/api/list?path=Attic/Views')"
check "page size out of range refused" bad_page_size "$(req admin POST /api/admin/settings '{"page_size":5}')"
check "page size too big refused" bad_page_size "$(req admin POST /api/admin/settings '{"page_size":1001}')"
check "only the administrator sets it" 403 "$(req rw POST /api/admin/settings '{"page_size":50}')"
check "page size and the tree for everybody saved" '"ok":true' "$(req admin POST /api/admin/settings '{"page_size":25,"tree_default":true}')"
check "settings tell them" '"page_size":25' "$(req admin GET /api/admin/settings)"
check "settings tell the tree too" '"tree_default":true' "$(req admin GET /api/admin/settings)"
VL=$(req admin GET '/api/list?path=Attic/Views')
check "the new page size reaches every list" '"page_size":25' "$VL"
check "who has not chosen gets the tree" '"tree":true' "$VL"
req rw POST /api/view '{"dir":"Docs","tree":false}' > /dev/null
check "who has chosen keeps their choice" '"tree":false' "$(req rw GET '/api/list?path=Docs')"
check "the general tree switched off again" '"ok":true' "$(req admin POST /api/admin/settings '{"page_size":100,"tree_default":false}')"
check "delete the folder with a view" '"done":1' "$(req rw POST /api/delete '{"paths":["Attic/Views"]}')"
check "mkdir with the same name" '"name":"Views"' "$(req rw POST /api/mkdir '{"dir":"Attic","name":"Views"}')"
check "the new folder starts with no view of the old one" '"view":{"custom":false,"ordered":false,"tree":false}' "$(req rw GET '/api/list?path=Attic/Views')"
req rw POST /api/delete '{"paths":["Attic"]}' > /dev/null

echo "== delete and journal"
check "delete file and folder" '"done":2' "$(req rw POST /api/delete "{\"paths\":[\"Docs/note (2).txt\",\"FromExplorer\"]}")"
[ ! -e "$ROOT/FromExplorer" ] && ok "folder is gone from disk" || bad "folder is gone from disk"
LOG=$(req admin GET /api/admin/log)
for action in upload delete rename move mkdir; do check "journal has $action" "\"action\":\"$action\"" "$LOG"; done
check "journal names the user" '"actor":"Anna"' "$LOG"

echo "== settings"
check "bad network name refused" bad_hostname "$(req admin POST /api/admin/settings '{"mdns_name":"my server"}')"
check "settings readable" '"mdns_name":"f"' "$(req admin GET /api/admin/settings)"
check "change PIN signs the user out" '"ok":true' "$(req admin POST /api/admin/users/1 '{"pin":"newpin-778899"}')"
check "old session is gone" 401 "$(req rw GET '/api/list?path=')"
check "delete user" '"ok":true' "$(req admin DELETE /api/admin/users/2)"

echo "== five wrong PINs pause the device"
for n in 1 2 3 4; do
  check "wrong PIN $n" bad_pin "$(req anon POST /api/login '{"pin":"wrong-pin"}')"
done
check "fifth wrong PIN starts the pause" locked "$(req anon POST /api/login '{"pin":"wrong-pin"}')"
check "right PIN is refused during the pause" 429 "$(req anon POST /api/login '{"pin":"newpin-778899"}')"
check "state reports the pause" '"lock":' "$(req anon GET /api/state | grep -v '"lock":null')"

echo
echo "passed: $pass, failed: $fail"
[ "$fail" -eq 0 ]
