#!/bin/sh
# Installs fserver-mailbox on a Linux server with systemd. Run as root:
#
#   sh install.sh <path to the built fserver-mailbox> [listen address] [public address]
#
#   sh install.sh target/release/fserver-mailbox
#   sh install.sh ./fserver-mailbox 127.0.0.1:8787 https://example.com/mailbox
#
# What it does:
#   - creates the system user "fserver-mailbox" (no shell, no password);
#   - puts the program into /opt/fserver-mailbox and its data into /opt/fserver-mailbox/data;
#   - creates the two keys on the first run. They are shown once, on the terminal.
#     With KEYS_FILE=/root/somewhere they are written to that file (readable by root only) instead;
#   - writes /etc/systemd/system/fserver-mailbox.service and starts the service.
#
# Running it again replaces the program and restarts the service; keys, letters and settings stay.
# It opens no port to the outside: the service listens on the loopback address, see README.md for HTTPS.
set -eu

BIN=${1:?usage: sh install.sh <path to fserver-mailbox> [listen address] [public address]}
LISTEN=${2:-127.0.0.1:8787}
PUBLIC=${3:-}
DIR=/opt/fserver-mailbox
USER_NAME=fserver-mailbox
UNIT=/etc/systemd/system/fserver-mailbox.service

[ "$(id -u)" = 0 ] || { echo "run this as root" >&2; exit 1; }
[ -f "$BIN" ] || { echo "no such file: $BIN" >&2; exit 1; }

if ! id "$USER_NAME" >/dev/null 2>&1; then
    useradd --system --home-dir "$DIR" --shell /usr/sbin/nologin "$USER_NAME"
fi

install -d -m 0755 "$DIR"
install -d -m 0700 -o "$USER_NAME" -g "$USER_NAME" "$DIR/data"
# Stop before replacing the program: a running file cannot be overwritten in place.
systemctl stop fserver-mailbox 2>/dev/null || true
install -m 0755 "$BIN" "$DIR/fserver-mailbox"

if [ ! -f "$DIR/data/config.json" ]; then
    set -- init --dir "$DIR/data" --listen "$LISTEN"
    [ -n "$PUBLIC" ] && set -- "$@" --public-url "$PUBLIC"
    if [ -n "${KEYS_FILE:-}" ]; then
        ( umask 077; runuser -u "$USER_NAME" -- "$DIR/fserver-mailbox" "$@" > "$KEYS_FILE" )
        echo "The two keys are in $KEYS_FILE (root only). Hand them over and delete that file."
    else
        runuser -u "$USER_NAME" -- "$DIR/fserver-mailbox" "$@"
    fi
fi

cat > "$UNIT" <<EOF
[Unit]
Description=fserver-mailbox: mailbox between an agent and a home file server
After=network.target

[Service]
User=$USER_NAME
Group=$USER_NAME
ExecStart=$DIR/fserver-mailbox run --dir $DIR/data
Restart=on-failure
RestartSec=3
NoNewPrivileges=true
PrivateTmp=true
PrivateDevices=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=$DIR/data
ProtectKernelTunables=true
ProtectControlGroups=true
RestrictAddressFamilies=AF_INET AF_INET6
LockPersonality=true
MemoryMax=256M

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable --now fserver-mailbox
sleep 1
systemctl --no-pager --lines=5 status fserver-mailbox || true
echo
echo "Installed. The service listens on $(sed -n 's/.*"listen": *"\([^"]*\)".*/\1/p' "$DIR/data/config.json")."
echo "Check on the server: curl -s http://127.0.0.1:${LISTEN##*:}/help | head -5"
