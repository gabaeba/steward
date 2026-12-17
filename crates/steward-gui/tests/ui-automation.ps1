<#
.SYNOPSIS
Manual UI Automation check of steward-gui on Windows (docs/TESTING.md). Not run by cargo test.

.DESCRIPTION
Builds nothing: run `cargo build --release -p steward-cli -p steward-gui` first. The script
creates a temporary database and settings file, fills the database with one real scan from
the release `steward` CLI (offline and read-only, host only; WSL distros are listed, never
started), starts the release `steward-gui` on the second display without taking focus,
lists every control that has an Invoke, Toggle, SelectionItem or Value pattern, selects each
section and environment and checks the view followed, marks a finding as expected and
unmarks it, switches the theme, searches, closes the window and checks the exit code.
Exits with 1 on any failure. Windows PowerShell 5.1.

.PARAMETER NoScan
Skip the CLI scan and check the empty state instead.

.PARAMETER Display
Display index passed to --display (1 is the second display on the owner's PC).
#>
param(
    [switch]$NoScan,
    [int]$Display = 1
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes

$repo = Resolve-Path (Join-Path $PSScriptRoot '..\..\..')
$gui = Join-Path $repo 'target\release\steward-gui.exe'
$cli = Join-Path $repo 'target\release\steward.exe'
foreach ($exe in $gui, $cli) {
    if (-not (Test-Path $exe)) { throw "$exe not found; run cargo build --release -p steward-cli -p steward-gui" }
}

$A = [System.Windows.Automation.AutomationElement]
$Scope = [System.Windows.Automation.TreeScope]
$script:failures = 0
function Write-Fail([string]$text) { $script:failures++; Write-Host "FAIL $text" }
function Write-Pass([string]$text) { Write-Host "ok   $text" }

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("steward-uia-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $tmp | Out-Null
$db = Join-Path $tmp 'steward.db'
$config = Join-Path $tmp 'config.json'
$proc = $null

try {
    if (-not $NoScan) {
        Write-Output "Scanning into $db ..."
        & $cli --db $db --config $config scan | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "steward scan exited with $LASTEXITCODE" }
    }

    $started = Get-Date
    $proc = Start-Process -FilePath $gui -PassThru -ArgumentList @(
        '--display', "$Display", '--no-activate', '--db', "`"$db`"", '--config', "`"$config`"")
    $win = $null
    $byPid = New-Object System.Windows.Automation.PropertyCondition($A::ProcessIdProperty, $proc.Id)
    while (-not $win -and ((Get-Date) - $started).TotalSeconds -lt 30) {
        Start-Sleep -Milliseconds 200
        $win = $A::RootElement.FindFirst($Scope::Children, $byPid)
    }
    if (-not $win) { throw 'the steward window did not appear within 30 s' }
    Write-Output ("Window '{0}' after {1:n1} s at {2}" -f $win.Current.Name, ((Get-Date) - $started).TotalSeconds, $win.Current.BoundingRectangle)
    if ($win.Current.Name -ne 'steward') { Write-Fail "window title is '$($win.Current.Name)'" }
    Start-Sleep -Seconds 2  # first data load

    function Find-Named([string]$name) {
        $c = New-Object System.Windows.Automation.PropertyCondition($A::NameProperty, $name)
        $win.FindFirst($Scope::Descendants, $c)
    }
    function Get-Pattern($e, $pattern) {
        $o = $null
        if ($e.TryGetCurrentPattern($pattern, [ref]$o)) { $o } else { $null }
    }
    # Activates a control by name through whichever pattern it has.
    function Invoke-Named([string]$name) {
        $e = Find-Named $name
        if (-not $e) { Write-Fail "no control named '$name'"; return $false }
        $sel = Get-Pattern $e ([System.Windows.Automation.SelectionItemPattern]::Pattern)
        $inv = Get-Pattern $e ([System.Windows.Automation.InvokePattern]::Pattern)
        $tog = Get-Pattern $e ([System.Windows.Automation.TogglePattern]::Pattern)
        if ($sel) { $sel.Select() } elseif ($inv) { $inv.Invoke() } elseif ($tog) { $tog.Toggle() }
        else { Write-Fail "'$name' has no Invoke, Toggle or SelectionItem pattern"; return $false }
        Start-Sleep -Milliseconds 500
        return $true
    }
    function Test-Heading([string]$title) {
        $c = New-Object System.Windows.Automation.AndCondition(
            (New-Object System.Windows.Automation.PropertyCondition($A::NameProperty, $title)),
            (New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::Text)))
        [bool]$win.FindFirst($Scope::Descendants, $c)
    }
    function Test-Selected([string]$name) {
        $e = Find-Named $name
        $sel = if ($e) { Get-Pattern $e ([System.Windows.Automation.SelectionItemPattern]::Pattern) }
        $sel -and $sel.Current.IsSelected
    }

    # Every control with an interaction pattern, collected on each page visited.
    $controls = @{}
    function Add-Controls {
        $any = New-Object System.Windows.Automation.OrCondition(
            (New-Object System.Windows.Automation.PropertyCondition($A::IsInvokePatternAvailableProperty, $true)),
            (New-Object System.Windows.Automation.PropertyCondition($A::IsTogglePatternAvailableProperty, $true)),
            (New-Object System.Windows.Automation.PropertyCondition($A::IsSelectionItemPatternAvailableProperty, $true)),
            (New-Object System.Windows.Automation.PropertyCondition($A::IsValuePatternAvailableProperty, $true)))
        $seen = @{}
        foreach ($e in $win.FindAll($Scope::Descendants, $any)) {
            $name = $e.Current.Name
            $type = $e.Current.ControlType.ProgrammaticName -replace '^ControlType\.', ''
            if (-not $name) { Write-Fail "a $type control has no accessible name" ; continue }
            if ($seen.ContainsKey($name)) { Write-Fail "two controls on one page are named '$name'" }
            $seen[$name] = $true
            $patterns = @()
            foreach ($p in 'Invoke', 'Toggle', 'SelectionItem', 'Value') {
                $prop = $A::"Is${p}PatternAvailableProperty"
                if ($e.GetCurrentPropertyValue($prop)) { $patterns += $p }
            }
            $controls["$name|$type"] = [pscustomobject]@{ Name = $name; Type = $type; Patterns = ($patterns -join ',') }
        }
    }

    Add-Controls
    $sections = [ordered]@{
        'Overview' = 'Overview'; 'Environments' = 'Machines and environments'; 'Inventory' = 'Software inventory'
        'Changes' = 'Changes since last scan'; 'Health' = 'System health'
    }
    foreach ($s in $sections.Keys) {
        if (Invoke-Named "Section $s") {
            if (Test-Heading $sections[$s]) { Write-Pass "Section $s shows '$($sections[$s])'" }
            else { Write-Fail "Section ${s}: heading '$($sections[$s])' not found" }
            if (-not (Test-Selected "Section $s")) { Write-Fail "Section $s is not marked selected" }
            Add-Controls
        }
    }

    $envNames = @($controls.Values | Where-Object { $_.Name -like 'Environment *' } | ForEach-Object Name)
    if ($envNames.Count -lt 1) { Write-Fail 'no environment buttons' }
    if (-not $NoScan -and $envNames -notcontains 'Environment host') { Write-Fail "no 'Environment host' button" }
    Invoke-Named 'Section Environments' | Out-Null
    foreach ($name in $envNames + 'Environment all') {
        if ((Invoke-Named $name) -and (Test-Selected $name)) { Write-Pass "$name selected" }
        else { Write-Fail "$name did not become selected" }
    }

    if (-not $NoScan) {
        Invoke-Named 'Section Health' | Out-Null
        $mark = @($controls.Values | Where-Object { $_.Name -like 'Mark * as expected (*)' })
        if ($mark.Count -gt 0) {
            $name = $mark[0].Name
            $unmark = $name -replace '^Mark (.*) as expected \((.*)\)$', 'Unmark $1 ($2)'
            Invoke-Named $name | Out-Null
            Start-Sleep -Milliseconds 800
            if (Find-Named $unmark) { Write-Pass "'$name' moved the finding to expected" } else { Write-Fail "'$unmark' did not appear" }
            Add-Controls
            Invoke-Named $unmark | Out-Null
            Start-Sleep -Milliseconds 800
            if (Find-Named $name) { Write-Pass "'$unmark' restored it" } else { Write-Fail "'$name' did not come back" }
        } else {
            Write-Output 'note: no finding to mark in this scan'
        }
    } else {
        if (Find-Named 'Start the first scan') { Write-Pass 'empty state offers a first scan' } else { Write-Fail 'empty state without Start the first scan' }
    }

    if (Invoke-Named 'Settings') {
        if (Test-Heading 'Settings') { Write-Pass 'Settings opens' } else { Write-Fail 'Settings heading not found' }
        Add-Controls
        foreach ($t in 'Dark', 'Light', 'System') {
            if ((Invoke-Named "Theme $t") -and (Test-Selected "Theme $t")) { Write-Pass "Theme $t selected" }
            else { Write-Fail "Theme $t did not become selected" }
        }
        $saved = Get-Content $config -Raw | ConvertFrom-Json
        if ($saved.theme -eq 'system') { Write-Pass 'theme saved to the settings file' } else { Write-Fail "settings file has theme '$($saved.theme)'" }
    }

    $search = Find-Named 'Search everything'
    $value = if ($search) { Get-Pattern $search ([System.Windows.Automation.ValuePattern]::Pattern) }
    if ($value) {
        $value.SetValue('git')
        Start-Sleep -Milliseconds 500
        if (Test-Heading 'Software inventory') { Write-Pass 'typing a search opens Inventory' } else { Write-Fail 'search did not open Inventory' }
        if ($value.Current.Value -eq 'git') { Write-Pass 'search field reports its value' } else { Write-Fail "search value is '$($value.Current.Value)'" }
        $value.SetValue('')
    } else {
        Write-Fail 'Search everything has no Value pattern'
    }

    # Every remaining control. A new top-level window of the process (a native prompt or
    # save dialog) is closed, which cancels it; the database must survive that.
    function Close-Dialogs {
        $closed = 0
        # A modal dialog sits under its owner window in the UI Automation tree.
        $isWindow = New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::Window)
        $candidates = @($A::RootElement.FindAll($Scope::Children, $byPid)) + @($win.FindAll($Scope::Descendants, $isWindow))
        foreach ($w in $candidates) {
            if ($w.Current.NativeWindowHandle -eq $win.Current.NativeWindowHandle) { continue }
            $wp = Get-Pattern $w ([System.Windows.Automation.WindowPattern]::Pattern)
            if ($wp) { $wp.Close(); $closed++ }
        }
        $closed
    }
    function Test-Alive([string]$what) {
        if ($proc.HasExited) { Write-Fail "the window exited after $what"; $false } else { $true }
    }
    if (-not $NoScan) {
        Invoke-Named 'Section Overview' | Out-Null
        foreach ($q in @($controls.Values | Where-Object { $_.Name.Contains('?') -and $_.Patterns -eq 'Invoke' } | ForEach-Object Name)) {
            # Each answer opens the page with its evidence, so go back to Overview first.
            Invoke-Named 'Section Overview' | Out-Null
            if ((Invoke-Named $q) -and (Test-Alive $q)) { Write-Pass "'$q' invoked" }
        }
        Invoke-Named 'Section Inventory' | Out-Null
        foreach ($k in @($controls.Values | Where-Object { $_.Name -like 'Kind *' } | ForEach-Object Name)) {
            if ((Invoke-Named $k) -and (Test-Selected $k)) { Write-Pass "$k selected" } else { Write-Fail "$k did not become selected" }
        }
        Invoke-Named 'Kind All' | Out-Null
        foreach ($s in @($controls.Values | Where-Object { $_.Name -like 'Sort by *' } | ForEach-Object Name)) {
            $ok = (Invoke-Named $s) -and (Invoke-Named $s) -and (Test-Alive $s)
            if ($ok) { Write-Pass "$s invoked twice (both directions)" }
        }
    }
    if (Invoke-Named 'Settings') {
        foreach ($o in @($controls.Values | Where-Object { $_.Name -like 'Open on *' -or $_.Name -like 'Stopped WSL distros: *' } | ForEach-Object Name)) {
            if ((Invoke-Named $o) -and (Test-Selected $o)) { Write-Pass "$o selected" } else { Write-Fail "$o did not become selected" }
        }
        Invoke-Named 'Open on All environments' | Out-Null
        Invoke-Named 'Stopped WSL distros: Skip them' | Out-Null
        $saved = Get-Content $config -Raw | ConvertFrom-Json
        if ($saved.open_on -eq 'all' -and $saved.wsl.stopped -eq 'skip') { Write-Pass 'Open on and Stopped saved' } else { Write-Fail "settings file: open_on '$($saved.open_on)', stopped '$($saved.wsl.stopped)'" }
        foreach ($t in @($controls.Values | Where-Object { $_.Patterns -eq 'Toggle' } | ForEach-Object Name)) {
            $e = Find-Named $t
            $tp = if ($e) { Get-Pattern $e ([System.Windows.Automation.TogglePattern]::Pattern) }
            if (-not $tp) { Write-Fail "'$t' has no Toggle pattern on Settings"; continue }
            $before = $tp.Current.ToggleState
            $tp.Toggle(); Start-Sleep -Milliseconds 400
            $flipped = (Get-Pattern (Find-Named $t) ([System.Windows.Automation.TogglePattern]::Pattern)).Current.ToggleState
            $tp = Get-Pattern (Find-Named $t) ([System.Windows.Automation.TogglePattern]::Pattern)
            $tp.Toggle(); Start-Sleep -Milliseconds 400
            $after = (Get-Pattern (Find-Named $t) ([System.Windows.Automation.TogglePattern]::Pattern)).Current.ToggleState
            if ($flipped -ne $before -and $after -eq $before) { Write-Pass "'$t' toggles on and off" } else { Write-Fail "'$t' states $before, $flipped, $after" }
        }
        $hist = Find-Named 'History to keep, scans per environment'
        $hv = if ($hist) { Get-Pattern $hist ([System.Windows.Automation.ValuePattern]::Pattern) }
        if ($hv) {
            $hv.SetValue('10'); Start-Sleep -Milliseconds 500
            $n = (Get-Content $config -Raw | ConvertFrom-Json).history.scans_per_environment
            if ($n -eq 10) { Write-Pass 'History to keep saved as 10' } else { Write-Fail "history saved as '$n'" }
            $hv.SetValue('50'); Start-Sleep -Milliseconds 300
        } else { Write-Fail 'History to keep has no Value pattern' }
        foreach ($d in 'Export data', 'Delete all steward data') {
            if (Invoke-Named $d) {
                $n = 0
                for ($i = 0; $i -lt 25 -and $n -eq 0; $i++) { Start-Sleep -Milliseconds 200; $n = Close-Dialogs }
                if ($n -gt 0) { Write-Pass "'$d' opened a dialog, closed (cancelled)" } else { Write-Fail "'$d' opened no dialog" }
                Start-Sleep -Milliseconds 500
            }
        }
        if (-not $NoScan) {
            if (Test-Path $db) { Write-Pass 'database still there after the cancelled delete' } else { Write-Fail 'database deleted although the prompt was cancelled' }
        }
        Write-Output "note: 'Open folder' is found but not invoked: it opens the system file manager on the owner's screen"
    }
    if (Invoke-Named 'Scan now') {
        $done = $false
        for ($i = 0; $i -lt 300 -and -not $done; $i++) {
            Start-Sleep -Milliseconds 200
            $b = Find-Named 'Scan now'
            $done = $b -and $b.Current.IsEnabled
        }
        if ($done -and (Test-Alive 'Scan now')) { Write-Pass 'Scan now ran and the button is enabled again' } else { Write-Fail 'Scan now did not finish within 60 s' }
    }

    Write-Output ''
    Write-Output 'Controls found (name, control type, patterns):'
    $controls.Values | Sort-Object Name | Format-Table -AutoSize | Out-String -Width 220 | Write-Output

    $winPattern = Get-Pattern $win ([System.Windows.Automation.WindowPattern]::Pattern)
    $winPattern.Close()
    if ($proc.WaitForExit(10000)) {
        if ($proc.ExitCode -eq 0) { Write-Pass 'closing the window exits with code 0' } else { Write-Fail "exit code $($proc.ExitCode)" }
    } else {
        Write-Fail 'the process did not exit within 10 s of closing the window'
    }
} catch {
    Write-Fail $_.Exception.Message
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force }
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}

if ($script:failures -gt 0) {
    Write-Output "$script:failures check(s) failed"
    exit 1
}
Write-Output 'All checks passed'
exit 0
