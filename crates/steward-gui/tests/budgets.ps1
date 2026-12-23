<#
.SYNOPSIS
Checks the window's performance budgets on Windows (docs/TESTING.md). Not run by cargo test.

.DESCRIPTION
Builds nothing: run `cargo build --release -p steward-gui` first. Opens the release window six times on the
second display, asking for no focus: five times for the time from process start to window, once
untouched for 35 s for its idle CPU and memory. Works on a copy of -Database with an empty
settings file that turns notifications off, scans nothing and sends nothing. It shows windows,
so run it only when nobody else uses the computer, and reserve the computer if other work runs
on it. Exits with 1 when a budget is exceeded or the window does not close with code 0.
Windows PowerShell 5.1.

.PARAMETER Database
A database with scans, best one a check filled. The file itself is never opened.

.PARAMETER Repositories
A repositories.json to copy beside the settings file, whose readings the database has: the window reads
their findings at every start.

.PARAMETER Display
Display index passed to --display (1 is the second display on the development PC).
#>
param([Parameter(Mandatory)] [string]$Database, [string]$Repositories, [int]$Display = 1)

$ErrorActionPreference = 'Stop'
$startMs = 1500; $idlePercent = 2.0; $memoryMiB = 100
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$Element = [System.Windows.Automation.AutomationElement]
$gui = Join-Path $PSScriptRoot '..\..\..\target\release\steward-gui.exe'
$work = Join-Path ([IO.Path]::GetTempPath()) "steward-budgets-$PID"
New-Item -ItemType Directory $work | Out-Null
$script:failed = $false

function Test-Budget([string]$what, [double]$value, [double]$budget, [string]$unit) {
    $over = $value -gt $budget
    if ($over) { $script:failed = $true }
    '{0} {1}: {2} {4}, budget {3} {4}' -f $(if ($over) { 'FAIL' } else { 'ok  ' }), $what, $value, $budget, $unit
}

function Start-Window {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    # -NoNewWindow: see ui-automation.ps1.
    $process = Start-Process $gui -NoNewWindow -PassThru -ArgumentList '--display', $Display, '--no-activate', '--db', "`"$work\steward.db`"", '--config', "`"$work\config.json`""
    $null = $process.Handle   # keeps ExitCode readable
    $mine = New-Object System.Windows.Automation.PropertyCondition($Element::ProcessIdProperty, $process.Id)
    $window = $null
    while (-not $window) {
        if ($clock.Elapsed.TotalSeconds -gt 30) { Stop-Process -Id $process.Id -Force; throw 'no window within 30 s' }
        Start-Sleep -Milliseconds 10
        $window = $Element::RootElement.FindFirst([System.Windows.Automation.TreeScope]::Children, $mine)
    }
    [pscustomobject]@{ Process = $process; Window = $window; Ms = [int]$clock.ElapsedMilliseconds }
}

function Stop-Window($it) {
    $it.Window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
    if (-not $it.Process.WaitForExit(10000)) { Stop-Process -Id $it.Process.Id -Force; throw 'the window did not close' }
    if ($it.Process.ExitCode -ne 0) { throw "exit code $($it.Process.ExitCode)" }
}

try {
    Copy-Item $Database "$work\steward.db"
    if ($Repositories) { Copy-Item $Repositories "$work\repositories.json" }
    [IO.File]::WriteAllText("$work\config.json", '{ "notifications": { "enabled": false } }')

    $starts = foreach ($i in 1..5) { $it = Start-Window; Start-Sleep -Milliseconds 1500; Stop-Window $it; $it.Ms }
    "window after $($starts -join ', ') ms"
    Test-Budget 'start, median of 5' ($starts | Sort-Object)[2] $startMs 'ms'

    $it = Start-Window
    Start-Sleep -Seconds 5   # the first read of the database is over
    $before = $it.Process.TotalProcessorTime
    Start-Sleep -Seconds 30
    $it.Process.Refresh()
    $cpu = ($it.Process.TotalProcessorTime - $before).TotalMilliseconds
    $memory = $it.Process.WorkingSet64 / 1MB
    Stop-Window $it
    Test-Budget 'idle for 30 s' ([math]::Round($cpu / 300, 2)) $idlePercent '% of one core'
    Test-Budget 'working set' ([math]::Round($memory, 1)) $memoryMiB 'MiB'
} finally {
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
if ($script:failed) { exit 1 }
