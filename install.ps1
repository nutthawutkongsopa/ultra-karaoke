# Ultra Karaoke installer (Windows x64):
#   irm https://raw.githubusercontent.com/nutthawutkongsopa/ultra-karaoke/master/install.ps1 | iex
# Downloads the latest setup and runs it without questions: only for the current user (no admin), or, when
# Ultra Karaoke is already installed, the way it was installed. Uninstall from Settings > Apps.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue' # Invoke-WebRequest is much slower with the progress bar

if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { throw "Only x64 builds are published (this is $env:PROCESSOR_ARCHITECTURE)." }

$setup = Join-Path $env:TEMP ("ultra-karaoke-setup-" + [guid]::NewGuid() + '.exe')
try {
    $url = 'https://github.com/nutthawutkongsopa/ultra-karaoke/releases/latest/download/ultra-karaoke-setup-x86_64.exe'
    Write-Host "==> Downloading $url" -ForegroundColor Cyan
    Invoke-WebRequest $url -OutFile $setup -UseBasicParsing
    Write-Host '==> Installing' -ForegroundColor Cyan
    $p = Start-Process $setup '/SILENT', '/NORESTART' -Wait -PassThru
    if ($p.ExitCode) { throw "Setup failed (exit code $($p.ExitCode))." }
} finally {
    Remove-Item $setup -Force -ErrorAction SilentlyContinue
}
if (-not (Get-Command ffmpeg -ErrorAction SilentlyContinue)) { Write-Warning 'ffmpeg not found: Utils and Video need it (winget install ffmpeg)' }
Write-Host '==> Done. Ultra Karaoke is in the Start menu. Press F12 in the program to add your song folders and SoundFont.' -ForegroundColor Cyan
