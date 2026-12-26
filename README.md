# fserver

A home file server for Windows 10. One executable with the web interface
inside; it runs as a Windows service and is used from a browser on the home
network (`http://f.local`). It is not meant to be exposed to the internet.

## What it does

- Serves one folder on the computer (the storage folder). Folders in the
  interface are real folders, files are plain files. Anything put there with
  Explorer shows up by itself.
- Sign-in by a single field: each person has a PIN, and the PIN tells who it
  is. One admin with a separate super-password manages users and settings.
- Rights are a set of flags (upload, create folders, rename, move, delete,
  edit metadata). The interface offers two presets: read only and full access.
- Upload with a button or drag and drop, several files at once, with progress
  and speed. Files are written to disk as a stream, so size does not matter.
- Photos open on the page, video plays with seeking (HTTP Range), text and PDF
  open in a new tab. A video has a direct link for an external player.
- A folder that holds audio files (one or two other files do not matter) gets
  a player above the list: play, seek bar with time, previous and next, and it
  goes on to the next file by itself. The file and the second where a person
  stopped are kept on the server per person, so listening continues from the
  same place on any device.
- Select all with the checkbox in the list header, a range with Shift + click.
- A broken upload says why: the server refused the file (with the reason),
  the browser could not read it, or the connection was lost. The server log
  has a line for every upload that did not finish.
- Title and description for files and folders, kept across rename and move.
- Action journal for the admin (upload, delete, rename, move, new folder).
- Announces itself over mDNS as `f.local` (the name is a setting).

## Commands

```
fserver install     register the Windows service (autostart, restart on failure) and firewall rules
fserver uninstall   remove the service and the firewall rules
fserver run         run in the console for debugging (Ctrl+C stops it)
```

`install` and `uninstall` ask for administrator rights (UAC) by themselves.
The service is registered for the executable where it lies, so put
`fserver.exe` into its permanent folder first. To move it later: `uninstall`,
move the folder, `install`.

The server listens on port 80. If the port is busy it takes 7777 and writes
that to the log.

## Files

Next to `fserver.exe`:

| File | Purpose |
|---|---|
| `fserver.db` | SQLite database: settings, users, sessions, metadata, journal |
| `fserver.log` | Log (rotated to `fserver.log.old` at 5 MB) |

The storage folder is chosen on the first-run page and can be changed in the
settings. It holds only the user's files. Uploads in progress are written as
`.~fsup-*.part` and renamed when complete.

Metadata is keyed by the path relative to the storage folder. PINs and the
super-password are stored as Argon2id hashes, session tokens as SHA-256.

## Build

Rust (stable, `x86_64-pc-windows-msvc`) and Visual Studio Build Tools with the
C++ workload.

```
cargo build --release
```

The result is `target\release\fserver.exe`. The frontend (`web\`) is compiled
into the executable.

## Development

```
set FSERVER_BIND=127.0.0.1
set FSERVER_MDNS=0
fserver run
```

`FSERVER_BIND` keeps the server on the loopback address (no firewall prompt),
`FSERVER_MDNS=0` switches the mDNS announcement off. Both exist for
development only.

Tests:

- `cargo test`: unit tests (path checks, ranges).
- `tests/e2e.sh <base-url> <storage-dir>`: API test against a freshly started,
  not yet configured server (needs `bash`, `curl`, `node`).
- `tests/browser-upload.mjs`: uploads real files of any size through the page
  in headless Chrome and takes screenshots of the progress panel.
- `tests/browser-player.mjs`: the audio player, the listening place per person
  and the selection tools in headless Chrome (sound muted).
- `tests/service-check.ps1`: service checks that need administrator rights
  (configuration, restart, restart after a crash).

## Layout

| Path | Contents |
|---|---|
| `src/main.rs` | Command line |
| `src/server.rs` | Start-up, port selection, routes, shutdown |
| `src/service.rs` | Windows service, install/uninstall, firewall rules |
| `src/api.rs` | JSON API: sign-in, setup, file operations, admin pages |
| `src/files.rs` | Path checks, listing, streamed upload, download with ranges |
| `src/auth.rs` | Hashing, sessions, permission flags, signed direct links |
| `src/db.rs` | SQLite schema and queries |
| `src/types.rs` | File kinds, MIME types, content sniffing |
| `src/mdns.rs` | mDNS announcement |
| `web/strings.js` | Every text of the interface |
| `web/icons.js` | Icon set (inline SVG) |
| `web/app.js`, `web/app.css`, `web/index.html` | The interface |

## License

MIT, Copyright (c) 2026 Rostislav Sofronov (realmag777).
