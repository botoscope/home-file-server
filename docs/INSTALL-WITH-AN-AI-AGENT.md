# Installing with an AI coding agent

This page is written for an AI coding agent (Claude Code or similar) that a person asked: "set up this home file
server on my computer". Follow the steps in order, run the check after each step, and stop where it says that a human
has to act. Everything happens on the Windows computer that will be the server.

## Rules

- Never type or invent the person's passwords. The administrator's super-password and the PINs are entered by the
  person on the first-run page and in Settings.
- Never click the Windows administrator prompt (UAC) for them. Say that a prompt will appear and wait.
- Do not forward ports on the router and do not suggest it: this server has no HTTPS and is for the home network only.
- Do not change the Windows network type (Public / Private) without asking: explain what it does and let the person
  decide.

## 1. Check what is there

```powershell
[System.Environment]::OSVersion.Version      # Windows 10 or 11, 64-bit
cargo --version                               # Rust; if missing, step 2
git --version
Get-NetConnectionProfile | Select-Object Name, InterfaceAlias, NetworkCategory
netstat -ano -p TCP | findstr ":80 "          # who uses port 80 (nothing = good)
```

Tell the person what you found. If the network is `Public`, say so now: the firewall rules of the server are made for
`Private` networks, so other devices will not reach it until the home network is set to Private (step 6).

If something already listens on port 80, the server will use port 7777 instead; the address becomes
`http://f.local:7777`.

## 2. Build tools (skip what is installed)

```powershell
winget install Rustlang.Rustup
winget install Microsoft.VisualStudio.2022.BuildTools --override "--add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --passive"
```

The second one downloads several GB and may show its own administrator prompt. Open a new terminal afterwards.

Check: `cargo --version` and `rustc --version` print versions.

## 3. Build

```powershell
git clone https://github.com/botoscope/home-file-server.git
cd home-file-server
cargo build --release
cargo test --release
```

Check: `target\release\fserver.exe` exists and the tests pass.

## 4. Install the service

Ask where the program should live (default `C:\fserver`) and where the files will be kept (for example
`D:\home-files`, on a local disk with enough room; network drives do not work, because the service runs as LocalSystem).

```powershell
New-Item -ItemType Directory -Force C:\fserver | Out-Null
Copy-Item target\release\fserver.exe C:\fserver\
C:\fserver\fserver.exe install
```

**A human has to act here:** Windows shows the administrator prompt. Tell the person to press Yes.

Check:

```powershell
sc query fserver                                   # STATE: RUNNING
Get-Content C:\fserver\fserver.log -Tail 5         # "listening on 0.0.0.0:80" (or :7777)
(Invoke-WebRequest -UseBasicParsing http://localhost/api/state).Content   # {"lock":null,"setup":false,"user":null}
```

## 5. First run

**A human has to act here.** Ask the person to open `http://localhost` (add `:7777` if the log says so), choose the
super-password and enter the storage folder. Then, in Settings, they add the people of the household and give each a
PIN. You do not need to know any of these.

Check: `http://localhost/api/state` now says `"setup":true`.

## 6. Other devices

From another computer on the same network:

```powershell
Resolve-DnsName f.local
curl.exe -s http://f.local/api/state
```

Ask the person to open `http://f.local/` on their phone (with `http://` in front).

If it does not work, go through [TROUBLESHOOTING.md](TROUBLESHOOTING.md) from the top; the first test there tells a
name problem from a network problem. The most common fix is the network type:

```powershell
Set-NetConnectionProfile -InterfaceAlias "Wi-Fi" -NetworkCategory Private   # administrator PowerShell, with the person's OK
```

## 7. Optional: backups by the agent

If the person wants you to store backups on the server:

1. **A human has to act here.** They sign in as the administrator, open Settings, "Keys for Claude Code", make a key
   with "Read and create" and download the key file.
2. They put `home-server-key.txt` into `~/.claude/` (or tell you where it is). Never print its content.
3. Copy `docs/claude-code-skill/SKILL.md` and `tools/backup.mjs` into `~/.claude/skills/home-server-backup/`.
4. Try it on a small folder: `node ~/.claude/skills/home-server-backup/backup.mjs <folder>`. It prints `STORED` and the
   path, or `NOT STORED:` and the reason.

## 8. Tell the person

- The address: `http://f.local` (and the address with numbers as a fallback, from Settings).
- Where the program, the database (`C:\fserver\fserver.db`) and the files are, and that both the storage folder and the
  database should be part of their backups.
- How to update (build, `sc stop fserver`, replace the exe, `sc start fserver`) and how to remove
  (`fserver.exe uninstall`).
- What it does not do: no HTTPS, no access from the internet, delete is final.
