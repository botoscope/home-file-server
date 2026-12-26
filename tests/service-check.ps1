# Checks of the installed Windows service that need administrator rights.
# Start it elevated; it writes everything to a log file and then waits for
# one-word commands in a command file, so the rest of a test session can be
# driven from a normal (not elevated) shell with a single UAC prompt.
#
#   powershell -ExecutionPolicy Bypass -File tests\service-check.ps1 `
#       -Dist D:\path\dist -Build D:\path\target\release -Log D:\path\service.log -Command D:\path\command.txt
#
# Commands (write the word into the command file):
#   restart  restart the service
#   kill     kill the service process to see the automatic restart
#   update   stop, copy a fresh fserver.exe from -Build into -Dist, start
#   reset      stop, delete the database and the log (back to first run), start
#   uninstall  run "fserver uninstall" and show what is left
#   install    run "fserver install" again
#   network private | network public   change the category of the connected network
#   quit       leave

param(
    [Parameter(Mandatory = $true)][string]$Dist,
    [Parameter(Mandatory = $true)][string]$Build,
    [Parameter(Mandatory = $true)][string]$Log,
    [Parameter(Mandatory = $true)][string]$Command,
    [int]$WaitMinutes = 90
)

$ErrorActionPreference = 'Continue'
$Service = 'fserver'
# fserver prints UTF-8; without this its Russian messages reach the log garbled.
[Console]::OutputEncoding = [Text.Encoding]::UTF8

function Say([string]$Text) {
    "$(Get-Date -Format 'HH:mm:ss') $Text" | Out-File -FilePath $Log -Append -Encoding utf8
}

function Port {
    $line = Get-Content (Join-Path $Dist 'fserver.log') -ErrorAction SilentlyContinue |
        Where-Object { $_ -match 'listening on [^ ]+:(\d+)$' } | Select-Object -Last 1
    if ($line -match ':(\d+)$') { return [int]$Matches[1] }
    return 80
}

function State {
    try {
        $r = Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 "http://127.0.0.1:$(Port)/api/state"
        return "HTTP $($r.StatusCode) $($r.Content)"
    } catch {
        return "HTTP FAIL: $($_.Exception.Message)"
    }
}

function Wait-Running([int]$Seconds) {
    for ($i = 0; $i -lt $Seconds * 2; $i++) {
        if ((Get-Service $Service -ErrorAction SilentlyContinue).Status -eq 'Running') { return $true }
        Start-Sleep -Milliseconds 500
    }
    return $false
}

function Report([string]$Title) {
    $svc = Get-CimInstance Win32_Service -Filter "Name='$Service'"
    Say "$Title -> status $($svc.State), pid $($svc.ProcessId), start mode $($svc.StartMode), account $($svc.StartName)"
    Say "  $(State)"
}

Say '=== service configuration'
Say ((sc.exe qc $Service) -join "`n")
Say ((sc.exe qfailure $Service) -join "`n")
Say '=== firewall rules'
Say ((netsh advfirewall firewall show rule name='FServer HTTP') -join "`n")
Say ((netsh advfirewall firewall show rule name='FServer mDNS') -join "`n")
Report '=== after install'

$deadline = (Get-Date).AddMinutes($WaitMinutes)
Say '=== waiting for commands'
while ((Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 500
    if (-not (Test-Path $Command)) { continue }
    $word = (Get-Content $Command -Raw).Trim()
    Remove-Item $Command -Force
    switch ($word) {
        { $_ -in 'network private', 'network public' } {
            # Changes how Windows treats the connected network; the firewall
            # rules of fserver apply to private networks only.
            $category = if ($word -eq 'network private') { 'Private' } else { 'Public' }
            Get-NetConnectionProfile | Where-Object { $_.IPv4Connectivity -ne 'Disconnected' } |
                Set-NetConnectionProfile -NetworkCategory $category
            Say "=== network category -> $((Get-NetConnectionProfile | ForEach-Object { "$($_.Name): $($_.NetworkCategory)" }) -join ', ')"
        }
        'restart' {
            Restart-Service $Service
            [void](Wait-Running 20)
            Start-Sleep -Seconds 2
            Report '=== restart'
        }
        'kill' {
            $old = (Get-CimInstance Win32_Service -Filter "Name='$Service'").ProcessId
            Stop-Process -Id $old -Force
            Say "=== killed process $old, waiting for Windows to restart the service"
            $start = Get-Date
            Start-Sleep -Seconds 2
            $back = Wait-Running 40
            Start-Sleep -Seconds 2
            Report "=== after kill (back: $back, $([int]((Get-Date) - $start).TotalSeconds) s)"
        }
        'update' {
            Stop-Service $Service
            Start-Sleep -Seconds 1
            Copy-Item (Join-Path $Build 'fserver.exe') (Join-Path $Dist 'fserver.exe') -Force
            Start-Service $Service
            [void](Wait-Running 20)
            Start-Sleep -Seconds 2
            Report '=== update'
        }
        'reset' {
            Stop-Service $Service
            Start-Sleep -Seconds 1
            Get-ChildItem $Dist -Filter 'fserver.db*' | Remove-Item -Force
            Remove-Item (Join-Path $Dist 'fserver.log') -Force -ErrorAction SilentlyContinue
            Start-Service $Service
            [void](Wait-Running 20)
            Start-Sleep -Seconds 2
            Report '=== reset to first run'
        }
        'uninstall' {
            Say ((& (Join-Path $Dist 'fserver.exe') uninstall) -join "`n")
            Say "=== uninstall -> service present: $([bool](Get-Service $Service -ErrorAction SilentlyContinue))"
            Say ((netsh advfirewall firewall show rule name='FServer HTTP') -join "`n")
        }
        'install' {
            Say ((& (Join-Path $Dist 'fserver.exe') install) -join "`n")
            [void](Wait-Running 20)
            Start-Sleep -Seconds 2
            Report '=== install'
        }
        'quit' {
            Say '=== quit'
            exit 0
        }
        default { Say "unknown command: $word" }
    }
    Say "done: $word"
}
Say '=== timed out'
