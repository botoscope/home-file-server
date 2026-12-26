# fserver-mailbox

A small service for Linux servers that lets an AI agent on the internet work with a
[home file server](../README.md) **while nothing at home is opened to the outside**.

```
 agent  ──letters, files──▶  fserver-mailbox  ◀──comes by every few seconds──  home file server
(anywhere)                  (a server you trust)                               (behind your router)
```

- The agent leaves **letters** (commands) and files in the mailbox.
- The home file server comes by on its own, takes them, does the work at home and leaves the answers.
- Both sides only make *outgoing* requests to the mailbox. No port forwarding, no tunnel, no dynamic DNS,
  nothing listening at home for the internet.

It is one program without a database: letters are small JSON files, files are plain files, everything in one data
folder. A restart loses nothing.

## When to use it

- An agent that lives on a server (a publishing agent, a bot, a scheduled job) has to put files on the home server or
  read files from it.
- You want that without exposing the home network: no opened ports, no VPN for the agent.
- You have a server you trust, reachable over HTTPS, where a small service can run.

When **not** to use it:

- The program runs inside the home network. It can talk to the home server directly with a
  [program key](../README.md#backups-from-claude-code); that is faster and simpler.
- You need to delete, rename or move things remotely. The mailbox cannot do that by design.
- You need speed. Every request waits until the home server comes by (10 seconds by default), and files travel twice.

## What the agent can do

| command | what happens at home |
|---|---|
| `ping` | nothing; proves the home server is alive |
| `list` | lists one folder |
| `get` | sends one file to the mailbox for the agent to fetch |
| `mkdir` | creates a folder |
| `describe` | sets the title and description of a file or folder |
| send a file | the file is stored in the folder `Default` (or the folder named), then erased from the mailbox |

There is no command to delete, rename or move, and the owner can switch the agent to read only. Everything the agent
stores is marked on the page and in the journal as done by the administrator *through* the agent.

The complete protocol is in [PROTOCOL.md](PROTOCOL.md). The running service serves the same text at `/help`, so an
agent needs only the address and its key: it reads the rest itself.

## Build

You need Rust (stable). On the server, or on any Linux machine:

```sh
git clone https://github.com/botoscope/home-file-server.git
cd home-file-server/mailbox
cargo build --release
# result: target/release/fserver-mailbox
```

A static binary that runs on any x86-64 Linux, built in Docker without installing Rust:

```sh
docker run --rm -v "$PWD":/src -w /src rust:1-alpine \
  sh -c "apk add --no-cache musl-dev && cargo build --release"
```

It also builds and runs on Windows and macOS, which is handy for trying it out.

## Install

The quick way, as root on the server:

```sh
sh install.sh target/release/fserver-mailbox
```

[install.sh](install.sh) creates the user `fserver-mailbox`, puts the program into `/opt/fserver-mailbox`, creates the
keys, writes a systemd unit and starts the service on `127.0.0.1:8787`. Read it first: it is short.

By hand it is three steps:

```sh
# 1. Create the data folder and the two keys. The keys are shown ONCE.
fserver-mailbox init --dir /opt/fserver-mailbox/data

# 2. Run it (under systemd, see install.sh for a unit).
fserver-mailbox run --dir /opt/fserver-mailbox/data

# 3. Put HTTPS in front (below).
```

`init` prints two keys:

- the **key for the agent** (`fma_…`): give it to the agent together with the address;
- the **key for the home server** (`fmh_…`): enter it on the settings page of the home file server.

Only SHA-256 hashes of the keys are kept on the server. A lost key cannot be read back: make a new one with
`fserver-mailbox new-key agent` or `new-key home` and restart the service.

## HTTPS in front

The service speaks plain HTTP and listens on the loopback address. Put the web server you already have in front of it,
so the keys and the files travel encrypted.

nginx, as a path of an existing site:

```nginx
location /mailbox/ {
    proxy_pass http://127.0.0.1:8787/;      # the trailing slash strips /mailbox
    proxy_set_header Host $host;
    client_max_body_size 2100m;             # a little above max_file_mb
    proxy_request_buffering off;            # pass uploads through, do not spool them
    proxy_buffering off;                    # same for downloads
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;
}
```

Caddy, as a site of its own:

```
mailbox.example.com {
    reverse_proxy 127.0.0.1:8787
}
```

When the mailbox lives under a path, tell it its public address so that `/help` shows the right one:
`fserver-mailbox init --public-url https://example.com/mailbox`, or set `public_url` in `config.json` later.

If the agent runs on the same server it can use `http://127.0.0.1:8787` directly.

## Connect the home file server

On the home file server (version 1.1.0 or newer): **Settings → Mailbox for an agent**.

1. Address of the mailbox: `https://example.com/mailbox`.
2. Key of the home server: the `fmh_…` key.
3. How often to come by (10 seconds by default, from 1 to 3600).
4. Name of the agent (shown in marks as "Administrator through …") and what it may do: read only, or read and create.
5. Tick **Use the mailbox**, save, press **Check the connection**.

The mailbox is off until you do this. The key is kept encrypted for that computer (Windows DPAPI) and is never shown
again.

## Give it to the agent

The agent needs two things: the address and its key. A prompt that works is in [AGENT-PROMPT.md](AGENT-PROMPT.md).
Try it yourself first:

```sh
KEY=fma_...            # the key for the agent
BASE=https://example.com/mailbox

curl -s -H "Authorization: Bearer $KEY" $BASE/v1/status
curl -s -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
     -d '{"command": "list", "path": "Default"}' $BASE/v1/letters
# take "id" from the answer
curl -s -H "Authorization: Bearer $KEY" "$BASE/v1/letters/<id>?wait=25"
# send a file to the folder Default at home
curl -s -H "Authorization: Bearer $KEY" -T report.pdf "$BASE/v1/files?name=report.pdf"
```

## Settings

`config.json` in the data folder; restart the service after a change.

| field | default | meaning |
|---|---|---|
| `listen` | `127.0.0.1:8787` | address to listen on |
| `public_url` | empty | the address the agent and the home server use; shown in `/help` |
| `max_file_mb` | 2048 | largest single file |
| `max_total_mb` | 10240 | all files kept at the same time |
| `keep_hours` | 24 | how long a letter waits for the home server, and how long answers and fetched files are kept |
| `agent_key_sha256`, `home_key_sha256` | made by `init` | hashes of the keys |

The data folder is set with `--dir` or the environment variable `MAILBOX_DIR`.

## Security

- Two keys with separate rights: the agent key cannot take letters or read files meant for the home server, and the
  home key cannot post letters. Wrong keys are answered slowly.
- The home server does only the commands it knows. A letter with an unknown command or an extra field is refused by
  the mailbox and never reaches home.
- The mailbox server sees the files that pass through it. Use a server you trust. A file for the home server is erased
  as soon as it is stored at home; a file for the agent is erased when the agent deletes its letter, or after
  `keep_hours`.
- Whoever holds the agent key can read everything a program key can read on the home server, private folders
  included, and can create files if you allowed it. It can never delete, rename or move. If the key leaks: switch the
  mailbox off on the settings page (it stops at once), then make new keys.
- Whoever holds the home key can only pretend to be the home server towards the mailbox; it gives no access to the
  home network.
- Keep the service on the loopback address behind HTTPS. Over plain HTTP the keys travel unprotected.

## Files

| path | what |
|---|---|
| `src/main.rs` | the whole service |
| `PROTOCOL.md` | the protocol, also served at `/help` |
| `AGENT-PROMPT.md` | a prompt that teaches an agent to use the mailbox |
| `install.sh` | installer for a Linux server with systemd |
| `../src/mailbox.rs` | the other side: the part of the home file server that comes by |
| `../tests/mailbox.mjs` | end-to-end check of both programs together |

Licence: MIT, see [../LICENSE](../LICENSE).
