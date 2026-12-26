# fserver-mailbox

A small service for Linux servers that lets an AI agent on the internet work with a
[home file server](../README.md) **while nothing at home is opened to the outside**.

```
 agent  ──letters, files──▶  fserver-mailbox  ◀──comes for them by itself──  home file server
(anywhere)                  (a server you trust)                             (behind your router)
```

- The agent leaves **letters** (commands) and files in the mailbox.
- The home file server comes by on its own, takes them, does the work at home and leaves the answers.
- Both sides only make *outgoing* connections. No port forwarding on the router, no dynamic DNS, nothing listening
  at home for the internet.
- The home file server reaches the mailbox either at an address ([HTTPS in front](#https-in-front)), visiting every
  few seconds, or [through SSH](#no-address-at-all-through-ssh), where the mailbox needs no address at all and a
  letter is taken the moment it arrives.

It is one program without a database: letters are small JSON files, files are plain files, everything in one data
folder. A restart loses nothing.

## When to use it

- An agent that lives on a server (a publishing agent, a bot, a scheduled job) has to put files on the home server or
  read files from it.
- You want that without exposing the home network: no opened ports, no VPN for the agent.
- You have a server you trust where a small service can run, reachable over HTTPS or just over SSH.

When **not** to use it:

- The program runs inside the home network. It can talk to the home server directly with a
  [program key](../README.md#backups-from-claude-code); that is faster and simpler.
- You need to delete, rename or move things remotely. The mailbox cannot do that by design.
- You need speed. Files travel twice, and at an address every request waits until the home server comes by
  (10 seconds by default). Through SSH a letter is taken at once: a `ping` is answered in about a third of a second.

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

### The agent runs in a Docker container on the same server

Inside a container `127.0.0.1` is the container itself, so the address above does not work there. Give the container
a door of its own in the web server of the host: a block that answers at the address of the server, and only to the
Docker network of the agent. Nothing is opened to the internet and no domain is needed.

Find the network of the agent (the name is the one `docker network ls` shows for its container):

```sh
docker network inspect my-agent-net --format '{{range .IPAM.Config}}{{.Subnet}}{{end}}'    # for example 172.18.0.0/16
```

nginx, as a file of its own (for example `/etc/nginx/sites-available/fserver-mailbox-agent`, linked into
`sites-enabled`):

```nginx
server {
    listen 80;
    server_name 203.0.113.10;               # the address of the server, exactly as the agent will use it

    allow 172.18.0.0/16;                    # the Docker network of the agent, nothing else
    deny all;

    location /mailbox/ {
        proxy_pass http://127.0.0.1:8787/;      # the trailing slash strips /mailbox
        proxy_set_header Host $host;
        client_max_body_size 2100m;
        proxy_request_buffering off;
        proxy_buffering off;
        proxy_read_timeout 300s;
        proxy_send_timeout 300s;
    }

    location / {
        return 404;
    }
}
```

Then `nginx -t`, reload nginx, and tell the mailbox its address: `"public_url": "http://203.0.113.10/mailbox"` in
`config.json`, restart the service. The agent uses `http://203.0.113.10/mailbox`.

- Plain HTTP is fine here: the request goes from the container to its own host and never leaves the server.
- Everybody else gets `403` at `/mailbox/`, the server itself included. So test it from inside the container
  (`docker exec <container> curl -s -o /dev/null -w '%{http_code}' http://203.0.113.10/mailbox/help` must print
  `200`), not from the host: a request the host sends to its own address does not come from the Docker network.
- If the server has a firewall, the Docker network must be allowed to reach port 80 of the server.
- The home file server is not touched by this: it keeps coming through SSH or to the HTTPS address.

## No address at all: through SSH

The home file server (version 1.2.0 or newer) can reach the mailbox through the SSH access the server already has.
Nothing is added to the web server and no address is published: the mailbox keeps listening on `127.0.0.1:8787`, the
home server signs in over SSH and has that one port forwarded to itself. On that steady connection it keeps a request
waiting at the mailbox, so a letter is taken the moment the agent posts it.

Any SSH account of the server works, with a key file or with a password. Better is an account that can do nothing but
this. On Debian or Ubuntu, as root:

```sh
# 1. On the computer of the home file server (Windows has ssh-keygen too): a key pair without a passphrase.
#    The private key stays there; the line in the .pub file goes to the server.
ssh-keygen -t ed25519 -N "" -C home-file-server -f C:\Keys\fserver_mailbox

# 2. On the server: a user without a shell and without a password.
useradd --system --create-home --shell /usr/sbin/nologin fserver-tunnel
install -d -m 700 -o fserver-tunnel -g fserver-tunnel /home/fserver-tunnel/.ssh

# 3. Its only key, allowed to do one thing: open a connection to the mailbox.
echo 'restrict,port-forwarding,permitopen="127.0.0.1:8787" ssh-ed25519 AAAA...the line from the .pub file' \
    > /home/fserver-tunnel/.ssh/authorized_keys
chown fserver-tunnel:fserver-tunnel /home/fserver-tunnel/.ssh/authorized_keys
chmod 600 /home/fserver-tunnel/.ssh/authorized_keys
```

With that key nobody gets a terminal, a file transfer or any other port of the server. The SSH server must allow
forwarding for this user (`AllowTcpForwarding`, on by default in OpenSSH; some distributions switch it off).

The agent still needs its own way to the mailbox. On the same server that is `http://127.0.0.1:8787`, or, for an
agent in a Docker container, [a door for its network only](#the-agent-runs-in-a-docker-container-on-the-same-server);
from another machine it is an address behind HTTPS as above. The two ways work side by side: the agent at the
address, the home server through SSH.

## Connect the home file server

On the home file server: **Settings → Mailbox for an agent**. Choose **How to reach the mailbox**.

At an address:

1. Address of the mailbox: `https://example.com/mailbox`.
2. How often to come by (10 seconds by default, from 1 to 3600).

Through SSH:

1. Server address and SSH port (22 unless the server uses another one), user name.
2. Sign in with a key file: type the path to the private key *on the computer where the home file server runs*, for
   example `C:\Keys\fserver_mailbox`, or press **Choose a file…** and pick the key on the computer with the browser
   (home file server 1.2.1 or newer); add its passphrase if it has one. Or sign in with a password.
3. Mailbox on that server: `127.0.0.1:8787` unless you changed `listen`.

For both:

1. Key of the home server: the `fmh_…` key.
2. Name of the agent (shown in marks as "Administrator through …") and what it may do: read only, or read and create.
3. Tick **Use the mailbox**, save, press **Check the connection**.

The mailbox is off until you do this. The key of the home server, the SSH password and the passphrase are kept
encrypted for that computer (Windows DPAPI) and are never shown again. A key file given by its path is not copied
anywhere: it is read from its path at every connection, so it has to stay there. A key file chosen with the button is
copied into the database of the home file server, encrypted the same way; the file you chose is not needed afterwards.

At the first SSH connection the home file server remembers the key of the server and shows its fingerprint in the
settings; compare it once with `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub` on the server. A server that later
shows another key is refused until you press **Forget it**.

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
- Keep the service on the loopback address, behind HTTPS or reached through SSH. Over plain HTTP the keys travel
  unprotected.
- An SSH account given to the home file server is an account on your server. With a key restricted as shown above it
  opens one port and nothing else; with an ordinary account, whoever takes over the home computer gets that account.
  A password is the weaker choice: prefer a key, and if the server takes passwords at all, make it a long one.

## Files

| path | what |
|---|---|
| `src/main.rs` | the whole service |
| `PROTOCOL.md` | the protocol, also served at `/help` |
| `AGENT-PROMPT.md` | a prompt that teaches an agent to use the mailbox |
| `install.sh` | installer for a Linux server with systemd |
| `../src/mailbox.rs` | the other side: the part of the home file server that comes by |
| `../src/tunnel.rs` | its SSH way to the mailbox |
| `../tests/mailbox.mjs` | end-to-end check of both programs together |
| `../tests/mailbox-ssh.mjs` | the same through SSH, against an SSH server in Docker |

Licence: MIT, see [../LICENSE](../LICENSE).
