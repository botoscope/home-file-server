---
name: home-server-backup
description: Send a backup of a project, a folder or a single file to the home file server (fserver, http://f.local) with one command, or look at and fetch what is stored there. Uses the secret key the administrator made on the server's settings page; the key lives in a file and is never printed. Use when the user says "back this project up", "send it to the home server", "save it on the file server", "what is on the home server", "get that file from the home server".
---

# Backup to the home file server

The user has a file server at home (https://github.com/botoscope/home-file-server). In the home network it answers at
`http://f.local` (plain HTTP on purpose; it is never reachable from the internet). A program gets in with a secret key
that the administrator made on the settings page. The administrator can destroy the key at any moment; then every
request answers 401.

The goal: the user says "back this project up to the home server", you do it and answer where it is. No questions on
the way unless something is really missing.

## One command

```
node ~/.claude/skills/home-server-backup/backup.mjs "<project folder>"
```

It makes `<folder name>-YYYY-MM-DD-HHMM.zip` in a temp folder, stores it on the server in `Backups/<folder name>/`,
compares the SHA-256 of what arrived with the local file, deletes the temp archive and prints the result. Exit code 0
means stored and verified; anything else prints `NOT STORED:` with the reason.

Options: `--note "<what and why>"` (description shown next to the file), `--to "<server folder>"`, `--name <file>`,
`--exclude a,b` (more names to leave out), `--all` (leave nothing out), `--keep` (keep the local archive). A single
file is sent as it is: `node .../backup.mjs "<file>" --to "Docs"`.

Left out of a folder archive by default: `node_modules, target, .venv, venv, __pycache__, .next, .nuxt, .cache,
.gradle`. `.git` is kept: the history is part of a backup. Add project-specific heavy or rebuildable folders with
`--exclude` and tell the user what was left out. For a project of many GB say the size first and ask before sending.

Then report, result first: the path on the server, the size, that the checksum matched, what was left out.

## The key

- File: `~/.claude/home-server-key.txt` (one line, `Authorization: Bearer fsk_...`). Another place: the environment
  variable `HOME_SERVER_KEY_FILE` or `--key-file`.
- Never print the key and never put it into a command line, a commit or a report. `curl` reads it straight from the
  file: `curl -H @"<key file>" ...` (PowerShell: `curl.exe -H "@<key file>" ...`).
- No file, or the server answers 401 (the key was destroyed): do not look for another way in. Tell the user: open
  `http://f.local` as the administrator, Settings, "Keys for Claude Code", make a key, download the key file and put it
  into `~/.claude/`. Then repeat the command.
- "this key is read only": listing and downloading work; for a backup the user has to make a key with "Read and create".

## Other things a key can do

Ask the server itself, the text is always current: `curl http://f.local/api/agent/help` (no key needed). In short, all
under `http://f.local/api/agent/`, with the key in the header:

| Request | What |
|---|---|
| `GET whoami` | what the key may do |
| `GET list?path=<folder>` | files and folders (name, type, size, modified, title, description, who uploaded); a folder has the size and the number of files of everything in it |
| `GET search?q=<words>` | find files and folders by name over the whole storage: every word must be in the name (as shown or as on disk) or in the title, in either alphabet ("smysl" finds "Смысл" and the other way round); `&path=<folder>` narrows it, `&limit=` up to 500; each entry has `path` (ready for `download`), `folder`, `type`, `size`, `modified` |
| `POST mkdir` `{"path":"A/B"}` | create a folder with missing parents |
| `PUT upload?folder=..&name=..` (body = the file, `curl -T`) | store a file of any size, the answer has `sha256` |
| `GET download?path=<file>` | fetch a file (`curl -f -o`) |
| `POST describe` `{"path":..,"title":..,"description":..}` | title and description on the page |

A program cannot delete, rename or move anything and does not see the people, the settings or the journal. If the user
asks for that, say it is done on the server's page by hand. Everything stored is shown on the page as uploaded by the
administrator through the key's name. A folder in the answer may have `shown_as`: that is the name people see on the
page, `name` is the name on disk and the one to use in paths.

## Pitfalls

- Windows shells damage non-ASCII text in `curl` arguments (the server then answers `bad_path` or `bad_name`). Use the
  script (it encodes names itself) or percent-encode by hand; names made by you are better ASCII.
- Git Bash `curl` does not understand `/tmp/...` or `/c/...` after `@`: give a Windows path (`cygpath -m`).
- `f.local` not found from this computer: it is not in the home network, or the name does not resolve here. Set
  `HOME_SERVER_URL` to the address with numbers from the server's settings page (on the server computer itself
  `http://127.0.0.1`).
- A taken file name is not overwritten: the server stores `name (1).zip` and tells the final name in the answer.
- Files that another program holds open for writing are still read by the script (7-Zip `-ssw`); files it cannot read
  are listed as a warning and the backup is stored without them: tell the user.
- The script needs Node 18 or newer and one of: 7-Zip, Windows `tar`, `zip`.
