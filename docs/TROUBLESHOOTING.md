# Troubleshooting

Most problems are one of two kinds: the device cannot **reach** the server at all, or it cannot **find it by name**
(`f.local`) while the address with numbers works. The first test below tells which one you have.

If you are stuck, paste this page and the output of the commands in "What to collect" into your AI assistant: every
case here says what the cause is and how to prove it.

## First test: name or network?

On the server computer open Settings on the page (as the administrator): section "Name on the network" lists the addresses, for
example `http://192.168.1.20`. Or run `ipconfig` and take the IPv4 address of the Wi-Fi or Ethernet adapter.

On the phone type the whole address **with `http://` in front**: `http://192.168.1.20/`

| Result | Meaning | Go to |
|---|---|---|
| The number opens, `http://f.local/` does not | the network is fine, the name is not found | [The name does not open](#the-name-flocal-does-not-open-the-number-does) |
| Neither opens | the phone cannot reach the computer | [Nothing opens](#nothing-opens-from-the-phone-or-another-computer) |
| It opens on the server computer only | Windows firewall or network type | [Nothing opens](#nothing-opens-from-the-phone-or-another-computer), case 1 |
| A search page or an HTTPS error appears | the browser changed the address | [The browser changes the address](#the-browser-changes-the-address) |

## Nothing opens from the phone or another computer

1. **Windows calls your network "Public".** The firewall rules of fserver are made for "Private" networks only, on
   purpose. On a public network the page opens on the server computer and nowhere else. Check in PowerShell:

   ```powershell
   Get-NetConnectionProfile | Select-Object Name, InterfaceAlias, NetworkCategory
   ```

   If it says `Public` for your home network, change it (administrator PowerShell), or in Windows Settings, Network,
   properties of the connection, choose "Private":

   ```powershell
   Set-NetConnectionProfile -InterfaceAlias "Wi-Fi" -NetworkCategory Private
   ```

2. **The phone is not on the same network.** It is on mobile data, on the router's guest network, or on a second
   router or extender that makes its own network. Compare the addresses: the phone's address (Wi-Fi details) and the
   computer's must start with the same three numbers, for example `192.168.1.`. Guest networks and "AP isolation" /
   "client isolation" in the router settings stop devices from seeing each other: use the main network or switch the
   isolation off.

3. **A VPN is on,** on the phone or on the server computer. A VPN usually sends everything away from the home network.
   Switch it off for the test, or allow local network access in the VPN app.

4. **The service is not running or took another port.** On the server computer:

   ```powershell
   sc query fserver
   Get-Content C:\fserver\fserver.log -Tail 20
   ```

   The log says `listening on 0.0.0.0:80`. If it says port 7777 (port 80 was taken by another program, often IIS,
   Skype or a development web server), the address is `http://f.local:7777`.

5. **The firewall rules are missing** (a security program removed them, or the executable was moved after install):

   ```powershell
   netsh advfirewall firewall show rule name="FServer HTTP"
   netsh advfirewall firewall show rule name="FServer mDNS"
   ```

   If they are not there, run `fserver.exe uninstall` and `fserver.exe install` again from the folder where the
   executable lives. A third-party firewall or antivirus suite has its own list: allow `fserver.exe` there.

6. **The computer sleeps.** A sleeping computer answers nobody. Set "Sleep: never" in the Windows power settings for a
   computer that is a server.

## The name `f.local` does not open, the number does

Names that end in `.local` are found by asking the whole local network "who is f.local?" (mDNS). There is no central
list, so several things can get in the way.

1. **An old Android.** Android resolves `.local` names in browsers from version 12 on. On Android 11 and older the name
   never works: use the number.

2. **How phones ask, and why fserver answers twice.** Computers ask the question from port 5353 and listen for answers
   sent to the whole group. Android asks from a random port and expects the answer to come back to that port only
   (a "one-shot" query, RFC 6762 section 6.7). Many mDNS libraries answer only to the group, and the phone never hears
   it. fserver has its own small responder for these questions (`src/mdns.rs`). You can test it from any computer with
   Node:

   ```
   node tests/mdns-query.mjs f.local
   ```

   It asks the way a phone does and prints the address it got, or `NO ANSWER`.

3. **The router does not pass multicast** between Wi-Fi and cable, or between the 2.4 GHz and 5 GHz parts, or through
   an extender. Look in the router settings for "multicast", "IGMP snooping", "mDNS" or "Bonjour" and allow it. A test:
   connect the phone and the server to the same router and the same band.

4. **Another device has the same name.** Two servers both called `f` fight over the name. Change the name in Settings
   ("Name on the network") on one of them.

5. **Another program on the server holds UDP port 5353 for itself only.** fserver shares the port, most programs do
   too (Chrome, Bonjour, Windows itself). Check who is there:

   ```powershell
   netstat -ano -p UDP | findstr :5353
   ```

6. **iPhone and iPad.** Safari finds `.local` names with Bonjour. Other browsers on iOS (Chrome, Firefox) need the
   permission Settings, Privacy and Security, Local Network for that browser. The author has not tested an iPhone.

7. **Linux** needs Avahi with `nss-mdns`, or `systemd-resolved` with mDNS enabled, to resolve `.local` names.

If the name stays unreliable, use the number and make it permanent: in the router, reserve the address for the server
computer (DHCP reservation), then add the page to the phone's home screen or bookmarks. Some routers also let you give
a device a local name of your own.

## The browser changes the address

- Typing `f.local` without `http://` makes Chrome on a phone search the web for it. Type `http://f.local/` once (the
  slash at the end helps), then bookmark it or add it to the home screen.
- "Always use secure connections" / HTTPS-first mode tries `https://f.local`, which does not exist: this server has no
  HTTPS. Choose "Continue to site" on the warning, or type the address with `http://`. A saved bookmark with `https://`
  has to be edited.
- A browser's "secure DNS" or a phone's "Private DNS" does not affect `.local` names, but an ad-blocking DNS app that
  works as a local VPN can: switch it off for the test.

## Uploads

- **"Error 0x800700AA: The requested resource is in use" when choosing a file from a phone connected by a USB cable.**
  That is Windows, not the server: a phone on a cable is not a disk, Windows first copies the file from the phone to a
  temporary place, and that copy failed (the phone was busy with the file, or the folder was open in Explorer).
  Unplug and plug the phone again and choose the file without opening the folder in Explorer first, or simply open
  the server's page on the phone itself and upload from there over Wi-Fi.
- **The upload stops with a reason on the page.** The page tells three cases apart: the server refused the file (the
  reason is shown: no rights, the folder is gone, the disk is full, a bad name), the browser could not read the file
  any more (it was moved, changed or the device went away), or the connection was lost. `fserver.log` has a line for
  each upload that did not finish, with the number of bytes that arrived.
- **A big upload from a phone breaks when the screen turns off.** Phones cut the network of a browser in the
  background. Keep the page open and the screen on until it finishes.

## The tree of folders, the own order, pages

- **A folder is in the list but not in the tree at the side (or not under its folder with "Subfolders" on).** The tree
  is read from the index of the storage. Right after a storage was connected the index is still being filled (folders
  show a dash instead of a size); the tree is complete when that is done. A folder made with Explorer shows in the tree
  when the page next asks: when you open a folder or within 10 seconds.
- **Somebody else sees the folder in another order.** That is how it is meant: the own order and the "Subfolders" switch
  belong to one person. There is no order "for everybody"; by default a folder is sorted by name.
- **The order I made is gone.** A click on a column header (Name, Size, Modified) leaves the own order and sorts the
  usual way. Switch "My order" on again: the arrangement is kept.
- **A folder shows only a part of its files.** A long folder comes in pages; the page buttons are above and below the
  list. The administrator sets the size of a page in Settings, "List of files" (10 to 1000).
- **A row cannot be dragged to another page.** Hold it over the page button for a moment and the page turns under it;
  or put the handle in focus and use the arrow keys, which carry the row over the edge of a page.
- **A row let go beside the list did not move.** A row dropped over the tree at the side or outside the list stays
  where it was; Escape gives a drag up too.
- **"There are too many subfolders here".** A list shows at most 2,000 subfolders as a tree; the deepest are left out.
  Open a folder further down, or use the tree at the side, which opens level by level and has no such limit.

## Search and folder sizes

- **Folders show a dash instead of a size, and the search says the storage is still being read.** The server is
  reading the storage for the first time (or after the storage folder was changed). `fserver.log` has
  `index: taking in the storage ...` at the start and `index: the storage is taken in: N files in M folders ...` at the
  end. A big disk takes a while, because the reading gives way to every other program on purpose.
- **A file put there with Explorer is not found or not counted.** Files and folders with the "hidden" or "system"
  attribute are left out everywhere, and links to other folders are not followed. Otherwise open the folder on the
  page: the server reads a folder again when it sees that the list differs from what it had written down.
- **`index: changes in ... cannot be listened to` in the log.** Windows refused to report changes for that folder
  (some network drives do). Everything still works, but files put there outside the page are noticed only when their
  folder is opened on the page or at the next start of the server.
- **`index: too many changes at once` in the log.** A program changed more files in one go than Windows could report.
  Nothing is lost on disk; the folders concerned are put right when they are opened or at the next start.
- **The search finds a file by its Latin name and by the name on the page, but not by a word from inside it.** The
  search looks at names and titles only.
- **A name written in the other alphabet is not found.** The search knows the usual ways of writing Russian and
  Ukrainian in Latin letters ("smysl" or "smisl" for "смысл", "borsch" or "borshch" for "борщ") and a query typed
  with the wrong keyboard layout. It does not translate ("music" will not find "музыка") and does not forgive a
  wrong letter.
- **`index: the search keys are written anew` in the log after an update.** The new version compares names by other
  rules and has written them down again, once, from what the index already knew. The disk was not read for it.

## Sign-in

- **"Too many attempts".** Five wrong PINs from one device pause sign-in from that device for a minute. Wait.
- **Forgot the super-password.** It cannot be changed on the page. Stop the service, delete `fserver.db` next to the
  executable, start the service: the first-run page comes back. Files stay; people, descriptions and the journal are
  lost.

## Programs with a key (Claude Code)

- **401 on every request:** the key is wrong or was destroyed on the settings page. Make a new one.
- **403 "forbidden":** the key was made as read only.
- **`bad_path` or `bad_name` with non-English names:** Windows shells damage such text in `curl` arguments. Use
  `tools/backup.mjs` (it encodes names itself) or percent-encode the name.
- **The script cannot find `f.local`:** set the environment variable `HOME_SERVER_URL` to the address with numbers.

## Mailbox for an agent

The status line of the section **Settings → Mailbox for an agent** says what is wrong.

- **"The mailbox does not answer at this address."** Open `<address>/help` in a browser on the same computer: it must
  show the text of the protocol. If it does not, the service is not running on the server
  (`systemctl status fserver-mailbox`), the reverse proxy does not pass the path on, or the address has a typo. If the
  browser shows it and the server still cannot connect, a firewall or antivirus on the computer blocks outgoing
  requests of `fserver.exe`.
- **"The mailbox refused the key."** The settings need the key of the *home server* (it starts with `fmh_`), not the
  key of the agent (`fma_`). After `fserver-mailbox new-key home` the service must be restarted, and the new key
  entered here.
- **"This address answers, but not like a mailbox."** The address points at another site or at a wrong path. With a
  proxy path like `/mailbox/` the address is `https://example.com/mailbox`.
- **The agent gets 403 at the address of the mailbox.** The web server of the host lets only one Docker network in
  ([an agent in a container](../mailbox/README.md#the-agent-runs-in-a-docker-container-on-the-same-server)) and the
  request came from somewhere else: from the host itself, from a container on another network, or the agent used
  another address than the one in `server_name`. Compare `docker network inspect <network>` with the `allow` line.
- **Connected, but the agent gets no answers.** Ask the mailbox from the agent's side:
  `curl -H "Authorization: Bearer <agent key>" <address>/v1/status`. `home_online` must be `true`. Letters in the
  state `failed` say why in `error.message`; `forbidden` means the agent is set to "Read only" in the settings.
- **Large files fail.** The reverse proxy has its own limits: for nginx see `client_max_body_size` and the timeouts
  in [mailbox/README.md](../mailbox/README.md). The mailbox itself takes files up to `max_file_mb` (2 GB by default).

Through SSH:

- **"The server does not answer over SSH."** Check the address and the port from the same computer:
  `ssh -p <port> <user>@<address>` in a terminal must at least ask for a key or a password. A server that was given
  several wrong passwords or keys in a row may refuse the address for some minutes (OpenSSH does this by itself,
  `fail2ban` for longer): wait, or look at the log of the SSH server.
- **"The server did not let this user in."** With a key file: the public half of that key must be in
  `~/.ssh/authorized_keys` of that user on the server. With a password: the server must allow passwords at all
  (`PasswordAuthentication yes`), many allow keys only. After this message the home server tries again only every
  five minutes, not to get its address banned; saving the settings or a passed **Check the connection** makes it try
  at once.
- **"There is no key file at this path, or the server may not read it."** The path is looked up on the computer where
  the home server runs, not on the computer with the browser. The service runs as LocalSystem: a file on a network
  drive, or one only your own account may read, is out of its reach. A file inside your own profile
  (`C:\Users\<you>\.ssh\...`) normally works. If the path is a problem, press **Choose a file…** next to it and pick
  the key in the browser: the server then keeps its own encrypted copy and needs no path.
- **"This file is too big to be a key."** A file chosen with the button may be 32 KB at most; a private key is a few
  kilobytes of text. Another file was picked.
- **"The key file is protected by a passphrase."** Enter the passphrase in the field below the path. If it is entered
  and the message stays, it is wrong.
- **"This file is not a private SSH key."** The private key is the file *without* `.pub`, in the format `ssh-keygen`
  writes.
- **"The server shows another key than before."** The key of the server changed since the first connection. If you
  reinstalled the server or its SSH keys, press **Forget it** next to the remembered key. If you did not, do not:
  something between the two computers answers in place of the server.
- **"Signed in, but the mailbox on that server does not answer."** The mailbox service is not running
  (`systemctl status fserver-mailbox`), listens somewhere else than the field "Mailbox on that server" says
  (`127.0.0.1:8787` unless you changed it), or the SSH account is not allowed to forward connections there
  (`AllowTcpForwarding`, `permitopen` in `authorized_keys`).
- `curl -H "Authorization: Bearer <agent key>" <address>/v1/status` on the server shows `home_instant: true` while the
  home server is connected through SSH and waiting for letters.
- The log of the home server (`fserver.log` next to the program) has a line for every letter:
  `mailbox: letter <id> (<command>) done` or `refused: <code>`. The key is never written there.

## What to collect before asking for help

On the server computer, in PowerShell:

```powershell
sc query fserver
Get-Content C:\fserver\fserver.log -Tail 40
Get-NetConnectionProfile | Select-Object Name, InterfaceAlias, NetworkCategory
ipconfig | findstr IPv4
netsh advfirewall firewall show rule name="FServer HTTP"
netsh advfirewall firewall show rule name="FServer mDNS"
netstat -ano -p UDP | findstr :5353
```

From another computer on the same network:

```powershell
ping f.local
Resolve-DnsName f.local
curl.exe -s http://f.local/api/state
curl.exe -s http://<address with numbers>/api/state
```

And from the phone: its model and Android or iOS version, its Wi-Fi address, the exact text typed into the address bar
and what the browser showed. The answer `{"lock":null,"setup":true,"user":null}` from `/api/state` means the server
is reachable and everything else is a matter of the name or the browser.
