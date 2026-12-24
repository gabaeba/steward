<#
.SYNOPSIS
Runs one of the window's test scripts on a Windows desktop of its own, which is never shown
(docs/TESTING.md).

.DESCRIPTION
Everything the script opens, the steward window and native dialogs included, stays on that
desktop: it cannot take the focus or cover anything on the desktop in use, so the script can run
while somebody works. Two things do not stay there. System notifications, which is why the test scripts turn
them off. And Windows Terminal, where it is the default: it opens on the desktop in use for every console program that is
started with a console of its own, so a script must start such programs with -NoNewWindow. steward-gui was one until 2026-12-24.
Prints the script's output when it ends and exits with its code. Windows PowerShell 5.1.

.PARAMETER Script
The script to run, for example ui-automation.ps1.

.PARAMETER Arguments
Its arguments, as they would follow it on a command line.

.EXAMPLE
own-desktop.ps1 crates\steward-gui\tests\ui-automation.ps1 -AllowFocus -Dialogs
#>
param(
    [Parameter(Mandatory, Position = 0)] [string]$Script,
    [int]$TimeoutSeconds = 1200,
    [Parameter(ValueFromRemainingArguments)] [string[]]$Arguments
)

$ErrorActionPreference = 'Stop'
Add-Type @'
using System; using System.ComponentModel; using System.Runtime.InteropServices;
public static class OwnDesktop {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct Startup { public int cb; public string r1, desktop, title; public int x, y, w, h, cw, ch, fill, flags; public short show, r2; public IntPtr r3, i, o, e; }
  [StructLayout(LayoutKind.Sequential)] struct Info { public IntPtr process, thread; public int pid, tid; }
  [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
  static extern IntPtr CreateDesktop(string name, IntPtr device, IntPtr mode, int flags, uint access, IntPtr security);
  [DllImport("user32.dll")] static extern bool CloseDesktop(IntPtr desktop);
  [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
  static extern bool CreateProcess(string app, string line, IntPtr a, IntPtr b, bool inherit, uint flags, IntPtr env, string dir, ref Startup s, out Info i);
  [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(IntPtr handle, uint ms);
  [DllImport("kernel32.dll")] static extern bool GetExitCodeProcess(IntPtr process, out uint code);
  [DllImport("kernel32.dll")] static extern bool TerminateProcess(IntPtr process, uint code);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
  public static int Run(string line, string dir, uint ms) {
    string name = "steward-test-" + System.Diagnostics.Process.GetCurrentProcess().Id;
    IntPtr desktop = CreateDesktop(name, IntPtr.Zero, IntPtr.Zero, 0, 0x10000000, IntPtr.Zero); // GENERIC_ALL
    if (desktop == IntPtr.Zero) throw new Win32Exception();
    try {
      var s = new Startup(); s.cb = Marshal.SizeOf(s); s.desktop = "WinSta0\\" + name; Info i;
      if (!CreateProcess(null, line, IntPtr.Zero, IntPtr.Zero, false, 0x08000000, IntPtr.Zero, dir, ref s, out i)) throw new Win32Exception(); // CREATE_NO_WINDOW
      uint code = 1;
      if (WaitForSingleObject(i.process, ms) != 0) TerminateProcess(i.process, 1); else GetExitCodeProcess(i.process, out code);
      CloseHandle(i.thread); CloseHandle(i.process);
      return (int)code;
    } finally { CloseDesktop(desktop); }
  }
}
'@
$path = (Resolve-Path $Script).Path
$log = [IO.Path]::GetTempFileName()
$rest = ($Arguments | ForEach-Object { if ($_ -match '^-\w+$') { $_ } else { "'" + ($_ -replace "'", "''") + "'" } }) -join ' '
$inner = "try { & '$($path -replace "'", "''")' $rest *>&1 | Out-File -Encoding utf8 '$log'; exit `$LASTEXITCODE } " +
    "catch { `$_ | Out-String | Out-File -Append -Encoding utf8 '$log'; exit 1 }"
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($inner))
$code = [OwnDesktop]::Run("powershell.exe -NoProfile -ExecutionPolicy Bypass -EncodedCommand $encoded", (Get-Location).Path, $TimeoutSeconds * 1000)
Get-Content $log -Encoding utf8
Remove-Item $log
exit $code
