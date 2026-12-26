# Launch only the built Fox Uninstaller window. Never send an uninstall or cleanup command.
[CmdletBinding()]
param([string]$Path = (Join-Path $PSScriptRoot '..\dist\FoxUninstaller.exe'))
$ErrorActionPreference='Stop'
if (-not ('FoxLaunchCheck' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class FoxLaunchCheck {
    [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr parent, int id);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool IsWindowEnabled(IntPtr h);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll", EntryPoint="SendMessageTimeoutW", ExactSpelling=true, CharSet=CharSet.Unicode)]
    private static extern IntPtr Send(IntPtr h, uint msg, UIntPtr wp, string lp, uint flags, uint timeout, out UIntPtr result);
    private static int Message(IntPtr h, uint msg, string value) {
        UIntPtr result;
        if (h == IntPtr.Zero || Send(h, msg, UIntPtr.Zero, value, 2, 4000, out result) == IntPtr.Zero)
            throw new Exception("No response from test window");
        return (int)result.ToUInt64();
    }
    public static int Count(IntPtr list) {return Message(list, 0x1004, null);}
    public static void Query(IntPtr edit, string text) {
        if(Message(edit, 0x000C, text) == 0) throw new Exception("Cannot change search text");
    }
}
'@
}
$exe=(Resolve-Path -LiteralPath $Path).Path
if ((Get-Item -LiteralPath $exe).VersionInfo.OriginalFilename -ne 'FoxUninstaller.exe') {
    throw 'This check requires the Fox Uninstaller executable.'
}
$watch=[Diagnostics.Stopwatch]::StartNew()
$process=Start-Process -FilePath $exe -WorkingDirectory ([IO.Path]::GetDirectoryName($exe)) -WindowStyle Normal -PassThru
try {
    $main=[IntPtr]::Zero
    do {
        if ($process.WaitForExit(100)) {throw "The window exited during startup, code $($process.ExitCode)"}
        $process.Refresh()
        $h=$process.MainWindowHandle
        if ($h -eq [IntPtr]::Zero) {continue}
        [uint32]$owner=0
        [void][FoxLaunchCheck]::GetWindowThreadProcessId($h,[ref]$owner)
        if ($owner -ne $process.Id) {continue}
        $list=[FoxLaunchCheck]::GetDlgItem($h,102)
        $search=[FoxLaunchCheck]::GetDlgItem($h,101)
        $refresh=[FoxLaunchCheck]::GetDlgItem($h,103)
        if ($list -ne [IntPtr]::Zero -and $search -ne [IntPtr]::Zero -and
            [FoxLaunchCheck]::IsWindowVisible($h) -and [FoxLaunchCheck]::IsWindowEnabled($refresh)) {
            $main=$h
            break
        }
    } while ($watch.Elapsed.TotalSeconds -lt 45)
    if ($main -eq [IntPtr]::Zero) {throw 'No ready Fox window was found.'}
    $before=[FoxLaunchCheck]::Count($list)
    if ($before -gt 0 -and -not [FoxLaunchCheck]::IsWindowVisible($list)) {throw 'List is not visible.'}
    [FoxLaunchCheck]::Query($search, [Guid]::NewGuid().ToString('N'))
    if ([FoxLaunchCheck]::Count($list) -ne 0) {throw 'Search did not filter the list.'}
    [FoxLaunchCheck]::Query($search,'')
    if ($process.WaitForExit(2800)) {throw "The displayed window crashed, code $($process.ExitCode)"}
    if ([FoxLaunchCheck]::Count($list) -ne $before -or -not [FoxLaunchCheck]::IsWindowVisible($main)) {
        throw 'The list or main window was not restored.'
    }
    Write-Output "Normal launch and search passed. $before visible rows after clearing search. Uptime $($watch.ElapsedMilliseconds) ms."
} finally {
    if (!$process.HasExited) {
        [void]$process.CloseMainWindow()
        if (!$process.WaitForExit(8000)) {throw 'The test window failed to close normally.'}
    }
}
if ($process.ExitCode -ne 0) {throw "Unexpected exit code $($process.ExitCode)"}
Write-Output "Normal close passed. Exit code $($process.ExitCode)."
