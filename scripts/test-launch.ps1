# Launch only the built Fox Uninstaller window. Never send an uninstall or cleanup command.
[CmdletBinding()]
param(
    [string]$Path = (Join-Path $PSScriptRoot '..\dist\FoxUninstaller.exe'),
    [switch]$TestSelection,
    [switch]$TestUpdates,
    [switch]$TestComparison,
    [switch]$TestReceipts,
    [switch]$TestLookup,
    [switch]$TestLedger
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
    [DllImport("user32.dll", EntryPoint="SendMessageTimeoutW", ExactSpelling=true, CharSet=CharSet.Unicode)]
    private static extern IntPtr ReadText(IntPtr h, uint msg, UIntPtr wp, System.Text.StringBuilder lp, uint flags, uint timeout, out UIntPtr result);
    private static int Message(IntPtr h, uint msg, string value) {
        UIntPtr result;
        if (h == IntPtr.Zero || Send(h, msg, UIntPtr.Zero, value, 2, 4000, out result) == IntPtr.Zero)
            throw new Exception("No response from test window");
        return (int)result.ToUInt64();
    }
    public static int Count(IntPtr list) {return Message(list, 0x1004, null);}
    [DllImport("user32.dll")] private static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32.dll", EntryPoint="SendMessageTimeoutW", ExactSpelling=true)]
    private static extern IntPtr Mouse(IntPtr h, uint msg, UIntPtr buttons, IntPtr point, uint flags, uint timeout, out UIntPtr result);
    public static void TestSelection(IntPtr main, IntPtr list, uint expectedPid) {
        uint owner;
        if (GetWindowThreadProcessId(list, out owner) == 0 || owner != expectedPid ||
            GetDlgItem(main, 102) != list || Message(list, 0x1032, null) != 0)
            throw new Exception("Expected the test process's unselected list");
        uint dpi = GetDpiForWindow(list);
        if (dpi == 0) throw new Exception("Cannot determine list DPI");
        // Exercise the name and checkbox separately. No activation or command messages.
        foreach (int x in new int[] { 110, 22 }) {
            IntPtr point = new IntPtr((int)((18 * dpi / 96) << 16) | (int)(x * dpi / 96));
            foreach (int expected in new int[] { 1, 0 }) {
                UIntPtr result;
                if (Mouse(list, 0x201, new UIntPtr(1u), point, 2, 4000, out result) == IntPtr.Zero ||
                    Mouse(list, 0x202, UIntPtr.Zero, point, 2, 4000, out result) == IntPtr.Zero ||
                    Message(list, 0x1032, null) != expected ||
                    IsWindowEnabled(GetDlgItem(main, 111)) != (expected == 1))
                    throw new Exception("Row toggle or Details state failed at x=" + x);
            }
        }
    }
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
    private static void CheckLookup(IntPtr d, IntPtr body, string title) {
        var input = GetDlgItem(d, 308);
        var search = GetDlgItem(d, 309);
        if (!title.StartsWith("\u8def\u5f84\u53cd\u67e5") || !IsWindowVisible(input) ||
            !IsWindowVisible(search) || IsWindowVisible(GetDlgItem(d, 305)))
            throw new Exception("Unexpected path lookup controls.");
        string path = @"C:\FoxLookup-" + Guid.NewGuid().ToString("N") + @"\sample.exe";
        Query(input, path);
        if (!IsWindowEnabled(search) || !PostMessageW(d, 0x111, new UIntPtr(309u), search))
            throw new Exception("Cannot start the read-only lookup.");
        var text = new System.Text.StringBuilder(4096);
        for (int i = 0; i < 200; i++) {
            System.Threading.Thread.Sleep(50);
            UIntPtr count;
            if (ReadText(body, 0xD, new UIntPtr((uint)text.Capacity), text, 2, 4000, out count) == IntPtr.Zero)
                throw new Exception("Cannot read the path lookup result.");
            if (!text.ToString().Contains(path)) continue;
            if (IsWindowEnabled(GetDlgItem(d, 304)) || IsWindowEnabled(GetDlgItem(d, 307)) ||
                IsWindowVisible(GetDlgItem(d, 310)))
                throw new Exception("A missing path exposed an unexpected action.");
            return;
        }
        throw new Exception("No result for the test path.");
    }
    public static void TestLedger(IntPtr main, IntPtr list, uint pid) {
        uint owner;
        if (GetWindowThreadProcessId(main, out owner) == 0 || owner != pid ||
            GetDlgItem(main, 102) != list || Message(list, 0x1032, null) != 0 ||
            !IsWindowEnabled(GetDlgItem(main, 148))) throw new Exception("Unexpected test list state.");
        uint dpi = GetDpiForWindow(list);
        IntPtr point = new IntPtr((int)((18 * dpi / 96) << 16) | (int)(22 * dpi / 96));
        Action toggle = () => {
            UIntPtr result;
            if (Mouse(list, 0x201, new UIntPtr(1u), point, 2, 4000, out result) == IntPtr.Zero ||
                Mouse(list, 0x202, UIntPtr.Zero, point, 2, 4000, out result) == IntPtr.Zero)
                throw new Exception("Cannot toggle first row.");
        };
        toggle();
        if (Message(list, 0x1032, null) != 1 ||
            !PostMessageW(main, 0x111, new UIntPtr(148u), GetDlgItem(main, 148)))
            throw new Exception("Cannot open the space report.");
        IntPtr dialog = IntPtr.Zero;
        bool ready = false;
        try {
            var timer = System.Diagnostics.Stopwatch.StartNew();
            // A single app can have several large folders. The worker bounds the whole run at two minutes.
            while (timer.Elapsed.TotalSeconds < 130) {
                System.Threading.Thread.Sleep(60);
                var d = GetWindow(main, 6);
                if (d == main || d == IntPtr.Zero || !IsWindowVisible(d) ||
                    GetWindowThreadProcessId(d, out owner) == 0 || owner != pid ||
                    GetDlgItem(d, 406) == IntPtr.Zero) continue;
                dialog = d;
                var title = new System.Text.StringBuilder(128);
                GetWindowTextW(d, title, title.Capacity);
                if (!title.ToString().StartsWith("\u7a7a\u95f4\u8d26\u672c"))
                    throw new Exception("Unexpected space report window.");
                if (Message(GetDlgItem(d, 406), 0x18B, null) == 1 &&
                    Message(GetDlgItem(d, 408), 0xE, null) > 0 &&
                    IsWindowVisible(GetDlgItem(d, 401)) && IsWindowVisible(GetDlgItem(d, 414))) {
                    ready = true;
                    break;
                }
            }
            if (!ready)
                throw new Exception("The selected app did not appear in the space report.");
        } finally {
            if (dialog != IntPtr.Zero) PostMessageW(dialog, 0x10, UIntPtr.Zero, IntPtr.Zero);
            for (int i = 0; i < 100 && !IsWindowEnabled(main); i++) System.Threading.Thread.Sleep(25);
        }
        if (!IsWindowEnabled(main) || Message(list, 0x1032, null) != 1)
            throw new Exception("Space report did not preserve selection.");
        toggle();
        if (Message(list, 0x1032, null) != 0) throw new Exception("Could not clear selection.");
    }
    public static string ReadReviewDialog(IntPtr main, uint pid, uint command) {
        // CHECK_UPDATE, CHANGELOG, COMPARE, RECEIPTS or LOOKUP. No destructive commands.
        if (command != 134u && command != 135u && command != 137u && command != 139u && command != 141u)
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
                if (command == 141u) CheckLookup(d, body, title.ToString());
                int n = Message(list, 0x18B, null); // LB_GETCOUNT
                if (n < 1 || Message(body, 0xE, null) < 1 ||
                    (command == 141u && n != 1) ||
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
$process=Start-Process -FilePath $exe -ArgumentList '--no-elevate' -WorkingDirectory ([IO.Path]::GetDirectoryName($exe)) -WindowStyle Normal -PassThru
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
    $ready=$watch.ElapsedMilliseconds
    if ($before -gt 0 -and -not [FoxLaunchCheck]::IsWindowVisible($list)) {throw 'List is not visible.'}
    [FoxLaunchCheck]::Query($search, [Guid]::NewGuid().ToString('N'))
    if ([FoxLaunchCheck]::Count($list) -ne 0) {throw 'Search did not filter the list.'}
    [FoxLaunchCheck]::Query($search,'')
    if ($process.WaitForExit(2800)) {throw "The displayed window crashed, code $($process.ExitCode)"}
    if ([FoxLaunchCheck]::Count($list) -ne $before -or -not [FoxLaunchCheck]::IsWindowVisible($main)) {
        throw 'The list or main window was not restored.'
    }
    Write-Output "Normal launch and search passed. Ready by $ready ms. $before visible rows after clearing search."
    if ($TestSelection -and $before -gt 0) {
        [FoxLaunchCheck]::TestSelection($main,$list,$process.Id)
        Write-Output 'Row and checkbox selection, deselection and Details state passed.'
    }
    if ($TestReceipts) {
        $lastPage = [FoxLaunchCheck]::ScrollAndReturn($list,$before)
        Write-Output "List scroll passed. Last page index $lastPage, returned to the first row."
        [FoxLaunchCheck]::ReadReviewDialog($main,$process.Id,139)
    }
    if ($TestComparison) {
        [FoxLaunchCheck]::ReadReviewDialog($main,$process.Id,137)
    }
    if ($TestLookup) {
        [FoxLaunchCheck]::ReadReviewDialog($main,$process.Id,141)
        if ([FoxLaunchCheck]::Count($list) -ne $before) {throw 'Lookup changed the visible app list.'}
    }
    if ($TestLedger -and $before -gt 0) {
        [FoxLaunchCheck]::TestLedger($main,$list,$process.Id)
        Write-Output 'Space report for one selected app, details, close and deselection passed.'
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
