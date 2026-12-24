<#
.SYNOPSIS
Manual UI Automation check of steward-gui on Windows (docs/TESTING.md). Not run by cargo test.

.DESCRIPTION
Builds nothing: run `cargo build --release -p steward-cli -p steward-gui` first. The script
creates a temporary database and settings file, fills the database with one real scan from
the release `steward` CLI (offline and read-only, host only; WSL distros are listed, never
started), starts the release `steward-gui` on the second display without taking focus,
lists every control that has an Invoke, Toggle, SelectionItem, ExpandCollapse or Value pattern,
selects each section and environment and checks the view followed, opens a finding, marks it as
expected, takes that back with Undo, opens values of past scans on Performance, with -Repositories opens every registered repository with all its
parts, looks at the list of a check of one, and marks a finding there, with -Files opens every registered configuration file with its
parts and selects, expands every update group and checks its evidence, opens the
list of what an online check sends from Overview and from Updates and cancels it (nothing is sent:
the database is unchanged and the window has no TCP connection), switches the mode and the theme,
sets every setting and checks the settings file, searches, opens each action's disclosure on
Actions and closes it, selects every history filter, visits Policies, closes the window and checks
the exit code. It never presses Send this list, Check for updates, an Install control, Approve
and run, Read for a repository, or Compare and Take a snapshot for a file unless -ReadFiles is given (the helper that
presses controls refuses "Send this list" and any name starting with "Approve and run", "Read ", "Take a snapshot" or "Compare "
and a file), and never opens a release-notes link. The settings file turns system notifications off, so no
notification is shown. On Windows 11 every action through UI Automation (Invoke, Toggle, Select)
brings steward to the front, while reading the tree does not (measured 2026-12-17). So run it
through own-desktop.ps1 with -AllowFocus -Dialogs: on a desktop of its own it disturbs nobody. Run
directly, it checks the foreground window after every action and stops at once, closing steward,
if it belongs to steward, unless -AllowFocus is given; and Export and Delete, whose native dialogs
come to the front too, are pressed only with -Dialogs.
Exits with 1 on any failure. Windows PowerShell 5.1.

.PARAMETER NoScan
Skip the CLI scan and check the empty state instead.

.PARAMETER Database
Copy this database into the temporary folder instead of scanning: a copy of a database a
real check filled has updates with sources and release-notes links. The file itself is never
opened.

.PARAMETER Policies
Copy this policy file beside the temporary settings file, as policies.json, so actions prepared
for approval and their Approve and run controls appear (listed, never pressed). The file itself
is never opened.

.PARAMETER Repositories
Copy this repositories.json beside the temporary settings file, so the Repositories page has something to
show. With -Database: a copy of a database that has readings of them. The file itself is never opened, and
no repository is read.

.PARAMETER Files
Copy this files.json beside the temporary settings file, so the Config files page has something to show. With -Database: a
copy of a database that has snapshots of them. The files it names are not read, unless -ReadFiles is given.

.PARAMETER ReadFiles
Also press Compare and Take a snapshot, which read the files -Files names. Only for made-up files.

.PARAMETER Dialogs
Also press Export data and Delete all steward data, whose native dialogs take the focus, and
cancel them. Only when nobody else is using the computer.

.PARAMETER AllowFocus
Do not stop when steward takes the focus, which every action through UI Automation does. Only
when nobody else is using the computer.

.PARAMETER Display
Display index passed to --display (1 is the second display on the development PC).
#>
param(
    [switch]$NoScan,
    [string]$Database,
    [string]$Policies,
    [string]$Repositories,
    [string]$Files,
    [switch]$ReadFiles,
    [switch]$Dialogs,
    [switch]$AllowFocus,
    [int]$Display = 1
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class Foreground {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  public static uint Pid() { uint pid; GetWindowThreadProcessId(GetForegroundWindow(), out pid); return pid; }
}
'@

$repo = Resolve-Path (Join-Path $PSScriptRoot '..\..\..')
$gui = Join-Path $repo 'target\release\steward-gui.exe'
$cli = Join-Path $repo 'target\release\steward.exe'
foreach ($exe in $gui, $cli) {
    if (-not (Test-Path $exe)) { throw "$exe not found; run cargo build --release -p steward-cli -p steward-gui" }
}

$A = [System.Windows.Automation.AutomationElement]
$Scope = [System.Windows.Automation.TreeScope]
$script:failures = 0
$script:focusExpected = [bool]$AllowFocus
function Write-Fail([string]$text) { $script:failures++; Write-Host "FAIL $text" }
function Write-Pass([string]$text) { Write-Host "ok   $text" }

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("steward-uia-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $tmp | Out-Null
$db = Join-Path $tmp 'steward.db'
$config = Join-Path $tmp 'config.json'
$proc = $null

Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices;
public static class Description {
  [ComImport, Guid("ff48dba4-60ef-4201-aa87-54103eef594e")] class Client { }
  [ComImport, Guid("352ffba8-0973-437c-a61f-f64cafd81df9"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)] interface ICondition { }
  // Only the methods up to the last one used; their order is that of UIAutomationClient.h.
  [ComImport, Guid("30cbe57d-d9d0-452a-ab13-7ac5ac4825ee"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)] interface IAutomation {
    void A1(); void A2(); void A3(); IElement ElementFromHandle(IntPtr window); void A5(); void A6(); void A7(); void A8(); void A9(); void A10();
    void A11(); void A12(); void A13(); void A14(); void A15(); void A16(); void A17(); void A18(); void A19(); void A20();
    ICondition CreatePropertyCondition(int property, [MarshalAs(UnmanagedType.Struct)] object value); }
  [ComImport, Guid("d22108aa-8ac5-49a5-837b-37bbb3d7591e"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)] interface IElement {
    void E1(); void E2(); IElement FindFirst(int scope, ICondition condition); void E4(); void E5(); void E6(); void E7();
    [return: MarshalAs(UnmanagedType.Struct)] object GetCurrentPropertyValue(int property); }
  // UIA_NamePropertyId, TreeScope_Descendants, UIA_FullDescriptionPropertyId
  public static string Of(IntPtr window, string name) {
    var client = (IAutomation)new Client();
    var found = client.ElementFromHandle(window).FindFirst(4, client.CreatePropertyCondition(30005, name));
    return found == null ? null : found.GetCurrentPropertyValue(30159) as string; }
}
'@

# A window run by this script never shows a system notification.
[System.IO.File]::WriteAllText($config, '{ "notifications": { "enabled": false } }')
if ($Repositories) { Copy-Item -LiteralPath $Repositories -Destination (Join-Path $tmp 'repositories.json') }
if ($Files) { Copy-Item -LiteralPath $Files -Destination (Join-Path $tmp 'files.json') }
if ($Policies) { Copy-Item -LiteralPath $Policies -Destination (Join-Path $tmp 'policies.json') }
$hasData = $Database -or -not $NoScan

try {
    if ($Database) {
        Write-Output "Copying $Database to $db ..."
        Copy-Item -LiteralPath $Database -Destination $db
    } elseif (-not $NoScan) {
        Write-Output "Scanning into $db ..."
        & $cli --db $db --config $config scan | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "steward scan exited with $LASTEXITCODE" }
    }

    $started = Get-Date
    # -NoNewWindow: a build from before 2026-12-24 is a console program. With a console of its own, Windows Terminal, where it is the default, opens for it on the desktop in use.
    $proc = Start-Process -FilePath $gui -NoNewWindow -PassThru -ArgumentList @(
        '--display', "$Display", '--no-activate', '--db', "`"$db`"", '--config', "`"$config`"")
    $null = $proc.Handle   # keeps ExitCode readable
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
    # An element found while the window opens may predate its accessibility provider, and then
    # stays without children.
    $win = $A::FromHandle([IntPtr]$win.Current.NativeWindowHandle)

    # Stops the run, and so closes steward, when a steward window is in the foreground.
    function Assert-NoFocus([string]$after) {
        if (-not $script:focusExpected -and $proc -and [Foreground]::Pid() -eq [uint32]$proc.Id) {
            throw "steward took the focus after $after; stopped so it does not keep it"
        }
    }
    Assert-NoFocus 'opening'
    function Find-Named([string]$name) {
        $c = New-Object System.Windows.Automation.PropertyCondition($A::NameProperty, $name)
        $win.FindFirst($Scope::Descendants, $c)
    }
    # What a screen reader says after the name. .NET's own automation classes are older than this property.
    function Get-Description([string]$name) { [Description]::Of([IntPtr]$win.Current.NativeWindowHandle, $name) }
    function Get-Pattern($e, $pattern) {
        $o = $null
        if ($e.TryGetCurrentPattern($pattern, [ref]$o)) { $o } else { $null }
    }
    # Activates a control by name through whichever pattern it has. Approve and run is never
    # pressed: it would run a package manager. Nor is what goes online or reads a repository, or a file without
    # -ReadFiles.
    function Invoke-Named([string]$name) {
        if (-not $ReadFiles -and $name -match '^Take a snapshot|^Compare .+ with ') { Write-Fail "refused to press '$name'"; return $false }
        if ($name.StartsWith('Approve and run') -or $name.StartsWith('Read ') -or $name -eq 'Send this list') { Write-Fail "refused to press '$name'"; return $false }
        $e = Find-Named $name
        if (-not $e) { Write-Fail "no control named '$name'"; return $false }
        $sel = Get-Pattern $e ([System.Windows.Automation.SelectionItemPattern]::Pattern)
        $inv = Get-Pattern $e ([System.Windows.Automation.InvokePattern]::Pattern)
        $tog = Get-Pattern $e ([System.Windows.Automation.TogglePattern]::Pattern)
        $exp = Get-Pattern $e ([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
        if ($sel) { $sel.Select() } elseif ($inv) { $inv.Invoke() } elseif ($tog) { $tog.Toggle() }
        elseif ($exp) { if ($exp.Current.ExpandCollapseState -eq 'Collapsed') { $exp.Expand() } else { $exp.Collapse() } }
        else { Write-Fail "'$name' has no Invoke, Toggle, SelectionItem or ExpandCollapse pattern"; return $false }
        Start-Sleep -Milliseconds 500
        Assert-NoFocus $name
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

    function Test-Expanded([string]$name) {
        $e = Find-Named $name
        $exp = if ($e) { Get-Pattern $e ([System.Windows.Automation.ExpandCollapsePattern]::Pattern) }
        $exp -and $exp.Current.ExpandCollapseState -eq 'Expanded'
    }
    function Read-Settings { Get-Content $config -Raw -Encoding utf8 | ConvertFrom-Json }
    # The options a select offers, by name; it stays open.
    function Open-Select([string]$name) {
        if (-not (Test-Expanded $name)) { Invoke-Named $name | Out-Null }
        $list = $win.FindFirst($Scope::Descendants, (New-Object System.Windows.Automation.AndCondition(
            (New-Object System.Windows.Automation.PropertyCondition($A::NameProperty, $name)),
            (New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::List)))))
        if (-not $list) { Write-Fail "'$name' opened no list"; return @() }
        $item = New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::ListItem)
        @($list.FindAll($Scope::Descendants, $item) | ForEach-Object { $_.Current.Name })
    }
    # Picks each option of a select, checks it stays picked, and leaves the first one picked.
    function Test-Select([string]$name, [scriptblock]$check) {
        $options = @(Open-Select $name)
        foreach ($o in $options + $options[0]) {
            if (-not (Test-Expanded $name)) { Open-Select $name | Out-Null }
            if (-not (Invoke-Named $o)) { continue }
            $value = (Get-Pattern (Find-Named $name) ([System.Windows.Automation.ValuePattern]::Pattern)).Current.Value
            if ($value -eq $o -and (-not $check -or (& $check $o))) { Write-Pass "'$name' set to '$o'" }
            else { Write-Fail "'$name' shows '$value' after '$o'" }
        }
    }
    function Open-Settings([string]$section) {
        Invoke-Named 'Section Settings' | Out-Null
        if (Find-Named 'Back to settings') { Invoke-Named 'Back to settings' | Out-Null }
        (Invoke-Named "Settings, $section") -and (Test-Heading $section)
    }

    # The rows of a disclosure are plain text, which GPUI leaves out of the tree, so the dialog
    # itself says that it is open.
    function Test-DialogText([string]$part) {
        $c = New-Object System.Windows.Automation.PropertyCondition($A::NameProperty, 'Review action')
        [bool]$win.FindFirst($Scope::Descendants, $c)
    }

    # Every control with an interaction pattern, collected on each page visited.
    $controls = @{}
    function Add-Controls {
        $any = New-Object System.Windows.Automation.OrCondition(
            (New-Object System.Windows.Automation.PropertyCondition($A::IsInvokePatternAvailableProperty, $true)),
            (New-Object System.Windows.Automation.PropertyCondition($A::IsTogglePatternAvailableProperty, $true)),
            (New-Object System.Windows.Automation.PropertyCondition($A::IsSelectionItemPatternAvailableProperty, $true)),
            (New-Object System.Windows.Automation.PropertyCondition($A::IsExpandCollapsePatternAvailableProperty, $true)),
            (New-Object System.Windows.Automation.PropertyCondition($A::IsValuePatternAvailableProperty, $true)))
        $seen = @{}
        foreach ($e in $win.FindAll($Scope::Descendants, $any)) {
            $name = $e.Current.Name
            $type = $e.Current.ControlType.ProgrammaticName -replace '^ControlType\.', ''
            if (-not $name) { Write-Fail "a $type control has no accessible name" ; continue }
            if ($seen.ContainsKey($name)) { Write-Fail "two controls on one page are named '$name'" }
            $seen[$name] = $true
            $patterns = @()
            foreach ($p in 'Invoke', 'Toggle', 'SelectionItem', 'ExpandCollapse', 'Value') {
                $prop = $A::"Is${p}PatternAvailableProperty"
                if ($e.GetCurrentPropertyValue($prop)) { $patterns += $p }
            }
            $controls["$name|$type"] = [pscustomobject]@{ Name = $name; Type = $type; Patterns = ($patterns -join ',') }
        }
    }

    Add-Controls
    $sections = [ordered]@{
        'Overview' = 'Overview'; 'Inventory' = 'Software inventory'; 'Changes' = 'Changes'; 'Health' = 'System health'; 'Performance' = 'Performance history'
        'Repositories' = 'Repositories'; 'Config files' = 'Configuration files'
        'Updates' = 'Updates'; 'Actions' = 'Maintenance actions'; 'Policies' = 'Maintenance policies'; 'Settings' = 'Settings'
    }
    foreach ($s in $sections.Keys) {
        if (Invoke-Named "Section $s") {
            if (Test-Heading $sections[$s]) { Write-Pass "Section $s shows '$($sections[$s])'" }
            else { Write-Fail "Section ${s}: heading '$($sections[$s])' not found" }
            if (-not (Test-Selected "Section $s")) { Write-Fail "Section $s is not marked selected" }
            Add-Controls
        }
    }

    Invoke-Named 'Section Overview' | Out-Null
    $envNames = @(Open-Select 'Environment')
    if ($envNames[0] -ne 'All environments') { Write-Fail "the environment selector starts with '$($envNames[0])'" }
    if ($hasData -and $envNames.Count -lt 2) { Write-Fail 'the environment selector has no host' }
    Test-Select 'Environment'
    if ($hasData) {
        # Each environment's row opens what is known about it.
        foreach ($name in @($controls.Values | Where-Object { $_.Name -match '^Environment \S' } | ForEach-Object Name)) {
            Invoke-Named 'Section Overview' | Out-Null
            if ((Invoke-Named $name) -and (Find-Named 'Browse its inventory')) { Write-Pass "'$name' opens its details" } else { Write-Fail "'$name' opened no details" }
            Add-Controls
            Invoke-Named 'Close' | Out-Null
        }
    }

    if ($hasData) {
        Invoke-Named 'Section Health' | Out-Null
        $view = @($controls.Values | Where-Object { $_.Name -like 'View * (*)' } | ForEach-Object Name | Where-Object { Find-Named $_ })
        $marked = $false
        foreach ($v in $view) {
            Invoke-Named $v | Out-Null
            Add-Controls
            $isButton = New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)
            $mark = $win.FindAll($Scope::Descendants, $isButton) | ForEach-Object { $_.Current.Name } | Where-Object { $_ -like 'Mark * as expected (*)' } | Select-Object -First 1
            if (-not $mark) { Invoke-Named 'Close' | Out-Null; continue }  # a check that failed
            Invoke-Named $mark | Out-Null
            Start-Sleep -Milliseconds 800
            if (Find-Named 'Undo') { Write-Pass "'$mark' marked it and offers Undo" } else { Write-Fail "'$mark' offered no Undo" }
            Invoke-Named 'Undo' | Out-Null
            Start-Sleep -Milliseconds 800
            Invoke-Named $v | Out-Null
            if (Find-Named $mark) { Write-Pass "Undo took back '$mark'" } else { Write-Fail "'$mark' did not come back" }
            Invoke-Named 'Close' | Out-Null
            $marked = $true
            break
        }
        if (-not $marked) { Write-Output 'note: no finding to mark in this scan' }

        # Values of past scans: every kind is listed, and one of each and everything that changed opens with its days.
        $hashBefore = (Get-FileHash -LiteralPath $db).Hash
        function Open-Performance {
            if (Find-Named 'Back to performance') { Invoke-Named 'Back to performance' | Out-Null } else { Invoke-Named 'Section Performance' | Out-Null }
            Start-Sleep -Milliseconds 600
        }
        function Test-Value([string]$n) {
            if (-not (Invoke-Named $n)) { return }
            Start-Sleep -Milliseconds 400
            # A row of what changed has the label behind the name.
            $heading = ($n -replace ' \([^()]*\)$', '') -replace ': [A-Z][A-Za-z ]+$', ''
            if ((Test-Heading $heading) -and (Find-Named 'Every day with a scan, the newest first')) { Write-Pass "'$n' opens its days" } else { Write-Fail "'$n' did not open its days" }
            $texts = @($win.FindAll($Scope::Descendants, [System.Windows.Automation.Condition]::TrueCondition) | ForEach-Object { $_.Current.Name })
            if (@($texts | Where-Object { $_ -like 'Bars for *the newest*' }).Count -eq 1) { Write-Pass "the chart of '$n' says what it shows" } else { Write-Fail "the chart of '$n' says nothing" }
            Add-Controls
        }
        foreach ($kind in 'Scan and disks', 'Parts of the scan', 'Installed counts') {
            Open-Performance
            if (-not (Invoke-Named "Show $kind") -or -not (Test-Selected "Show $kind")) { Write-Fail "Show $kind is not selected" }
            Add-Controls
            $isButton = New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)
            $rows = @($win.FindAll($Scope::Descendants, $isButton) | ForEach-Object { $_.Current.Name } | Where-Object { $_ -match '^(Whole scan|Free space on|Disk file of|Time of|Items of) ?.*\(\S+\)$' })
            $changed = @($rows | Where-Object { $_ -match ': [A-Z]' })
            $plain = @($rows | Where-Object { $_ -notmatch ': [A-Z][a-z]' })
            $begin = @{ 'Scan and disks' = '^(Whole scan|Free space on|Disk file of)'; 'Parts of the scan' = '^Time of'; 'Installed counts' = '^Items of' }[$kind]
            if ($plain.Count -gt 0 -and @($plain | Where-Object { $_ -notmatch $begin }).Count -eq 0) { Write-Pass "$kind lists $($plain.Count) values" } else { Write-Fail "$kind lists $($plain.Count) values, or others: $($plain -join ', ')" }
            if ($kind -eq 'Scan and disks') { Write-Output "Changed, or may have: $($changed.Count)" }
            foreach ($row in @($plain | Select-Object -First 2) + $(if ($kind -eq 'Scan and disks') { $changed })) { Open-Performance; Invoke-Named "Show $kind" | Out-Null; Test-Value $row }
        }
        Open-Performance
        Invoke-Named 'Show Scan and disks' | Out-Null
        if ((Get-FileHash -LiteralPath $db).Hash -eq $hashBefore) { Write-Pass 'the database is unchanged after looking at past scans' } else { Write-Fail 'the database changed while looking at past scans' }
    } else {
        if (Find-Named 'Start the first scan') { Write-Pass 'empty state offers a first scan' } else { Write-Fail 'empty state without Start the first scan' }
    }

    # Waits for the list of what a check sends, says what closes it, and closes it. Nothing is sent.
    function Test-CheckList([string]$from, [string]$heading) {
        $answer = $null
        for ($i = 0; $i -lt 100 -and -not $answer; $i++) {
            Start-Sleep -Milliseconds 200
            if (Find-Named 'Send this list') { $answer = 'Cancel' } elseif (Find-Named 'Close the list') { $answer = 'Close the list' }
        }
        if (-not $answer) { Write-Fail "$from showed no list within 20 s"; return }
        $isText = New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::Text)
        $found = @($win.FindAll($Scope::Descendants, $isText) | Where-Object { $_.Current.Name.StartsWith($heading) })
        if ($found.Count -eq 1) { Write-Pass "'$from' lists what it sends: '$($found[0].Current.Name)', with '$answer'" }
        else { Write-Fail 'the list has no heading' }
        if ($answer -eq 'Cancel' -and -not (Find-Named 'Cancel')) { Write-Fail "'Send this list' without 'Cancel'" }
        Add-Controls
        Invoke-Named $answer | Out-Null
        if ((Find-Named 'Send this list') -or (Find-Named 'Close the list')) { Write-Fail "$answer did not close the list" } else { Write-Pass "$answer closed the list" }
    }

    if ($Repositories) {
        # Every registered repository, opened with each of its parts. Looking changes nothing.
        $registered = (Get-Content (Join-Path $tmp 'repositories.json') -Raw -Encoding utf8 | ConvertFrom-Json).repositories
        $hashBefore = (Get-FileHash -LiteralPath $db).Hash
        $isListItem = New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::ListItem)
        $listed = $false
        $toMark = $null
        # Selecting the section that is selected does nothing for UI Automation, so Back leads to the list.
        function Open-Repositories {
            if (Find-Named 'Back to repositories') { Invoke-Named 'Back to repositories' | Out-Null } else { Invoke-Named 'Section Repositories' | Out-Null }
        }
        foreach ($r in $registered) {
            $n = $r.name
            Open-Repositories
            Start-Sleep -Milliseconds 700
            Add-Controls
            if (-not (Invoke-Named "Repository $n")) { continue }
            Start-Sleep -Milliseconds 900
            if (-not (Test-Heading $n)) { Write-Fail "'Repository $n' did not open"; continue }
            Add-Controls
            $check = [bool](Find-Named "Check $n online")
            foreach ($v in 'Findings', 'Updates', 'Packages') {
                if (-not (Find-Named "Show $v")) { continue }
                if (-not (Invoke-Named "Show $v") -or -not (Test-Selected "Show $v")) { Write-Fail "Show $v of $n is not selected" }
                Add-Controls
                if ($v -eq 'Findings' -and -not $toMark -and (Find-Named "Mark project.node as expected ($n)")) { $toMark = $n }
                if ($v -eq 'Updates') {
                    $check = [bool](Find-Named "Check $n online")
                    $groups = @($controls.Values | Where-Object { $_.Name -match "^Update .+ in $([regex]::Escape($n))(, .+| \([^)]+\))?$" } | ForEach-Object Name)
                    foreach ($u in $groups) { if (-not (Test-Expanded $u)) { Invoke-Named $u | Out-Null }; if (-not (Test-Expanded $u)) { Write-Fail "'$u' does not expand" } }
                    if ($groups.Count) { Add-Controls }
                    if (@($controls.Values | Where-Object { $_.Name -like 'Review action *' -and (Find-Named $_.Name) }).Count) { Write-Fail "the updates of $n offer an action" }
                }
                if ($v -eq 'Packages') {
                    foreach ($f in 'Indirect', 'In several versions', 'All', 'Direct') { if (-not (Invoke-Named "Packages $f") -or -not (Test-Selected "Packages $f")) { Write-Fail "Packages $f of $n is not selected" } }
                    Invoke-Named 'Packages All' | Out-Null
                    $before = $win.FindAll($Scope::Descendants, $isListItem).Count
                    $field = Get-Pattern (Find-Named 'Search packages') ([System.Windows.Automation.ValuePattern]::Pattern)
                    $field.SetValue('no package is called this'); Start-Sleep -Milliseconds 500
                    $after = $win.FindAll($Scope::Descendants, $isListItem).Count
                    if ($after -ne 0) { Write-Fail "a search without a match lists $after of $before packages of $n" }
                    $field.SetValue('')
                    Add-Controls
                }
            }
            if ($r.kind -eq 'professional' -and $check) { Write-Fail "the professional repository $n offers an online check" }
            Write-Pass "Repository $n opened with its parts$(if ($check) { ', and offers a check' })"
            if ($check -and -not $listed) {
                Invoke-Named 'Show Updates' | Out-Null
                Invoke-Named "Check $n online" | Out-Null
                Test-CheckList "Check $n online" "Check online: the repository $n"
                if (-not (Test-Heading $n)) { Write-Fail 'closing the list left the repository' }
                $listed = $true
            }
        }
        if ((Get-FileHash -LiteralPath $db).Hash -eq $hashBefore) { Write-Pass 'the database is unchanged after looking at every repository' }
        else { Write-Fail 'the database changed while looking at repositories' }
        if ($toMark) {
            $mark = "Mark project.node as expected ($toMark)"
            Open-Repositories
            Start-Sleep -Milliseconds 700
            Invoke-Named "Repository $toMark" | Out-Null
            Start-Sleep -Milliseconds 700
            Invoke-Named $mark | Out-Null
            Start-Sleep -Milliseconds 900
            if ((Find-Named "Unmark project.node ($toMark)") -and -not (Find-Named $mark)) { Write-Pass "'$mark' marked it" } else { Write-Fail "'$mark' did not mark it" }
            Invoke-Named 'Undo' | Out-Null
            Start-Sleep -Milliseconds 900
            if (Find-Named $mark) { Write-Pass "Undo took back '$mark'" } else { Write-Fail "'$mark' did not come back" }
        } else { Write-Output 'note: no repository with a finding to mark' }
    }

    if ($Files) {
        # Every registered file, opened with its parts and selects. Looking changes nothing.
        $registered = (Get-Content (Join-Path $tmp 'files.json') -Raw -Encoding utf8 | ConvertFrom-Json).files
        $hashBefore = (Get-FileHash -LiteralPath $db).Hash
        function Open-Files {
            if (Find-Named 'Back to config files') { Invoke-Named 'Back to config files' | Out-Null } else { Invoke-Named 'Section Config files' | Out-Null }
            Start-Sleep -Milliseconds 700
        }
        function Test-File([string]$n) {
            Open-Files
            Add-Controls
            $stored = (Get-Description "File $n") -match '\d+ snapshots?, '
            if (-not (Invoke-Named "File $n")) { return }
            Start-Sleep -Milliseconds 900
            if (-not (Test-Heading $n)) { Write-Fail "'File $n' did not open"; return }
            Add-Controls
            foreach ($v in 'Text', 'Changes') {
                if (-not (Find-Named "Show $v")) { $parts = 'without parts'; continue }
                $parts = 'with its parts'
                if (-not (Invoke-Named "Show $v") -or -not (Test-Selected "Show $v")) { Write-Fail "Show $v of $n is not selected" }
                Add-Controls
                foreach ($select in $(if ($v -eq 'Text') { 'Snapshot to show' } else { 'Compare from', 'Compare to' })) { if (Find-Named $select) { Test-Select $select } }
            }
            if ($stored -eq ($parts -eq 'with its parts')) { Write-Pass "File $n opened $parts" } else { Write-Fail "File $n has a snapshot: $stored, but opened $parts" }
        }
        foreach ($r in $registered) { Test-File $r.name }
        if ((Get-FileHash -LiteralPath $db).Hash -eq $hashBefore) { Write-Pass 'the database is unchanged after looking at every file' }
        else { Write-Fail 'the database changed while looking at files' }
        if ($ReadFiles) {
            Open-Files
            Invoke-Named 'Compare the listed files with their newest snapshots' | Out-Null
            Start-Sleep -Milliseconds 2500
            Add-Controls
            # The row of a file says how it was: its description is where a screen reader has it.
            $said = @($registered | ForEach-Object { Get-Description "File $($_.name)" })
            if (@($said | Where-Object { $_ -match '^(Changed|No change|No visible change|Failed|Not read|No snapshot yet)\. ' }).Count -eq $registered.Count) { Write-Pass "every row says how its file was: $(($said | ForEach-Object { ($_ -split '\. ')[0] }) -join ', ')" }
            else { Write-Fail "a row does not say how its file was: $($said -join ' | ')" }
            foreach ($r in $registered) { Test-File $r.name }
            Open-Files
            $hashBefore = (Get-FileHash -LiteralPath $db).Hash
            Invoke-Named 'Take a snapshot of the listed files' | Out-Null
            Start-Sleep -Milliseconds 2500
            Add-Controls
            if ((Get-FileHash -LiteralPath $db).Hash -ne $hashBefore) { Write-Pass 'Take snapshots stored something' } else { Write-Fail 'Take snapshots stored nothing' }
            foreach ($d in 'Dismiss error', 'Dismiss message') { if (Find-Named $d) { Invoke-Named $d | Out-Null } }
        }
    }

    if ($hasData) {
        # Each update group shows its evidence; release-notes links are listed, never opened.
        Invoke-Named 'Section Updates' | Out-Null
        Add-Controls
        $updates = @($controls.Values | Where-Object { $_.Name -match '^Update .+ in \S+$' } | ForEach-Object Name | Where-Object { Find-Named $_ } | Sort-Object)
        Write-Output "Update groups: $($updates.Count)"
        $isText = New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::Text)
        $isLink = New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::Hyperlink)
        $links = @{}
        $followed = 0
        foreach ($u in $updates) {
            if (-not (Test-Expanded $u) -and -not (Invoke-Named $u)) { continue }
            $part = 'Evidence: ' + ($u -replace '^Update (.+) in \S+$', '$1')
            $heading = @($win.FindAll($Scope::Descendants, $isText) | Where-Object { $_.Current.Name.StartsWith($part) })
            if ($heading.Count -eq 1 -and (Test-Expanded $u)) { $followed++ } else { Write-Fail "'$u' does not show '$part'" }
            foreach ($l in $win.FindAll($Scope::Descendants, $isLink)) { $links[$l.Current.Name] = $true }
        }
        if ($updates.Count -gt 0) { Write-Pass "$followed of $($updates.Count) update groups show their evidence" }
        else { Write-Output 'note: no update group in this database' }
        Write-Output "Release-notes links (listed, not opened): $($links.Count)"
        $links.Keys | Sort-Object | ForEach-Object { Write-Output "  $_" }
        Add-Controls

        # Check online shows the list and sends nothing before Send this list, which is never pressed.
        $hashBefore = (Get-FileHash -LiteralPath $db).Hash
        foreach ($from in @(@('Section Updates', 'Check online'), @('Section Overview', 'Preview online check'))) {
            Invoke-Named $from[0] | Out-Null
            if (-not (Invoke-Named $from[1])) { continue }
            Test-CheckList $from[1] 'Check online:'
        }
        $sockets = @(Get-NetTCPConnection -OwningProcess $proc.Id -ErrorAction SilentlyContinue)
        if ($sockets.Count -eq 0) { Write-Pass 'the window has no TCP connection' } else { Write-Fail "the window has $($sockets.Count) TCP connection(s)" }
        if ((Get-FileHash -LiteralPath $db).Hash -eq $hashBefore) { Write-Pass 'the database is unchanged after Check online and cancel' }
        else { Write-Fail 'the database changed although nothing was sent' }
        # Actions: each disclosure opens and closes; Approve and run is listed, never pressed.
        Invoke-Named 'Section Actions' | Out-Null
        Start-Sleep -Milliseconds 800  # entering Actions reads the store and the policy file again
        Add-Controls
        $reviews = @($controls.Values | Where-Object { $_.Name -like 'Review action *' } | ForEach-Object Name | Sort-Object)
        Write-Output "Actions: $($reviews.Count)"
        $approve = @()
        foreach ($r in $reviews) {
            $id = $r.Substring('Review action '.Length)
            if (-not (Invoke-Named $r)) { continue }
            if ((Test-DialogText 'Status') -and (Test-DialogText 'Audit history')) { Write-Pass "'$r' opened its disclosure" } else { Write-Fail "'$r' showed no whole disclosure" }
            if (Find-Named "Approve and run action $id") { $approve += "Approve and run action $id" }
            Add-Controls
            Invoke-Named 'Close' | Out-Null
            if (-not (Find-Named 'Close') -and (Find-Named $r)) { Write-Pass "closing '$r' brought back the page" } else { Write-Fail "'$r' did not close" }
        }
        Write-Output "Approve and run controls (listed, never pressed): $($approve.Count)"
        $approve | ForEach-Object { Write-Output "  note: $_" }
        foreach ($h in @($controls.Values | Where-Object { $_.Name -like 'History state *' } | ForEach-Object Name)) {
            if ((Invoke-Named $h) -and (Test-Selected $h)) { Write-Pass "$h selected" } else { Write-Fail "$h did not become selected" }
        }
        Invoke-Named 'History state All' | Out-Null
        if ((Get-FileHash -LiteralPath $db).Hash -eq $hashBefore) { Write-Pass 'the database is unchanged after Actions' }
        else { Write-Fail 'the database changed on Actions, where nothing was approved' }
    }

    if (Open-Settings 'Appearance') {
        Write-Pass 'Settings, Appearance opens'
        foreach ($t in 'Dark', 'Light', 'System') {
            if ((Invoke-Named "Theme $t") -and (Test-Selected "Theme $t")) { Write-Pass "Theme $t selected" }
            else { Write-Fail "Theme $t did not become selected" }
            Add-Controls
        }
        if ((Read-Settings).theme -eq 'system') { Write-Pass 'mode saved to the settings file' } else { Write-Fail "settings file has theme '$((Read-Settings).theme)'" }
        Invoke-Named 'Theme Dark' | Out-Null
        if ((Invoke-Named 'Use theme Nord') -and (Read-Settings).appearance.dark_theme -eq 'Nord') { Write-Pass 'the dark theme is saved' } else { Write-Fail 'Use theme Nord was not saved' }
        # A color changes a copy, never the built-in theme.
        Invoke-Named 'Accent color' | Out-Null
        $hex = Find-Named 'Color value'
        if ($hex) { (Get-Pattern $hex ([System.Windows.Automation.ValuePattern]::Pattern)).SetValue('#00c2a8'); Start-Sleep -Milliseconds 900 }
        $look = (Read-Settings).appearance
        if ($look.dark_theme -eq 'Nord copy' -and $look.custom_themes[0].colors.accent -eq '#00c2a8') { Write-Pass 'changing a color made a copy' } else { Write-Fail "after changing a color the dark theme is '$($look.dark_theme)'" }
        Add-Controls
        Invoke-Named 'Delete theme' | Out-Null
        Invoke-Named 'Delete this theme' | Out-Null
        $look = (Read-Settings).appearance
        if ($look.dark_theme -eq 'Nord' -and @($look.custom_themes).Count -eq 0) { Write-Pass 'deleting it brought back the built-in theme' } else { Write-Fail "after deleting the copy the dark theme is '$($look.dark_theme)'" }
        Invoke-Named 'Theme System' | Out-Null
    } else { Write-Fail 'Settings, Appearance did not open' }

    $search = Find-Named 'Search inventory'
    $value = if ($search) { Get-Pattern $search ([System.Windows.Automation.ValuePattern]::Pattern) }
    if ($value) {
        $value.SetValue('git')
        Start-Sleep -Milliseconds 500
        if (Test-Heading 'Software inventory') { Write-Pass 'typing a search opens Inventory' } else { Write-Fail 'search did not open Inventory' }
        if ($value.Current.Value -eq 'git') { Write-Pass 'search field reports its value' } else { Write-Fail "search value is '$($value.Current.Value)'" }
        $value.SetValue('')
    } else {
        Write-Fail 'Search inventory has no Value pattern'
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
    if ($hasData) {
        Invoke-Named 'Section Overview' | Out-Null
        if (-not (Test-Expanded 'More answers from this scan')) { Invoke-Named 'More answers from this scan' | Out-Null }
        Add-Controls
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
        foreach ($c in 'Version', 'Kind', 'Environment', 'Location', 'Found via', 'Name') {
            Open-Select 'Sort by' | Out-Null
            $item = @($win.FindAll($Scope::Descendants, (New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::ListItem))) | Where-Object { $_.Current.Name -eq $c })
            if ($item.Count -ne 1) { Write-Fail "no sort option '$c'"; continue }
            (Get-Pattern $item[0] ([System.Windows.Automation.SelectionItemPattern]::Pattern)).Select(); Start-Sleep -Milliseconds 400
            $value = (Get-Pattern (Find-Named 'Sort by') ([System.Windows.Automation.ValuePattern]::Pattern)).Current.Value
            if ($value -eq $c -and (Invoke-Named 'Sorted ascending, change direction') -and (Test-Alive $c)) { Write-Pass "sorted by $c, both directions" } else { Write-Fail "sorting by $c shows '$value'" }
        }
    }
    function Get-Toggle([string]$name) {
        $e = Find-Named $name
        if ($e) { Get-Pattern $e ([System.Windows.Automation.TogglePattern]::Pattern) }
    }
    # Every section of the settings: its controls listed, and each switch turned both ways.
    foreach ($section in 'General', 'Scanning and environments', 'Online checks', 'Notifications', 'Maintenance policies', 'Privacy and data', 'About and app updates') {
        if (-not (Open-Settings $section)) { Write-Fail "Settings, $section did not open"; continue }
        $before = @($controls.Keys)
        Add-Controls
        $isToggle = New-Object System.Windows.Automation.PropertyCondition($A::IsTogglePatternAvailableProperty, $true)
        foreach ($t in @($win.FindAll($Scope::Descendants, $isToggle) | ForEach-Object { $_.Current.Name })) {
            $was = (Get-Toggle $t).Current.ToggleState
            (Get-Toggle $t).Toggle(); Start-Sleep -Milliseconds 400
            $flipped = (Get-Toggle $t).Current.ToggleState
            (Get-Toggle $t).Toggle(); Start-Sleep -Milliseconds 400
            $after = (Get-Toggle $t).Current.ToggleState
            Assert-NoFocus $t
            if ($flipped -ne $was -and $after -eq $was) { Write-Pass "'$t' toggles on and off" } else { Write-Fail "'$t' states $was, $flipped, $after" }
        }
    }
    if (Open-Settings 'General') { Test-Select 'Default environment' }
    if ((Read-Settings).open_on -eq 'all') { Write-Pass 'the default environment is saved' } else { Write-Fail "settings file: open_on '$((Read-Settings).open_on)'" }
    if (Open-Settings 'Scanning and environments') {
        Test-Select 'Include Linux distributions'
        Test-Select 'Stopped distributions'
        $w = (Read-Settings).wsl
        if ($w.scan -eq 'none' -and $w.stopped -eq 'skip') { Write-Pass 'the WSL choices are saved' } else { Write-Fail "settings file: wsl.scan '$($w.scan)', wsl.stopped '$($w.stopped)'" }
        $hist = Find-Named 'Scans per environment'
        $hv = if ($hist) { Get-Pattern $hist ([System.Windows.Automation.ValuePattern]::Pattern) }
        if ($hv) {
            $hv.SetValue('10'); Start-Sleep -Milliseconds 500
            $n = (Get-Content $config -Raw | ConvertFrom-Json).history.scans_per_environment
            if ($n -eq 10) { Write-Pass 'Scans per environment saved as 10' } else { Write-Fail "history saved as '$n'" }
            $hv.SetValue('50'); Start-Sleep -Milliseconds 300
            Assert-NoFocus 'Scans per environment'
        } else { Write-Fail 'Scans per environment has no Value pattern' }
    }
    if (Open-Settings 'Online checks') {
        foreach ($src in @($controls.Values | Where-Object { $_.Name -like 'Ask *' -and $_.Patterns -eq 'Toggle' } | ForEach-Object Name)) {
            $before = @((Read-Settings).check.disabled_sources).Count
            (Get-Toggle $src).Toggle(); Start-Sleep -Milliseconds 400
            $off = @((Read-Settings).check.disabled_sources).Count
            (Get-Toggle $src).Toggle(); Start-Sleep -Milliseconds 400
            $on = @((Read-Settings).check.disabled_sources).Count
            Assert-NoFocus $src
            if ($off -eq $before + 1 -and $on -eq $before) { Write-Pass "'$src' off and on, saved" } else { Write-Fail "'${src}': disabled sources $before, $off, $on" }
        }
    }
    # A valid value is saved; an invalid one leaves the file as it was.
    if ($true) {
        $fields = @(
            @{ Section = 'Online checks'; Name = 'Excluded packages'; Good = 'left-pad, @acme/*'; Bad = '@acme/*/x'; Back = ''; Want = 'left-pad|@acme/*'; Empty = ''
               Read = { @((Read-Settings).check.exclude) -join '|' } },
            @{ Section = 'Maintenance policies'; Name = 'Wait after a release'; Good = '14'; Bad = '366'; Back = '7'; Want = '14'; Empty = '7'
               Read = { [string](Read-Settings).updates.wait_days } },
            @{ Section = 'Maintenance policies'; Name = 'Wait for a new runtime line'; Good = '45'; Bad = 'soon'; Back = '30'; Want = '45'; Empty = '30'
               Read = { [string](Read-Settings).updates.new_runtime_line_wait_days } }
        )
        foreach ($f in $fields) {
            Open-Settings $f.Section | Out-Null
            $e = Find-Named $f.Name
            $vp = if ($e) { Get-Pattern $e ([System.Windows.Automation.ValuePattern]::Pattern) }
            if (-not $vp) { Write-Fail "'$($f.Name)' has no Value pattern"; continue }
            $vp.SetValue($f.Good); Start-Sleep -Milliseconds 500
            $good = & $f.Read
            $vp.SetValue($f.Bad); Start-Sleep -Milliseconds 500
            $bad = & $f.Read
            $vp.SetValue($f.Back); Start-Sleep -Milliseconds 500
            $back = & $f.Read
            Assert-NoFocus $f.Name
            if ($good -eq $f.Want -and $bad -eq $f.Want -and $back -eq $f.Empty) { Write-Pass "'$($f.Name)' saves '$($f.Good)' and keeps it for '$($f.Bad)'" }
            else { Write-Fail "'$($f.Name)': saved '$good', then '$bad', then '$back'" }
        }
        Open-Settings 'Notifications' | Out-Null
        $n = Get-Toggle 'System notifications'
        if ($n) {
            $n.Toggle(); Start-Sleep -Milliseconds 400
            $onSaved = (Read-Settings).notifications.enabled
            (Get-Toggle 'System notifications').Toggle(); Start-Sleep -Milliseconds 400
            $offSaved = (Read-Settings).notifications.enabled
            Assert-NoFocus 'System notifications'
            if ($onSaved -eq $true -and $offSaved -eq $false) { Write-Pass "'System notifications' on and off, saved" } else { Write-Fail "'System notifications' saved $onSaved, then $offSaved" }
        } else { Write-Fail "no 'System notifications' switch" }
        Open-Settings 'Privacy and data' | Out-Null
        # Without a database Export only says there is nothing to export.
        if (-not $hasData -and (Invoke-Named 'Export data')) {
            if (Find-Named 'Nothing to export yet: run a scan first.') { Write-Pass "'Export data' says there is nothing to export" } else { Write-Fail "'Export data' said nothing without a database" }
        }
        $withDialogs = @('Export data' | Where-Object { $hasData }) + 'Delete all steward data'
        if (-not $Dialogs) {
            Write-Output "note: $($withDialogs -join ' and ') found but not pressed: their native dialogs take the focus (pass -Dialogs when nobody uses the computer)"
            $withDialogs = @()
        }
        foreach ($d in $withDialogs) {
            # A native dialog comes to the front, and steward after it: expected with -Dialogs.
            $script:focusExpected = $true
            $e = Find-Named $d
            $ip = if ($e) { Get-Pattern $e ([System.Windows.Automation.InvokePattern]::Pattern) }
            if ($ip) {
                $ip.Invoke()
                $n = 0
                for ($i = 0; $i -lt 25 -and $n -eq 0; $i++) { Start-Sleep -Milliseconds 200; $n = Close-Dialogs }
                if ($n -gt 0) { Write-Pass "'$d' opened a dialog, closed (cancelled)" } else { Write-Fail "'$d' opened no dialog" }
                Start-Sleep -Milliseconds 500
            }
        }
        if ($hasData -and $Dialogs) {
            if (Test-Path $db) { Write-Pass 'database still there after the cancelled delete' } else { Write-Fail 'database deleted although the prompt was cancelled' }
        }
        Write-Output "note: 'Open folder' is found but not invoked: it opens the system file manager on the screen in use"
        Open-Settings 'About and app updates' | Out-Null
        # Check for updates goes online for steward's feed, and Install starts an update: listed,
        # never invoked. Install shows only after a check for updates, so it must not be there.
        if (Find-Named 'Check for updates') { Write-Output "note: 'Check for updates' is found but not invoked: it goes online for steward's feed" }
        else { Write-Fail "no 'Check for updates' control on Settings" }
        $install = @($controls.Values | Where-Object { $_.Name -like 'Install steward *' } | ForEach-Object Name)
        if ($install.Count -eq 0) { Write-Pass 'no Install control before a check for updates' }
        else { Write-Fail "Install control(s) before a check for updates, not invoked: $($install -join ', ')" }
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
    Write-Output "Controls found: $($controls.Count) (name, control type, patterns):"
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
