#!/bin/sh
# Test stand: an SSH server with one user ("box") and the mailbox service,
# which listens inside the container. The test copies the mailbox binary to
# /fserver-mailbox before the first start and passes STAND_PASSWORD (the
# password of the user) and STAND_PASSPHRASE (for the protected key).
set -e

# Host keys: made at the first start, and again after the test removes them.
ssh-keygen -A >/dev/null

# PerSourcePenalties is off because the test signs in wrongly many times in
# a row on purpose: the server must not answer that by refusing the address
# for a while.
cat > /etc/ssh/sshd_config <<'EOF'
Port 22
PermitRootLogin no
PubkeyAuthentication yes
PasswordAuthentication yes
AllowTcpForwarding yes
PerSourcePenalties no
AuthorizedKeysFile .ssh/authorized_keys
EOF

if [ ! -d /keys ]; then
    echo "box:$STAND_PASSWORD" | chpasswd 2>/dev/null
    mkdir /keys
    ssh-keygen -q -t ed25519 -N '' -C plain -f /keys/id_plain
    ssh-keygen -q -t ed25519 -N "$STAND_PASSPHRASE" -C locked -f /keys/id_locked
    ssh-keygen -q -t rsa -b 3072 -N '' -C rsa -f /keys/id_rsa
    # A good key the server does not know.
    ssh-keygen -q -t ed25519 -N '' -C stranger -f /keys/id_stranger
    mkdir -p /home/box/.ssh
    cat /keys/id_plain.pub /keys/id_locked.pub /keys/id_rsa.pub > /home/box/.ssh/authorized_keys
    chown -R box:box /home/box/.ssh
    chmod 700 /home/box/.ssh
    chmod 600 /home/box/.ssh/authorized_keys

    # A second user set up the way the README of the mailbox recommends: no
    # shell, no password, and a key that may only be used to reach the
    # mailbox.
    adduser -D -s /sbin/nologin tunnel
    sed -i 's/^tunnel:!/tunnel:*/' /etc/shadow
    ssh-keygen -q -t ed25519 -N '' -C tunnel -f /keys/id_tunnel
    mkdir -p /home/tunnel/.ssh
    echo "restrict,port-forwarding,permitopen=\"127.0.0.1:8787\" $(cat /keys/id_tunnel.pub)" > /home/tunnel/.ssh/authorized_keys
    chown -R tunnel:tunnel /home/tunnel/.ssh
    chmod 700 /home/tunnel/.ssh
    chmod 600 /home/tunnel/.ssh/authorized_keys
fi

if [ ! -f /box/config.json ]; then
    /fserver-mailbox init --dir /box --listen 0.0.0.0:8787 > /box-keys.txt
fi
/fserver-mailbox run --dir /box &

exec /usr/sbin/sshd -D -e
