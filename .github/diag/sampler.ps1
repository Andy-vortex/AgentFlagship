# Diagnostic process sampler (debug/windows-ci-diag only). Every 3 s writes one CSV row per
# node / conhost / OpenConsole / git / cmd / bash / sh process, plus a _total row.
param([string]$Out)
"t,name,pid,ppid,handles,wsMiB,created" | Set-Content -Path $Out -Encoding utf8
$filter = "Name='node.exe' OR Name='conhost.exe' OR Name='OpenConsole.exe' OR Name='git.exe' OR Name='cmd.exe' OR Name='bash.exe' OR Name='sh.exe' OR Name='git-remote-https.exe'"
while ($true) {
  $t = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
  $rows = @()
  try {
    foreach ($p in (Get-CimInstance Win32_Process -Filter $filter)) {
      $rows += "$t,$($p.Name),$($p.ProcessId),$($p.ParentProcessId),$($p.HandleCount),$([int]($p.WorkingSetSize/1MB)),$($p.CreationDate.ToUniversalTime().ToString('o'))"
    }
    $all = Get-Process
    $h = ($all | Measure-Object -Property HandleCount -Sum).Sum
    $cpu = (Get-CimInstance Win32_PerfFormattedData_PerfOS_Processor -Filter "Name='_Total'").PercentProcessorTime
    $rows += "$t,_total,$($all.Count),0,$h,$cpu,"
  } catch { $rows += "$t,_error,0,0,0,0,$($_.Exception.Message -replace ',',';')" }
  Add-Content -Path $Out -Value $rows -Encoding utf8
  Start-Sleep -Seconds 3
}
