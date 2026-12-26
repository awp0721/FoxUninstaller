# Launch only the built Fox Uninstaller window. Never send an uninstall or cleanup command.
[CmdletBinding()]
param(
    [string]$Path = (Join-Path $PSScriptRoot '..\dist\FoxUninstaller.exe'),
    [switch]$TestUpdates,
    [switch]$TestComparison,
    [switch]$TestReceipts
)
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
    public static int ScrollAndReturn(IntPtr list, int count) {
        int page = Message(list, 0x1028, null); // LVM_GETCOUNTPERPAGE
        if (count <= page || page <= 0) return 0;
        UIntPtr result;
        if (Send(list, 0x1013, new UIntPtr((uint)(count - 1)), null, 2, 4000, out result) == IntPtr.Zero)
            throw new Exception("Cannot scroll to the final row");
        int first = Message(list, 0x1027, null); // LVM_GETTOPINDEX
        if (first <= 0 || Send(list, 0x1013, UIntPtr.Zero, null, 2, 4000, out result) == IntPtr.Zero ||
            Message(list, 0x1027, null) != 0 || Count(list) != count)
            throw new Exception("List did not scroll and return to its original position");
        return first;
    }
    public static void Query(IntPtr edit, string text) {
        if(Message(edit, 0x000C, text) == 0) throw new Exception("Cannot change search text");
    }
    [DllImport("user32.dll")] private static extern IntPtr GetWindow(IntPtr h, uint cmd);
    [DllImport("user32.dll")] private static extern bool PostMessageW(IntPtr h, uint msg, UIntPtr wp, IntPtr lp);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetWindowTextW(IntPtr h, System.Text.StringBuilder text, int count);
    public static string ReadReviewDialog(IntPtr main, uint pid, uint command) {
        // CHECK_UPDATE, CHANGELOG, COMPARE or RECEIPTS. Never activate a dialog action.
        if (command != 134u && command != 135u && command != 137u && command != 139u)
            throw new ArgumentOutOfRangeException("command");
        uint owner;
        if (GetWindowThreadProcessId(main, out owner) == 0 || owner != pid ||
            !PostMessageW(main, 0x111, new UIntPtr(command), IntPtr.Zero))
            throw new Exception("Could not request review dialog.");
        var timer = System.Diagnostics.Stopwatch.StartNew();
        while (timer.Elapsed.TotalSeconds < 50) {
            System.Threading.Thread.Sleep(60);
            var d = GetWindow(main, 6); // GW_ENABLEDPOPUP
            if (d == main || d == IntPtr.Zero || !IsWindowVisible(d) ||
                GetWindowThreadProcessId(d, out owner) == 0 || owner != pid) continue;
            var list = GetDlgItem(d, 301);
            var body = GetDlgItem(d, 302);
            if (list == IntPtr.Zero || body == IntPtr.Zero) continue;
            try {
                var title = new System.Text.StringBuilder(256);
                GetWindowTextW(d, title, title.Capacity);
                int n = Message(list, 0x18B, null); // LB_GETCOUNT
                if (n < 1 || Message(body, 0xE, null) < 1 ||
                    title.ToString().StartsWith("\u65e0\u6cd5") ||
                    (command == 135u && IsWindowVisible(GetDlgItem(d, 304))) ||
                    (command == 139u && (!title.ToString().StartsWith("\u5378\u8f7d\u56de\u6267") ||
                        GetDlgItem(d, 307) == IntPtr.Zero || IsWindowVisible(GetDlgItem(d,305)))) ||
                    (command == 137u && (!title.ToString().StartsWith("\u5b89\u88c5\u5bf9\u6bd4") ||
                        GetDlgItem(d, 307) == IntPtr.Zero)))
                    throw new Exception("Dialog check failed: " + title);
                return title + " (" + n + " entries)";
            } finally {
                PostMessageW(d, 0x10, UIntPtr.Zero, IntPtr.Zero);
                for (int i = 0; i < 80 && !IsWindowEnabled(main); i++)
                    System.Threading.Thread.Sleep(25);
            }
        }
        throw new Exception("Review dialog did not open.");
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
    if ($TestReceipts) {
        $lastPage = [FoxLaunchCheck]::ScrollAndReturn($list,$before)
        Write-Output "List scroll passed. Last page index $lastPage, returned to the first row."
        [FoxLaunchCheck]::ReadReviewDialog($main,$process.Id,139)
    }
    if ($TestComparison) {
        [FoxLaunchCheck]::ReadReviewDialog($main,$process.Id,137)
    }
    if ($TestUpdates) {
        [FoxLaunchCheck]::ReadReviewDialog($main,$process.Id,134)
        [FoxLaunchCheck]::ReadReviewDialog($main,$process.Id,135)
    }
} finally {
    if (!$process.HasExited) {
        [void]$process.CloseMainWindow()
        if (!$process.WaitForExit(8000)) {throw 'The test window failed to close normally.'}
    }
}
if ($process.ExitCode -ne 0) {throw "Unexpected exit code $($process.ExitCode)"}
Write-Output "Normal close passed. Exit code $($process.ExitCode)."
