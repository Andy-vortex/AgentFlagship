# What a Windows machine of the CI is busy with while the tests run, one line every few seconds.
#
# Now and then such a machine stands still for half a minute or more, and whatever is running then meets its time
# limit. The log of the tests cannot say whether the disk, the virus scanner or the host was the reason. These lines
# can. They judge nothing: the two steps of ci.yml that call this may fail without the job noticing, and nothing here
# touches the tests, the limits or Defender, whose CPU time is only read.
#
#   ci-sample.ps1 start <folder>   starts the sampler in the background and notes its process in <folder>
#   ci-sample.ps1 stop <folder>    ends that process and prints what it wrote
#   ci-sample.ps1 run <folder>     the sampler itself
#
# Works in Windows PowerShell 5.1 and in PowerShell 7. ASCII only: 5.1 reads a file without a mark in the ANSI code page.
param(
  [Parameter(Mandatory)][ValidateSet('start', 'stop', 'run')][string]$Mode,
  [Parameter(Mandatory)][string]$Folder,
  [int]$Seconds = 3
)
$ErrorActionPreference = 'Stop'
[Threading.Thread]::CurrentThread.CurrentCulture = [Globalization.CultureInfo]::InvariantCulture
$samples = Join-Path $Folder 'samples.csv'
$note = Join-Path $Folder 'sampler.txt'
# Nothing leaves it running for longer than any job may take, should the step that stops it never come.
$MaxMinutes = 60

function Start-Sampler {
  $null = New-Item -ItemType Directory -Force $Folder
  $arguments = '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "{0}" run "{1}" -Seconds {2}' -f $PSCommandPath, $Folder, $Seconds
  # Not with -RedirectStandardOutput: the sampler would then inherit the pipe of the step, which would never end.
  $process = Start-Process powershell -ArgumentList $arguments -WindowStyle Hidden -WorkingDirectory $Folder -PassThru
  # Two different processes can have the same number, one after the other, but not the same start as well.
  Set-Content $note ('{0} {1}' -f $process.Id, $process.StartTime.Ticks) -Encoding ascii
  "sampler $($process.Id), one line every $Seconds s"
  # Which disk gives the files 8.3 names, which some tests look for. Through cmd, so that a refusal fails nothing.
  "tests keep their files in $env:TEMP"
  foreach ($drive in $env:SystemDrive, (Split-Path -Qualifier $Folder) | Select-Object -Unique) { cmd /c "fsutil 8dot3name query $drive 2>&1 & exit /b 0" }
}

function Invoke-Sampler {
  (Get-Process -Id $PID).PriorityClass = 'AboveNormal'
  $paths = @(
    '\Processor(_Total)\% Processor Time', '\System\Processor Queue Length',
    '\Memory\Available MBytes', '\Memory\Modified Page List Bytes', '\Cache\Dirty Pages',
    '\PhysicalDisk(*)\Current Disk Queue Length', '\PhysicalDisk(*)\Disk Read Bytes/sec',
    '\PhysicalDisk(*)\Disk Write Bytes/sec', '\PhysicalDisk(*)\Avg. Disk sec/Write',
    # Defender. Its seconds of CPU are in a column of their own where this process may ask for them; this is always
    # told, in percent of one processor. Where there is no Defender both are empty, and the other counters still come.
    '\Process(MsMpEng)\% Processor Time'
  )
  $stream = [IO.File]::Open($samples, [IO.FileMode]::Create, [IO.FileAccess]::Write, [IO.FileShare]::ReadWrite)
  $out = New-Object IO.StreamWriter $stream
  $out.AutoFlush = $true
  $out.WriteLine('utc,gap_s,cpu_pct,run_queue,free_mb,modified_mb,dirty_mb,disks[name:queue/read_mb_s/write_mb_s/ms_per_write],msmpeng_cpu_s,msmpeng_pct_of_one_cpu,top_cpu_s')
  $clock = [Diagnostics.Stopwatch]::StartNew()
  $last = 0.0
  $before = @{}
  Get-Counter -Counter $paths -SampleInterval $Seconds -Continuous -ErrorAction SilentlyContinue | ForEach-Object {
    $now = $clock.Elapsed.TotalSeconds
    if ($now -gt $MaxMinutes * 60) { exit 0 }
    $value = @{}
    $disks = @{}
    $scanning = ''
    foreach ($s in $_.CounterSamples) {
      if ($s.Path -match '\\physicaldisk\((.+)\)\\(.+)$') {
        if (-not $disks.ContainsKey($Matches[1])) { $disks[$Matches[1]] = @{} }
        $disks[$Matches[1]][$Matches[2]] = $s.CookedValue
      } elseif ($s.Path -match '\\process\(') { $scanning = '{0:0}' -f $s.CookedValue
      } elseif ($s.Path -match '\\([^\\]+)$') { $value[$Matches[1]] = $s.CookedValue }
    }
    $disk = ($disks.Keys | Where-Object { $_ -ne '_total' } | Sort-Object | ForEach-Object {
        $d = $disks[$_]
        '{0}:{1:0}/{2:0.0}/{3:0.0}/{4:0.0}' -f ($_ -replace '[ ,]', ''), $d['current disk queue length'], ($d['disk read bytes/sec'] / 1MB),
          ($d['disk write bytes/sec'] / 1MB), ($d['avg. disk sec/write'] * 1000)
      }) -join ' '
    # CPU seconds of every process that says so, and who used most of them since the line before.
    $after = @{}
    $used = New-Object Collections.ArrayList
    $defender = ''
    foreach ($p in Get-Process -ErrorAction SilentlyContinue) {
      $cpu = $p.CPU
      if ($null -eq $cpu -or $p.Id -eq 0) { continue }
      $after[$p.Id] = $cpu
      if ($p.ProcessName -eq 'MsMpEng') { $defender = '{0:0.0}' -f $cpu }
      $delta = $cpu - $(if ($before.ContainsKey($p.Id)) { $before[$p.Id] } else { 0 })
      if ($before.Count -and $delta -ge 0.1) { $null = $used.Add([pscustomobject]@{ Name = $p.ProcessName; Used = $delta }) }
    }
    $before = $after
    $top = ($used | Sort-Object Used -Descending | Select-Object -First 4 | ForEach-Object { '{0}:{1:0.0}' -f $_.Name, $_.Used }) -join ' '
    $out.WriteLine(('{0},{1:0.0},{2:0},{3:0},{4:0},{5:0},{6:0},{7},{8},{9},{10}' -f [DateTime]::UtcNow.ToString('HH:mm:ss.f'), ($now - $last),
          $value['% processor time'], $value['processor queue length'], $value['available mbytes'],
          ($value['modified page list bytes'] / 1MB), ($value['dirty pages'] * 4096 / 1MB), $disk, $defender, $scanning, $top))
    $last = $now
  }
}

function Stop-Sampler {
  $id, $ticks = (Get-Content $note) -split ' '
  $process = Get-Process -Id $id -ErrorAction SilentlyContinue
  if ($process -and "$($process.StartTime.Ticks)" -eq $ticks) {
    'sampler {0}: used {1:0.0} s of CPU in {2:0} s' -f $id, $process.CPU, ([DateTime]::Now - $process.StartTime).TotalSeconds
    Stop-Process -Id $id -Force
  } else { "sampler ${id}: had ended before" }
  $rows = @(Import-Csv $samples)
  # The first gap is the start of the sampler.
  $slow = @($rows | Select-Object -Skip 1 | Where-Object { [double]$_.gap_s -gt 2 * $Seconds })
  '{0} lines; {1} came more than {2} s after the one before (the sampler itself stood still)' -f $rows.Count, $slow.Count, (2 * $Seconds)
  $slow | ForEach-Object { '  {0} after {1} s' -f $_.utc, $_.gap_s }
  '::group::What the machine was busy with'
  Get-Content $samples
  '::endgroup::'
  # Read only, and last, because it can take a while or fail where Defender is not there.
  $defender = Get-MpComputerStatus
  'Defender: {0}, real-time protection {1}, on-access {2}' -f $defender.AMRunningMode, $defender.RealTimeProtectionEnabled, $defender.OnAccessProtectionEnabled
}

switch ($Mode) {
  'start' { Start-Sampler }
  'run' { Invoke-Sampler }
  'stop' { Stop-Sampler }
}
