# Home File Server (fserver)

**Version 1.5.0**

A file server for the home Wi-Fi. One Windows executable with the web interface inside: it runs as a Windows service,
and everybody at home opens `http://f.local` in a browser on a computer or a phone to upload, view and download files.
No client apps, no cloud, no account anywhere.

It is made for a home network only. There is no HTTPS and it must not be exposed to the internet.

![Folder with photos](docs/screenshots/folder.png)

The interface speaks English, Russian, Ukrainian, Spanish, French, Italian and German. It opens in the language of the
browser, and each person can pick another one in Settings (the gear at the top).

## What it does

- **One folder on the computer is the storage.** Folders on the page are real folders, files are plain files. Whatever
  you put there with Explorer shows up on the page by itself, and the other way round.
- **Any folder can be the storage, a whole disk too, full or empty.** What is already there is taken as it is: nothing
  is renamed, moved or touched. The server reads it through once, and from then on only follows the changes that
  Windows reports. It does no disk work while nothing happens.
- **Search by name** in the middle of the header, over the whole storage, with answers while you type. A recording
  plays right in the list of hits; "Go to folder" opens the folder and points the file out. A name is found as people
  see it and as it is on disk, in any language, and so is a title.
- **The search understands the other alphabet.** "smysl" and "smisl" find "Смысл", "смысл" finds "smysl", and a query
  typed with the wrong keyboard layout switched on ("cvsck") is read the way it was meant.
- **Every folder shows its size and the number of files in it**, the folders inside it included. The main page tells
  the same about the whole storage.
- **The list is sorted by a click on a column header**: by name, by size or by date, a second click turns the order
  round. The choice is kept in the browser.
- **Your own order of a folder.** Switch "My order" on and drag the rows by their handles (a mouse, a finger, or the
  arrow keys) until the folder stands the way you want it. The order belongs to that one folder and to you: other
  people keep seeing the folder their own way, and the player follows your order.
- **A tree of folders at the side**, always there: open the levels with the plus signs, click a name to go to that
  folder, from wherever you are. On a narrow screen it slides in by a button in the header.
- **Subfolders as a tree in the list.** With the "Subfolders" switch a folder shows, under each of its folders, the
  folders inside, shifted to the right, all the way down. Each person switches it for each folder; the administrator
  sets what a folder looks like where nobody has chosen.
- **A long folder comes in pages.** A folder with more than 100 files and folders (the number is a setting, from 10
  to 1000) is shown page by page, so that thousands of rows do not slow the browser down.
- **Seven languages**, chosen by each person in Settings; English when the browser asks for anything else.
- **Sign-in with one field.** Each person gets a PIN, and the PIN alone tells who it is. One administrator with a
  separate super-password manages people and settings. Rights are "read only" or "full access".
- **Upload** with a button or by drag and drop, many files at once, with progress and speed. Files are written to disk
  as they arrive, so size does not matter (tested with files over 3 GB from a phone).
- **Drop a whole folder** onto the page (from Explorer or straight out of an opened zip archive): the same folder with
  its subfolders and files appears on the server.
- **Open in the browser:** photos, video with seeking, audio, text, PDF. A video has a direct link for an external player.
- **Audio book player.** A folder with audio files gets a player above the list; it moves on to the next file by
  itself and remembers, per person and on the server, the file and the second where they stopped. Start on the
  computer, continue on the phone.
- **Private folders.** Tick "Private folder" in the properties of a folder you created: from then on only you and the
  administrator see it and can do anything with it. A folder the administrator makes private is for the administrator
  alone. For everybody else the folder does not exist, in the list or by its address.
- **Names in any language, Latin on disk.** Name a folder or upload a file in Cyrillic, Chinese or with any symbols:
  people keep seeing that name on the page and get it back when they download, while on disk it becomes a short Latin
  name (at most 64 characters) that every program, archive and file system handles: "Сімейний архів" is stored as
  `Simeinii arkhiv`. Renaming a folder changes only the name people see; a taken name on disk silently gets a number.
- **Title and description** for any file or folder; they survive rename and move.
- **Select all / Shift + click** to move or delete many files at once.
- **Action journal** for the administrator: who uploaded, deleted, renamed, moved what and when. Kept for three years.
- **Keys for AI coding agents.** The administrator can make a secret key for a program such as Claude Code. With it
  the program can read the storage and, if allowed, create folders and upload files (for example a backup of a
  project), but never delete, rename or move. Everything it stores is marked "through Claude Code".
- **Finds itself on the network** as `f.local` (mDNS), including from Android phones. The name is a setting.
- A broken upload says why (the server refused it and for what reason, the browser could not read the file, the
  connection was lost), and the server log has a line for it.

![Search in the header, and folders with their size and number of files](docs/screenshots/search.png)

![The tree of folders at the side, subfolders as a tree and a person's own order](docs/screenshots/tree.png)

| Audio book player | On a phone |
|---|---|
| ![Player](docs/screenshots/player.png) | <img src="docs/screenshots/phone-player.png" width="280" alt="Player on a phone"> |

| Private folders | Files stored by Claude Code |
|---|---|
| ![Private folders](docs/screenshots/private.png) | ![Backups](docs/screenshots/claude-code-files.png) |

| Sign-in | People and their rights |
|---|---|
| ![Sign-in](docs/screenshots/sign-in.png) | ![People](docs/screenshots/users.png) |

![Action journal](docs/screenshots/journal.png)

![Language in the settings](docs/screenshots/language.png)

## Install

You need a Windows 10 or 11 computer (64-bit) that stays on at home. There is no ready-made download yet: you build the
executable from the source, which takes a few minutes.

1. Install the build tools (once). In PowerShell:

   ```powershell
   winget install Rustlang.Rustup
   winget install Microsoft.VisualStudio.2022.BuildTools --override "--add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --passive"
   ```

   Open a new terminal afterwards so that `cargo` is found.

2. Build:

   ```powershell
   git clone https://github.com/botoscope/home-file-server.git
   cd home-file-server
   cargo build --release
   ```

   The result is `target\release\fserver.exe` (about 6 MB, nothing else is needed).

3. Put the executable into the folder where it will live, and install the service:

   ```powershell
   mkdir C:\fserver
   copy target\release\fserver.exe C:\fserver\
   C:\fserver\fserver.exe install
   ```

   Windows asks for administrator rights (UAC): answer Yes. The service starts now and with every boot, before anybody
   signs in to Windows. Two firewall rules are added for private networks only: TCP 80 and 7777 for the page, UDP 5353
   for the name.

4. Open `http://localhost` on that computer. The first-run page asks for the administrator's super-password and the
   storage folder (for example `D:\home-files`). Then add people in Settings and tell each their PIN.

5. From any other device on the same Wi-Fi open `http://f.local`. If it does not open, see
   [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md): the usual causes are a Windows network marked "Public", a phone
   that is not really on the same network, and a browser that turns the address into a search or into `https://`.

To update: build again, stop the service (`sc stop fserver` in an administrator terminal), replace `fserver.exe`, start
it (`sc start fserver`). Settings, people and descriptions are kept in `fserver.db` next to the executable.

To remove: `fserver.exe uninstall` removes the service and the firewall rules. Your files and the database stay.

**Using an AI coding agent to install it?** Point it at [docs/INSTALL-WITH-AN-AI-AGENT.md](docs/INSTALL-WITH-AN-AI-AGENT.md):
it has the steps, the checks after each step and the points where a human has to click.

## Commands

```
fserver install     register the Windows service (autostart, restart on failure) and the firewall rules
fserver uninstall   remove the service and the firewall rules
fserver run         run in the console for debugging (Ctrl+C stops it)
```

The service is registered for the executable where it lies. To move it later: `uninstall`, move the folder, `install`.

The server listens on port 80. If something else already uses port 80, it takes 7777 and writes that to the log; the
address is then `http://f.local:7777`.

## Private folders and names on disk

![Properties of a folder](docs/screenshots/private-props.png)

- A person can make private a folder they created on the page; the administrator can make any folder private (and then
  it is the administrator's). The owner or the administrator can open it again.
- Everything inside a private folder is covered: listing, download, direct links, upload, new folders, rename, move,
  delete, descriptions. Other people get "not found", also for `backups`, `BACKUPS` or the short alias `BACKUP~1`:
  a path is brought to its true spelling on disk before it is checked.
- A folder that holds somebody else's private folder cannot be deleted, moved or renamed by other people.
- A program with a key works for the administrator, so it sees private folders too. That is what makes
  `Backups` a good private folder for project backups.
- Privacy lives in the server, not on the disk: anybody who can open the storage folder in Windows Explorer sees
  everything.
- Names: what goes through the page or a key is stored under a Latin name; the name people typed is kept in the
  database and shown everywhere on the page (lists, breadcrumbs, the player, the name of a downloaded file). Addresses
  and paths use the Latin names. A plain ASCII name is stored as it is. A folder keeps its name on disk for good;
  a file is renamed on disk when people rename it, because its extension decides how it opens.
- Files put into the storage folder with Explorer keep whatever names they have and are shown as they are. The server
  never renames them: other programs, shortcuts and playlists may point at them.

## How the server keeps track of the storage

Searching and telling how much a folder holds would mean walking the disk every time. Instead the server keeps an
index in its database: every file and folder with its size and time, and for every folder the size and the number of
files of everything below it.

- **One pass when a storage is connected.** The first time (and when the administrator chooses another storage
  folder) the server reads the whole storage once, at background priority so that other programs and the disk are not
  held up. Until it is done, folders show a dash instead of a size and the search says that not everything is found
  yet. An interrupted pass starts again at the next start.
- **After that it only listens.** Windows tells the server in which folder something was added, removed, renamed or
  changed, whoever did it (the page, a program with a key, Explorer, any other program), and the server reads that one
  folder again. The folders above get the difference; nothing else is touched. A folder that some program changes all
  the time is read again less and less often, up to once in 30 seconds.
- **At a start of the server** every folder it knows is asked for its time of change, one question per folder with no
  look at the files, and only folders that changed while the server was off are read again.
- **There is no periodic scan.** While nothing changes the server does not read the disk at all.
- A change made through the page or a key shows in the very next listing and search. A change made in Explorer shows
  within about a second; the page refreshes an open folder every 10 seconds.

**How a name is compared.** Next to every name the index keeps its key: the name in plain Latin letters with the
usual differences between spellings taken away (`y`, `i` and `j` are one letter, so are `kh` and `h`, `ts` and
`c`, `shch` and `sch`; a doubled letter is one; "ё" is "е"; accents are dropped). A query gets the same key, and a name
fits when it has the words of the query letter for letter or key for key. A query is also read as if it had been typed
on the other keyboard layout (English, Russian, Ukrainian). The rules are those of Russian and Ukrainian written in
Latin letters; they do not translate ("music" does not find "музыка") and do not forgive typing mistakes.

Measured on the author's computer (a hard disk, 100,000 small files in 1,050 folders): the first pass takes 12 seconds
when the computer is idle and about nine times longer while an antivirus scan keeps the disk busy, which is the
intended giving way; a search takes 0.07 to 0.6 seconds (the longest for a word that 66,000 names have); a restart asks all the folders in well under a second; the
server process makes no disk request at all in ten idle seconds; the database grows by about 20 MB.

Limits to know about: hidden and system files and folders are left out, as on the page; links and junctions are not
followed; a file whose contents changed while the server was off, in a folder where nothing was added or removed, is
measured again when somebody opens that folder; if more changes happen at once than Windows can report, the folders
concerned are put right when they are opened or at the next start (the log says so).

## How a person looks at a folder

Three things about the list are a matter of taste, so they are kept apart from the files themselves.

- **The own order** of a folder and **the "Subfolders" switch** are kept in the database of the server, one record per
  person and folder, so they are the same on the computer and on the phone. Nothing on disk changes and nobody else
  sees them. A click on a column header leaves the own order and sorts the usual way; the arrangement is kept and
  comes back with its switch. A file that came into the folder later stands at the end until it is dragged to its
  place. A renamed file keeps its place; a renamed or moved folder keeps its order, a deleted one loses it.
- **The tree at the side** and the subfolders in the list are read from the index of the storage (below), not from the
  disk, so opening a level costs nothing. Private folders of other people are not in them. A list shows at most 2,000
  subfolders as a tree; when a folder has more, the deepest are left out and a note says so.
- **Pages.** In Settings the administrator sets how many files and folders one page holds (10 to 1000, 100 at first)
  and whether subfolders are shown as a tree where a person has not chosen. Sorting and the own order go over the
  whole folder, not over one page; "select all" ticks the page in front of you, and the ticks do not follow to
  another page. To carry a row to another page, hold it over the page button for a moment: the page turns.

Measured on the author's computer (a storage of 105,000 files): the server lists a folder of 5,000 files in 0.1 second
and its first page of 100 is on the screen in 0.2 second; turning a page takes 0.06 second; with 1,000 on a page the
same folder opens in 1.2 seconds. A level of the tree at the side is answered in 3 to 5 milliseconds, and a main page
with 1,000 subfolders shown as a tree is on the screen in half a second.

## Backups from Claude Code (or another agent)

![Keys in the settings](docs/screenshots/keys.png)

1. Sign in as the administrator, open Settings, section "Keys for Claude Code", press "Make a key". Choose "Read and
   create" or "Read only".
2. The key is shown once. Press "Download the key file": you get `home-server-key.txt`, one line that `curl` can use as
   a header. Put it where your agent can read it, for example `~/.claude/home-server-key.txt`.
3. Send a project:

   ```
   node tools/backup.mjs "C:\projects\my-site"
   ```

   The script zips the folder (leaving out `node_modules`, `target`, `.venv` and the like), stores it on the server in
   `Backups/my-site/`, compares the SHA-256 of what arrived with the local file and prints where it is. It needs Node 18
   or newer and 7-Zip, Windows `tar` or `zip`. Options are listed at the top of [`tools/backup.mjs`](tools/backup.mjs).

To make "back this project up to the home server" a one-sentence request, give your agent the skill in
[`docs/claude-code-skill/SKILL.md`](docs/claude-code-skill/SKILL.md) (for Claude Code: copy that file and
`tools/backup.mjs` into `~/.claude/skills/home-server-backup/`).

A program can also talk to the server directly. `GET http://f.local/api/agent/help` returns the instructions as plain
text (no key needed). In short, with the header `Authorization: Bearer <key>`:

| Request | What it does |
|---|---|
| `GET /api/agent/whoami` | what the key may do |
| `GET /api/agent/list?path=<folder>` | files and folders of one folder; a folder comes with the size and the number of files of everything in it |
| `GET /api/agent/search?q=<words>` | find files and folders by name over the whole storage, also when the name is written in the other alphabet (`&path=<folder>` narrows it, `&limit=` up to 500) |
| `POST /api/agent/mkdir` `{"path":"A/B"}` | create a folder with missing parents |
| `PUT /api/agent/upload?folder=..&name=..` | store a file (the body is the file, any size); answers with size and SHA-256 |
| `GET /api/agent/download?path=<file>` | fetch a file (HTTP Range works) |
| `POST /api/agent/describe` `{"path":..,"title":..,"description":..}` | set title and description |

There is no request to delete, rename or move, and a key does not open the people, the settings or the journal.
"Destroy" next to a key on the settings page cuts the program off at once.

## Mailbox: an agent on the internet, nothing opened at home

A program inside the home network uses a key (above). An agent that lives on a server on the internet cannot reach the
home server, and should not. For that case there is the **mailbox**: a small separate service for a Linux server you
trust, in the folder [`mailbox/`](mailbox/README.md).

- The agent leaves letters (`list`, `get`, `mkdir`, `describe`) and files in the mailbox.
- The home server takes them, does the work and leaves the answers. Files the agent sends land in the folder
  `Default` unless it names another one, and are erased from the mailbox once they are stored at home.
- Both sides make only outgoing requests. No port is forwarded and nothing at home listens for the internet.
- The agent can read and, if you allow it, create. It can never delete, rename or move. What it stores is marked
  "Administrator through <name of the agent>" on the page and in the journal.

The home server reaches the mailbox in one of two ways, chosen in the settings:

| Way | What the mailbox needs | How fast a letter is taken |
|---|---|---|
| **At an address** (HTTP or HTTPS) | an address of its own, usually a path of a site behind HTTPS | at the next visit: every few seconds, 10 by default |
| **Through SSH** | nothing but the SSH access the server already has; the mailbox stays on the loopback address | at once: the home server keeps one connection open and waits on it |

Through SSH the home server signs in on the server with a **key file** or with a **password**. For the key file you
either type the path to the private key on the computer where the home server runs, or press **Choose a file…** and
pick the key on the computer you are sitting at; its passphrase, if it has one, goes into the field below. The key of
the server is remembered at the first connection and checked at every later one.

It is off by default. To use it: build and start the service on the server
([mailbox/README.md](mailbox/README.md)), then on the home server open **Settings → Mailbox for an agent**, choose
the way, fill in its fields and the key of the home server, say what the agent may do, tick **Use the mailbox** and
press **Check the connection**. The protocol the agent follows is in [mailbox/PROTOCOL.md](mailbox/PROTOCOL.md); the
service serves the same text to the agent at `/help`. A ready prompt that teaches an agent to use the mailbox is in
[mailbox/AGENT-PROMPT.md](mailbox/AGENT-PROMPT.md).

![Mailbox in the settings, through SSH](docs/screenshots/mailbox-ssh.png)

![Mailbox in the settings, at an address](docs/screenshots/mailbox.png)

## Security, in plain words

- The server is for a trusted home network. Traffic is plain HTTP: someone who can listen to your Wi-Fi can read it,
  including PINs and keys. Do not forward its port on the router, do not put it on a public or shared network.
- The firewall rules are made for networks Windows calls "Private" and only for this executable.
- PINs and the super-password are stored as Argon2id hashes, session cookies and program keys as SHA-256. Five wrong
  PINs from one device pause sign-in from that device for a minute.
- The service runs as LocalSystem, which is why network drives do not work as a storage folder: use a local disk.
- A path can never leave the storage folder; the checks are covered by tests.
- The mailbox, when you switch it on, is the only thing that talks to the internet: outgoing HTTPS requests to the
  one address you entered, or one outgoing SSH connection to the one server you entered. Its key, and the SSH
  password or the passphrase of the key file if you entered one, are kept encrypted for this computer (Windows DPAPI)
  and are never shown again. A key file given by its path is not copied: the server reads it from that path, so keep
  the file readable only by you and by the system. A key file chosen on the page is copied into the database of the
  server, encrypted the same way, and is never given back; it travels there over the plain HTTP of the home network,
  so choose it from a computer you trust on a network you trust. The server that runs the mailbox sees the files that
  pass through it, so use one you trust.
- Through SSH the server is recognised by its key: a server that suddenly shows another key is refused until you
  press "Forget it" in the settings. The SSH account is used for one thing only, a forwarded connection to the
  mailbox; give it an account that can do nothing else ([mailbox/README.md](mailbox/README.md#no-address-at-all-through-ssh)).

## What it deliberately does not do

No HTTPS, no way in from the internet (the mailbox above only goes out), no folder sync, no client apps, no thumbnails, no sharing links for outsiders, no search inside files (names and titles only).
Also not there (yet): a recycle bin (delete is final), download of a whole folder in one go, resuming an
interrupted upload, changing the super-password on the page (deleting `fserver.db` returns the server to the first-run
page; files stay, people, descriptions, folder names and private marks are lost).

## Files

Next to `fserver.exe`:

| File | Purpose |
|---|---|
| `fserver.db` | SQLite database: settings, people, sessions, titles and descriptions, names of folders, private marks, listening places, keys, journal, the index of the storage |
| `fserver.log` | Log (rotated to `fserver.log.old` at 5 MB) |

The storage folder holds only your files. Uploads in progress are written as `.~fsup-*.part` and renamed when complete.
Back up the storage folder and `fserver.db` like any other important data: this server is not a backup of itself.

## Development

```
set FSERVER_BIND=127.0.0.1
set FSERVER_MDNS=0
fserver run
```

`FSERVER_BIND` keeps the server on the loopback address (no firewall prompt), `FSERVER_MDNS=0` switches the name
announcement off. Both exist for development only. The page (`web\`) is compiled into the executable; there are no
third-party CSS or JavaScript libraries.

Every text of the page is in one file per language: [`web/strings.en.js`](web/strings.en.js) is the original, the
other `web/strings.<code>.js` files are its translations. To add a language, translate that file, add it to the list
in [`src/assets.rs`](src/assets.rs) and to `LANGS` in [`web/app.js`](web/app.js), and run
`node tests/strings-check.mjs`. The chosen language is kept in a cookie of the browser, so two people at one server can
each read it in their own. The console messages and the log are in English.

Tests:

- `cargo test`: unit tests (path checks, ranges, mDNS answers, private folders, Latin names, journal clean-up).
- `tests/e2e.sh <base-url> <storage-dir>`: about 390 API checks against a freshly started, not yet configured server
  (needs `bash`, `curl`, `node`).
- `tests/index.mjs <fserver.exe> <empty folder>`: the index of the storage. A folder that was full before the server
  came, files added, removed and renamed behind its back, a restart, another storage folder, and a count of the disk
  requests of the server process while nothing happens.
- `tests/browser-upload.mjs`, `tests/browser-drop.mjs`, `tests/browser-player.mjs`, `tests/browser-keys.mjs`,
  `tests/browser-private.mjs`, `tests/browser-search.mjs`, `tests/browser-sort.mjs`, `tests/browser-view.mjs`: the
  page in headless Chrome (uploads of any size, a dropped folder tree, the player and selection, the keys for
  programs, names and private folders, the search box and the folder totals, sorting and the search in the other
  alphabet, the tree of folders, a person's own order dragged with a mouse, a finger and the keyboard, pages of a
  long folder; on a computer and on a phone in every language).
- `tests/strings-check.mjs`: every language has the same texts as the English file.
- `tests/mailbox.mjs <fserver.exe> <fserver-mailbox.exe> <empty folder>`: starts the mailbox service and a fresh
  server on the loopback address and plays the agent: letters, files both ways, refusals, read-only rights, restarts.
- `tests/mailbox-ssh.mjs <fserver.exe> <linux fserver-mailbox> <empty folder>`: the same through SSH, against an SSH
  server in Docker ([`tests/ssh-stand`](tests/ssh-stand)): a key file, a key with a passphrase, an RSA key, a key
  chosen on the page and kept by the server, a password, an account limited to the mailbox, the refusals, a restarted server, a changed server key.
  `tests/browser-mailbox.mjs` and `tests/browser-mailbox-ssh.mjs` check the settings section in headless Chrome.
- `tests/mdns-query.mjs <name>`: asks for a `.local` name the way an Android phone does.
- `tests/service-check.ps1`: checks of the installed service that need administrator rights.

Tested on Windows 10 Home 22H2 as the server, with Chrome on Windows and on an Android 14 phone as clients. Not tested
by the author: iPhone and iPad, Windows 11, Android older than 12.

| Path | Contents |
|---|---|
| `src/main.rs` | Command line |
| `src/server.rs` | Start-up, port selection, routes, shutdown |
| `src/service.rs` | Windows service, install/uninstall, firewall rules |
| `src/api.rs` | JSON API of the page: sign-in, setup, file operations, admin pages |
| `src/access.rs` | Private folders, true spelling of paths, Latin names of folders and files |
| `src/agent.rs` | Keys for programs and the requests under `/api/agent/` |
| `src/mailbox.rs` | The visits to the mailbox: settings, the key in DPAPI, letters turned into requests of the program API |
| `src/tunnel.rs` | The SSH way to the mailbox: sign-in with a key file or a password, the remembered key of the server, the forwarded port |
| `mailbox/` | The mailbox service for Linux servers: its own Cargo package, protocol, installer, prompt for the agent |
| `src/files.rs` | Path checks, listing, streamed upload, download with ranges |
| `src/auth.rs` | Hashing, sessions, permission flags, signed direct links |
| `src/db.rs` | SQLite schema and queries |
| `src/mdns.rs` | The `.local` name: announcement and direct answers for phones |
| `src/types.rs` | File kinds, MIME types, content sniffing |
| `web/` | The page: `strings.<code>.js` (every text, one file per language), `icons.js`, `app.js`, `app.css`, `index.html` |
| `tools/backup.mjs` | Backup of a folder to the server with a key |

## License

MIT, Copyright (c) 2026 Rostislav Sofronov (realmag777). Do what you like with it.
