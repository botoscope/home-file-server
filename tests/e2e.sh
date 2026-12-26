#!/usr/bin/env bash
# End-to-end test of the HTTP API against a freshly started server that has
# not been configured yet (no fserver.db next to the executable).
#
#   tests/e2e.sh <base-url> <storage-dir>
#   tests/e2e.sh http://127.0.0.1 D:/projects/home-server/_test/root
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
check "mkdir duplicate refused" exists "$(req rw POST /api/mkdir '{"dir":"","name":"docs"}')"
check "mkdir bad name refused" bad_name "$(req rw POST /api/mkdir '{"dir":"","name":"a:b"}')"
check "nested mkdir" '"name":"2026"' "$(req rw POST /api/mkdir '{"dir":"Docs","name":"2026"}')"
check "upload" '"name":"note.txt"' "$(put rw Docs note.txt "$TMP/a.txt")"
check "same name gets (1)" '"name":"note (1).txt"' "$(put rw Docs note.txt "$TMP/b.txt")"
check "same name gets (2)" '"name":"note (2).txt"' "$(put rw Docs note.txt "$TMP/b.txt")"
check "cyrillic name" 'Отчёт май.txt' "$(put rw Docs 'Отчёт май.txt' "$TMP/a.txt")"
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
check "folder title kept" '"title":"Documents"' "$(req rw GET '/api/list?path=Papers')"
check "child metadata kept after folder rename" '"title":"My note"' "$(req rw GET '/api/list?path=Papers/2026')"
check "move into itself refused" into_itself "$(req rw POST /api/move '{"paths":["Papers"],"dest":"Papers/2026"}')"
check "move to the same place refused" same_place "$(req rw POST /api/move '{"paths":["Papers/2026"],"dest":"Papers"}')"

echo "== Default folder is protected"
check "rename Default refused" protected "$(req admin POST /api/rename '{"path":"Default","name":"Other"}')"
check "delete Default refused" protected "$(req admin POST /api/delete '{"paths":["Default"]}')"
check "move Default refused" protected "$(req admin POST /api/move '{"paths":["default"],"dest":"Papers"}')"
rmdir "$ROOT/Default" 2>/dev/null
req ro GET '/api/list?path=' > /dev/null
[ -d "$ROOT/Default" ] && ok "Default comes back if removed by hand" || bad "Default comes back"

echo "== read-only user"
check "ro can list" '"entries"' "$(req ro GET '/api/list?path=Papers')"
check "ro can download" 'second' "$(req ro GET "/f/Papers/$(enc 'note (1).txt')")"
check "ro cannot upload" 403 "$(put ro Papers x.txt "$TMP/a.txt")"
check "ro cannot mkdir" 403 "$(req ro POST /api/mkdir '{"dir":"","name":"X"}')"
check "ro cannot rename" 403 "$(req ro POST /api/rename '{"path":"Papers","name":"X"}')"
check "ro cannot move" 403 "$(req ro POST /api/move '{"paths":["Papers/2026"],"dest":""}')"
check "ro cannot delete" 403 "$(req ro POST /api/delete '{"paths":["Papers"]}')"
check "ro cannot edit metadata" 403 "$(req ro POST /api/meta '{"path":"Papers","title":"x"}')"
[ ! -e "$ROOT/Papers/x.txt" ] && ok "refused upload left nothing on disk" || bad "refused upload left a file"

echo "== paths stay inside the storage folder"
check "dot-dot in list" bad_path "$(req rw GET '/api/list?path=../')"
check "dot-dot in download" bad_path "$(curl -s -b "$TMP/rw" --path-as-is "$BASE/f/Papers/../../fserver.db")"
check "encoded dot-dot in download" bad_path "$(curl -s -b "$TMP/rw" --path-as-is "$BASE/f/Papers/%2e%2e/%2e%2e/fserver.db")"
check "backslash path" bad_path "$(req rw GET "/api/list?path=$(enc '..\..')")"
check "drive letter" bad_path "$(req rw GET "/api/list?path=$(enc 'C:')")"
check "upload with a path in the name" bad_name "$(put rw Papers '../evil.txt' "$TMP/a.txt")"
check "download without sign-in" 401 "$(req anon GET "/f/Papers/$(enc 'note (1).txt')")"

echo "== download, ranges, direct link"
head -c 3000000 /dev/urandom > "$TMP/blob.mp4"
check "upload binary" '"name":"clip.mp4"' "$(put rw Papers clip.mp4 "$TMP/blob.mp4")"
curl -s -b "$TMP/rw" -o "$TMP/full.bin" "$BASE/f/Papers/clip.mp4"
cmp -s "$TMP/blob.mp4" "$TMP/full.bin" && ok "download equals upload" || bad "download equals upload"
HEAD=$(curl -s -I -b "$TMP/rw" "$BASE/f/Papers/clip.mp4")
check "video content type" 'video/mp4' "$HEAD"
check "accept-ranges" 'accept-ranges: bytes' "$HEAD"
PART=$(curl -s -b "$TMP/rw" -H 'Range: bytes=1000000-1000099' -o "$TMP/part.bin" -D - "$BASE/f/Papers/clip.mp4")
check "range gives 206" '206' "$PART"
check "content-range" 'content-range: bytes 1000000-1000099/3000000' "$PART"
cmp -s <(dd if="$TMP/blob.mp4" bs=1 skip=1000000 count=100 2>/dev/null) "$TMP/part.bin" && ok "range bytes are right" || bad "range bytes are right"
TAIL=$(curl -s -b "$TMP/rw" -H 'Range: bytes=-16' -D - -o "$TMP/tail.bin" "$BASE/f/Papers/clip.mp4")
check "suffix range" 'content-range: bytes 2999984-2999999/3000000' "$TAIL"
check "range past the end gives 416" '416' "$(curl -s -o /dev/null -w '%{http_code}' -b "$TMP/rw" -H 'Range: bytes=3000000-' "$BASE/f/Papers/clip.mp4")"
check "attachment on ?dl=1" 'attachment' "$(curl -s -I -b "$TMP/rw" "$BASE/f/Papers/clip.mp4?dl=1")"
check "text is served as plain text" 'text/plain; charset=utf-8' "$(curl -s -I -b "$TMP/rw" "$BASE/f/Papers/$(enc 'note (1).txt')")"
LINK=$(req ro GET '/api/link?path=Papers/clip.mp4' | head -1 | sed 's/.*"url":"\([^"]*\)".*/\1/')
check "direct link works without a cookie" '206' "$(curl -s -o /dev/null -w '%{http_code}' -H 'Range: bytes=0-9' "$BASE$LINK")"
check "direct link is bound to its file" '401' "$(curl -s -o /dev/null -w '%{http_code}' "$BASE$(echo "$LINK" | sed 's/clip\.mp4/note%20%281%29.txt/')")"
check "tampered signature refused" '401' "$(curl -s -o /dev/null -w '%{http_code}' "$BASE${LINK%?}0")"
req ro POST /api/logout > /dev/null
check "direct link dies with the session" '401' "$(curl -s -o /dev/null -w '%{http_code}' "$BASE$LINK")"
check "signed-out cookie is useless" 401 "$(req ro GET '/api/list?path=')"

echo "== listening place, one per person"
check "no place yet" '"file":null' "$(req rw GET '/api/listen?dir=Papers')"
check "place saved" '"ok":true' "$(req rw POST /api/listen '{"dir":"Papers","file":"clip.mp4","position":42}')"
check "place read back" '"file":"clip.mp4","position":42' "$(req rw GET '/api/listen?dir=Papers')"
check "the admin has an own place" '"file":null' "$(req admin GET '/api/listen?dir=Papers')"
check "place for a missing file refused" not_found "$(req rw POST /api/listen '{"dir":"Papers","file":"nothing.mp3","position":1}')"
check "place outside the storage refused" bad_path "$(req rw POST /api/listen '{"dir":"../x","file":"clip.mp4","position":1}')"
check "place needs a session" 401 "$(req anon GET '/api/listen?dir=Papers')"
check "rename the folder" '"ok":true' "$(req rw POST /api/rename '{"path":"Papers","name":"Papers2"}')"
check "place follows the renamed folder" '"file":"clip.mp4","position":42' "$(req rw GET '/api/listen?dir=Papers2')"
check "rename the folder back" '"ok":true' "$(req rw POST /api/rename '{"path":"Papers2","name":"Papers"}')"

echo "== refused upload leaves a reason for the page"
check "upload into a missing folder" not_found "$(curl -s -m 60 -b "$TMP/rw" -T "$TMP/blob.mp4" "$BASE/api/upload?dir=Nowhere&name=x.bin&id=e2e-refused-1")"
check "the page learns the reason" '"error":"not_found"' "$(req rw POST /api/upload-failed '{"id":"e2e-refused-1","name":"x.bin","size":3000000,"sent":0,"readable":true}')"
check "unknown upload id" '"known":false' "$(req rw POST /api/upload-failed '{"id":"e2e-nothing","name":"x.bin"}')"
check "odd file time does not break an upload" '"name":"odd-time.bin"' "$(curl -s -m 60 -b "$TMP/rw" -T "$TMP/blob.mp4" "$BASE/api/upload?dir=Papers&name=odd-time.bin&mtime=-11644473600000")"

echo "== delete and journal"
check "delete file and folder" '"done":2' "$(req rw POST /api/delete "{\"paths\":[\"Papers/note (2).txt\",\"FromExplorer\"]}")"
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
