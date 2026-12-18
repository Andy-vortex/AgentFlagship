# Diagnostic timing (debug/windows-ci-diag only): git worktree add and process start times with
# Defender real-time scanning on, off, and on again. Reports numbers only; restores the setting.
$ErrorActionPreference = 'Stop'
$status = Get-MpComputerStatus
"Defender: AMServiceEnabled=$($status.AMServiceEnabled) AntivirusEnabled=$($status.AntivirusEnabled) RealTimeProtectionEnabled=$($status.RealTimeProtectionEnabled) IsTamperProtected=$($status.IsTamperProtected)"
$pref = Get-MpPreference
"Exclusions: paths=[$($pref.ExclusionPath -join '; ')] processes=[$($pref.ExclusionProcess -join '; ')]"
"TEMP=$env:TEMP  checkout=$env:GITHUB_WORKSPACE"
$wasOn = $status.RealTimeProtectionEnabled

function Stats($name, $ms) {
  $s = $ms | Sort-Object
  $n = $s.Count
  $med = $s[[int][math]::Floor(($n - 1) / 2)]
  $p90 = $s[[int][math]::Floor(($n - 1) * 0.9)]
  "{0,-46} n={1,3} median={2,7:N0} ms  p90={3,7:N0} ms  max={4,7:N0} ms  mean={5,7:N0} ms" -f $name, $n, $med, $p90, $s[-1], (($s | Measure-Object -Average).Average)
}
function Time([scriptblock]$b) { $sw = [Diagnostics.Stopwatch]::StartNew(); & $b | Out-Null; $sw.Stop(); $sw.Elapsed.TotalMilliseconds }

function Measure-Round($label) {
  $root = Join-Path $env:TEMP ("af-def-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
  New-Item -ItemType Directory -Path $root | Out-Null
  $small = Join-Path $root 'small'
  New-Item -ItemType Directory -Path $small | Out-Null
  Push-Location $small
  git init -q -b main 2>$null; git config core.autocrlf false
  1..20 | ForEach-Object { Set-Content -Path "f$_.txt" -Value "file $_" }
  git add -A; git commit -q -m init
  $wt = @(); 1..20 | ForEach-Object { $i = $_; $wt += Time { git worktree add -q -b "b$i" (Join-Path $root "wt$i") HEAD 2>&1 } }
  $rm = @(); 1..20 | ForEach-Object { $i = $_; $rm += Time { git worktree remove --force (Join-Path $root "wt$i") 2>&1 } }
  $ver = @(); 1..30 | ForEach-Object { $ver += Time { git --version } }
  $st = @(); 1..20 | ForEach-Object { $st += Time { git status --porcelain } }
  Pop-Location
  $nd = @(); 1..10 | ForEach-Object { $nd += Time { node -e 0 } }
  Push-Location $env:GITHUB_WORKSPACE
  $big = @(); 1..8 | ForEach-Object { $i = $_; $big += Time { git worktree add -q --detach (Join-Path $root "big$i") HEAD 2>&1 } }
  1..8 | ForEach-Object { git worktree remove --force (Join-Path $root "big$_") 2>&1 | Out-Null }
  Pop-Location
  "--- $label (RealTimeProtectionEnabled=$((Get-MpComputerStatus).RealTimeProtectionEnabled))"
  Stats 'git worktree add (20-file repo in TEMP)' $wt
  Stats 'git worktree remove --force (same)' $rm
  Stats 'git --version' $ver
  Stats 'git status --porcelain (20-file repo)' $st
  Stats 'node -e 0' $nd
  Stats 'git worktree add --detach (AgentFlagship)' $big
  Remove-Item -Recurse -Force $root -ErrorAction SilentlyContinue
}

Measure-Round 'round 1, runner default'
$excl = @($pref.ExclusionPath)
if ($wasOn) {
  Set-MpPreference -DisableRealtimeMonitoring $true
  Start-Sleep -Seconds 3
  Measure-Round 'round 2, real-time monitoring disabled'
  Set-MpPreference -DisableRealtimeMonitoring $false
} else {
  # The runner ships with real-time scanning off and C:\ and D:\ excluded. For the comparison,
  # turn scanning on and lift those exclusions for this step only, then put both back.
  try {
    if ($excl.Count) { Remove-MpPreference -ExclusionPath $excl }
    Set-MpPreference -DisableRealtimeMonitoring $false
    Start-Sleep -Seconds 5
    Measure-Round 'round 2, real-time monitoring ON, no path exclusions'
  } catch { "could not turn scanning on: $($_.Exception.Message)" }
  finally {
    Set-MpPreference -DisableRealtimeMonitoring $true
    if ($excl.Count) { Add-MpPreference -ExclusionPath $excl }
  }
}
Start-Sleep -Seconds 3
Measure-Round 'round 3, runner default restored'
"Restored: RealTimeProtectionEnabled=$((Get-MpComputerStatus).RealTimeProtectionEnabled) exclusions=[$((Get-MpPreference).ExclusionPath -join '; ')]"
