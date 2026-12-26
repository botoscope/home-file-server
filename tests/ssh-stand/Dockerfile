# A test stand for tests/mailbox-ssh.mjs: an SSH server and the mailbox
# service in one container. Never use it as a real installation.
FROM alpine:3
RUN apk add --no-cache openssh-server openssh-keygen && adduser -D box
COPY start.sh /start.sh
CMD ["sh", "/start.sh"]
