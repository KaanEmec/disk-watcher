# What the quick check costs on Windows: 100 checks of the release build with a new history, then 20
# with the largest one. Writes under 4 MB, to a new folder below the one given, and removes it again.
# Use: ./measure.ps1 -Under <folder> -Programs <folder with the two programs> [-FullHistory <test program>]
param(
    [Parameter(Mandatory)] [string] $Under,
    [Parameter(Mandatory)] [string] $Programs,
    [string] $FullHistory
)
$ErrorActionPreference = 'Stop'
Add-Type -Namespace DiskWatcher -Name Native -MemberDefinition @'
[StructLayout(LayoutKind.Sequential)] public struct Memory {
    public uint Size; public uint Faults; public UIntPtr PeakWorkingSet; public UIntPtr WorkingSet;
    public UIntPtr A; public UIntPtr B; public UIntPtr C; public UIntPtr D; public UIntPtr Pagefile; public UIntPtr PeakPagefile;
}
[DllImport("kernel32.dll")] public static extern bool QueryProcessCycleTime(IntPtr process, out ulong cycles);
[DllImport("kernel32.dll")] public static extern bool K32GetProcessMemoryInfo(IntPtr process, ref Memory memory, uint size);
'@
# Processor times come in steps of 15.6 ms, so cycles are counted and divided by the speed of the counter.
$mhz = [Microsoft.Win32.Registry]::GetValue('HKEY_LOCAL_MACHINE\HARDWARE\DESCRIPTION\System\CentralProcessor\0', '~MHz', 0)
$home_ = Join-Path $Under "disk-watcher-measure-$PID"
$env:DISK_WATCHER_HOME = $home_
$env:DISK_WATCHER_TELL = 'file'
$state = Join-Path $home_ 'AppData\Local\disk-watcher'

function Measure-Checks([int] $Count, [string] $What) {
    $cpu = @(); $most = 0
    for ($i = 0; $i -lt $Count; $i++) {
        $p = [Diagnostics.Process]::Start((Join-Path $Programs 'disk-watcher-check.exe'), 'tick')
        $handle = $p.Handle
        $p.WaitForExit()
        if ($p.ExitCode -ne 0) { throw "a check ended with $($p.ExitCode)" }
        $cycles = [uint64] 0
        $memory = New-Object DiskWatcher.Native+Memory
        $memory.Size = [Runtime.InteropServices.Marshal]::SizeOf($memory)
        [void] [DiskWatcher.Native]::QueryProcessCycleTime($handle, [ref] $cycles)
        [void] [DiskWatcher.Native]::K32GetProcessMemoryInfo($handle, [ref] $memory, $memory.Size)
        $cpu += $cycles / $mhz / 1000
        $most = [Math]::Max($most, $memory.PeakWorkingSet.ToUInt64())
    }
    $cpu = $cpu | Sort-Object
    '{0}: {1} checks, CPU median {2:N2} ms, most {3:N2} ms, memory at most {4:N1} MB' -f `
        $What, $Count, $cpu[[int][Math]::Floor(($Count - 1) / 2)], $cpu[-1], ($most / 1MB)
    $written = (Get-Content (Join-Path $state 'history-a.txt') -Raw) -replace '(?s)(\nchecksum [^\n]*\n).*', '$1'
    "  written per check: $($written.Length) bytes"
}

try {
    [void] (New-Item -ItemType Directory $home_)
    & (Join-Path $Programs 'disk-watcher.exe') check | Out-Null
    Measure-Checks 100 'new history'
    if ($FullHistory) {
        & $FullHistory --ignored --exact memory::tests::write_a_full_history | Out-Null
        Measure-Checks 20 '35 days of history'
    }
    'program: {0:N0} KB' -f ((Get-Item (Join-Path $Programs 'disk-watcher-check.exe')).Length / 1KB)
} finally {
    & (Join-Path $Programs 'disk-watcher.exe') uninstall | Out-Null
    foreach ($folder in 'AppData\Local', 'AppData', '.') {
        $path = Join-Path $home_ $folder
        if ((Test-Path $path) -and -not (Get-ChildItem $path -Force)) { Remove-Item $path }
    }
    "left behind: $(Test-Path $home_)"
}
