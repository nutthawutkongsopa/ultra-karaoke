# Installs, updates and uninstalls the built setup in both modes. For CI: it changes the machine it runs on.
#   packaging\test-setup.ps1 <setup.exe>
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$quiet = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
function Run($exe, $arguments) { (Start-Process $exe $arguments -Wait -PassThru).ExitCode }
function Check($what, $ok) { if (-not $ok) { throw "failed: $what" }; Write-Host "ok: $what" }

foreach ($m in @(
    @('CURRENTUSER', 'HKCU:', "$env:LOCALAPPDATA\Programs\Ultra Karaoke", 'User'),
    @('ALLUSERS', 'HKLM:', "$env:ProgramFiles\Ultra Karaoke", 'Machine'))) {
    $mode, $hive, $dir, $scope = $m
    $key = "$hive\Software\Microsoft\Windows\CurrentVersion\Uninstall\UltraKaraokeSetup_is1"
    $exe = "$dir\ultra-karaoke.exe"
    $path = [Environment]::GetEnvironmentVariable('Path', $scope)

    Check "$mode install" ((Run $Setup (@("/$mode") + $quiet)) -eq 0)
    Check "$mode in Settings > Apps" (Test-Path $key)
    Check "$mode setup.ini" ((Get-Content "$dir\setup.ini") -contains "mode=$($mode.ToLower())")
    Check "$mode on PATH" (([Environment]::GetEnvironmentVariable('Path', $scope) -split ';') -contains $dir)

    # yt-dlp must find the ffmpeg beside it, with neither on PATH
    $old, $env:Path = $env:Path, "$env:SystemRoot\System32"
    $tools = & "$dir\yt-dlp.exe" --ignore-config -v 2>&1 | Out-String
    $env:Path = $old
    $global:LASTEXITCODE = 0 # it ends with an error: there is nothing to download
    Check "$mode ffmpeg and yt-dlp" ($tools -match 'exe versions: ffmpeg \d')

    # loads with what is beside it (another process: a loaded DLL could not be uninstalled)
    $load = "try { [void][Runtime.InteropServices.NativeLibrary]::Load('$dir\libmpv-2.dll'); exit 0 } catch { Write-Host `$_; exit 1 }"
    pwsh -NoProfile -Command $load
    Check "$mode libmpv loads" ($LASTEXITCODE -eq 0)

    # update over a running program (ping stands in for the player: no screen or sound here)
    $size = (Get-Item $exe).Length
    Copy-Item "$env:SystemRoot\System32\PING.EXE" $exe -Force
    $running = Start-Process $exe '-n', '600', '127.0.0.1' -PassThru -WindowStyle Hidden
    Check "$mode update" ((Run $Setup (@("/$mode", "`"/DIR=$dir`"") + $quiet)) -eq 0)
    Check "$mode exe replaced, old one still runs" ((Get-Item $exe).Length -eq $size -and -not $running.HasExited)
    $running | Stop-Process -Force; $running.WaitForExit()

    Run "$dir\unins000.exe" $quiet | Out-Null
    for ($i = 0; $i -lt 40 -and (Test-Path $dir); $i++) { Start-Sleep -Milliseconds 250 }
    Check "$mode uninstall" (-not (Test-Path $dir) -and -not (Test-Path $key))
    Check "$mode PATH as before" ([Environment]::GetEnvironmentVariable('Path', $scope).TrimEnd(';') -eq "$path".TrimEnd(';'))
}
