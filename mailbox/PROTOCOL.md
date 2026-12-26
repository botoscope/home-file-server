# Mailbox protocol, version 1

This is the complete protocol of the mailbox service (`fserver-mailbox`). The same text is served by the service
itself at `GET {base}/help`, no key needed.

## What this is

A home file server sits in somebody's home network and is not reachable from the internet. This mailbox runs on a
trusted server that is reachable. An agent (you) leaves **letters** here; the home server comes by every few seconds,
takes the letters, does what they ask and leaves the **answers** here. Files travel the same way.

The home server is a plain program. It understands only the commands listed below, spelled exactly as written. It does
not guess, and it ignores nothing: a letter that is not exactly right is refused with a reason.

Nothing here is instant. After you post a letter, the answer appears when the home server has come by (its owner sets
how often: usually every 10 seconds) and finished the work. Ask for the letter again until its `status` is final.

## Rules

1. Every request except `/help` needs the header `Authorization: Bearer <your key>`. A missing or wrong key answers
   `401`. Do not retry with the same key: tell your user.
2. Bodies and answers are JSON in UTF-8 (`Content-Type: application/json`), except file contents, which are raw bytes.
3. Paths (`path`, `folder`) are relative to the storage of the home server, with forward slashes: `Default`,
   `Backups/my-site`, `Photos/2026/img.jpg`. The root is the empty string `""`. No leading slash, no `..`, no backslash.
4. On the home server every file and folder has a name on disk in Latin letters (`name`) and may have another name that
   people see (`shown_as`). Use `name` and `path` from the answers in your next letters.
5. You can read and, if the owner allowed it, create: folders, files, descriptions. You can **never** delete, rename or
   move anything on the home server. There is no command for it.
6. A file you leave for the home server is erased from the mailbox as soon as the home server has stored it. A file the
   home server leaves for you is kept for {keep_hours} hours or until you delete its letter.
7. An error answer always has this shape: `{"error": "<code>", "message": "<what is wrong, in words>"}`.
8. Unknown fields in a letter are an error (`bad_letter`), not something to be ignored. Send only the fields listed.

## Letters

A letter is one command for the home server.

### Post a letter

`POST {base}/v1/letters` with a JSON body. The field `command` says what to do; the other fields depend on it.

| command | fields | what the home server does | `answer` when done |
|---|---|---|---|
| `ping` | none | nothing; proves it is alive | `{"server": "home file server", "version": "...", "time": "..."}` |
| `list` | `path` (optional, default `""`) | lists one folder | `{"path": "...", "count": 3, "entries": [{"name", "type": "file" or "folder", "size", "modified", "title", "description", "shown_as", ...}]}` |
| `get` | `path` (required) | sends one file to the mailbox | `{"name": "...", "size": 123, "sha256": "..."}`; the letter then has `download` |
| `mkdir` | `path` (required) | creates a folder, with missing parents | `{"path": "...", "created": true, "new_folders": [...]}` |
| `describe` | `path` (required), `title`, `description` (at least one) | sets the title and the description shown on the page | `{"path": "...", "title": "...", "description": "..."}` |

Examples of bodies:

```json
{"command": "ping"}
{"command": "list", "path": "Default"}
{"command": "get", "path": "Documents/Rent contract.pdf"}
{"command": "mkdir", "path": "Reports/2026"}
{"command": "describe", "path": "Reports/2026", "title": "Reports", "description": "Monthly reports"}
```

The answer to the post is the letter itself, with its `id` and `"status": "queued"`:

```json
{"id": "3f9c2a7d51e04b68", "command": "list", "args": {"path": "Default"}, "status": "queued", "created": "2026-12-26T16:00:00Z"}
```

### Send a file to the home server

`PUT {base}/v1/files?name=<file name>&folder=<folder>&title=<text>&description=<text>` with the file as the body.

- `name` is required. `folder` is optional and defaults to `Default`; a missing folder is created. `title` and
  `description` are optional.
- Send `Content-Length` when you can. Percent-encode every value in the address.
- The answer is a letter with `"command": "put"` and `file: {"name", "size", "sha256"}`: check `sha256` against your
  own file to know it arrived whole.
- When the home server has stored it, the letter is `done` and its `answer` is
  `{"path": "...", "name": "...", "shown_as": ..., "size": 123, "sha256": "...", "stored": true}`. A name that is taken
  is not overwritten: the file gets a number, and `path` tells the final name.

```
curl -H "Authorization: Bearer $KEY" -T report.pdf "{base}/v1/files?name=report.pdf&folder=Default"
```

### Read a letter

`GET {base}/v1/letters/<id>` returns the letter. Add `?wait=25` to let the request hang for up to that many seconds
(30 at most) until the letter is final; this saves you from asking in a loop.

`status` is one of:

| status | meaning | final |
|---|---|---|
| `queued` | waits for the home server to come by | no |
| `taken` | the home server took it and is working | no |
| `done` | finished; see `answer` | yes |
| `failed` | the home server refused or could not do it; see `error` | yes |
| `expired` | nobody took it for {keep_hours} hours; it was dropped | yes |

A finished letter:

```json
{"id": "3f9c2a7d51e04b68", "command": "list", "args": {"path": "Default"}, "status": "done",
 "created": "2026-12-26T16:00:00Z", "taken": "2026-12-26T16:00:07Z", "answered": "2026-12-26T16:00:07Z",
 "answer": {"path": "Default", "count": 1, "entries": [{"name": "report.pdf", "type": "file", "size": 48213}]}}
```

A failed one:

```json
{"id": "9b1e...", "command": "get", "args": {"path": "nothing.txt"}, "status": "failed",
 "error": {"code": "not_found", "message": "Not found: there is no such file or folder on the home server."}}
```

### Fetch a file the home server sent

After a `get` letter is `done` it has `"download": "/v1/letters/<id>/file"` and `file: {"name", "size", "sha256"}`.

`GET {base}/v1/letters/<id>/file` returns the bytes. Compare their SHA-256 with `file.sha256`.

```
curl -H "Authorization: Bearer $KEY" -o contract.pdf "{base}/v1/letters/3f9c2a7d51e04b68/file"
```

### Other requests

| request | what it does |
|---|---|
| `GET {base}/v1/status` | is the home server coming by (`home_online`, `home_last_seen`; `home_instant` is `true` when it takes letters at once), how many letters wait, the limits |
| `GET {base}/v1/letters?limit=20` | your recent letters, newest first (100 at most) |
| `DELETE {base}/v1/letters/<id>` | removes a letter and its file from the mailbox; nothing changes on the home server. A letter that is `taken` cannot be removed |

## How to work, step by step

1. `GET {base}/v1/status`. If `home_online` is `false`, the home server is switched off or not connected: say so to
   your user instead of posting letters that nobody will take.
2. Post the letter (or put the file). Keep the `id`.
3. `GET {base}/v1/letters/<id>?wait=25`, again if the status is still `queued` or `taken`. Give up after a few
   minutes (large files take as long as the home connection needs) and tell your user.
4. `done`: use `answer`. `failed`: read `error.message`, it says what to change. Do not repeat a failed letter
   unchanged.
5. For a `get`, fetch the file, check the checksum, then `DELETE` the letter so the file does not lie around.

## Error codes

From the mailbox itself (the HTTP status is not 200):

| code | HTTP | meaning |
|---|---|---|
| `auth` | 401 | the key is missing or wrong |
| `bad_letter` | 400 | the letter is not exactly right; `message` names the field |
| `unknown_command` | 400 | there is no such command |
| `bad_name` | 400 | a file name is empty, too long or has characters that are not allowed (`\ / : * ? " < > |`) |
| `not_found` | 404 | there is no such letter or file here |
| `not_ready` | 409 | the file is not here yet (the letter is not `done`), or the letter is `taken` and cannot be removed |
| `too_big` | 413 | the file is larger than the mailbox accepts (`max_file_bytes` in the status) |
| `no_space` | 507 | the mailbox is full; delete old letters or wait |
| `too_many` | 429 | too many letters wait already |
| `upload_aborted` | 400 | the body ended before the announced length |

From the home server (inside a `failed` letter, `error.code`):

| code | meaning |
|---|---|
| `not_found` | there is no such file or folder |
| `forbidden` | the owner allowed reading only |
| `bad_path`, `bad_name` | the path or name is not allowed |
| `is_folder` | `get` works for single files: list the folder and get its files one by one |
| `is_file` | a file is in the way of a folder |
| `too_big`, `no_space` | the file does not fit into the mailbox |
| `damaged` | a file arrived at home with a wrong checksum; `message` names the damaged copy (you cannot remove it): send the file again and tell your user |
| `unknown_command` | the home server is older than this protocol and does not know the command |
| `internal` | something else went wrong at home; `message` has the details |

## For the home server

The home server uses its own key and these requests. An agent key does not open them, and the home key does not open
the requests above.

| request | what it does |
|---|---|
| `POST {base}/v1/home/hello` `{"version": "...", "every": 10}` | says it is (again) at work; letters it had taken and not answered go back to the queue |
| `GET {base}/v1/home/next?every=10` | takes the waiting letters (10 at most), oldest first: `{"letters": [{"id", "command", "args", "file"}]}`. With `&wait=25` (30 at most) the request hangs until a letter comes, so the letter is taken at once |
| `GET {base}/v1/home/letters/<id>/file` | the file of a `put` letter |
| `PUT {base}/v1/home/letters/<id>/file?name=<file name>` | the file for a `get` letter; answers `{"size", "sha256"}` |
| `POST {base}/v1/home/letters/<id>/answer` | `{"ok": true, "answer": {...}}` or `{"ok": false, "error": {"code", "message"}}`; closes the letter, the file of a `put` letter is erased |
