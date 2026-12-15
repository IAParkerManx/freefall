<#
.SYNOPSIS
  Freefall on Windows in one command: installs the brain, builds the Windows
  client, starts the brain on loopback, and runs one request.

.EXAMPLE
  .\scripts\windows\freefall.ps1 -Text "open the File menu" -Provider openrouter:anthropic/claude-haiku-5.5
  .\scripts\windows\freefall.ps1 -Text "press Save" -Mode background -Private notepad
  .\scripts\windows\freefall.ps1 -Demo        # scripted model, no key, dry run

  Dry-run is the default: it plans on your real screen and clicks nothing.
  Esc twice stops everything; touching the mouse or keyboard pauses the agent.
#>
param(
  [string]$Text = "show me a dry run",
  [ValidateSet("dry-run", "background", "drive")][string]$Mode = "dry-run",
  [string]$Private,
  [string]$Provider,
  [string]$Decider,
  [int]$Display = 1,
  [int]$Seconds = 60,
  [int]$Port = 8765,
  [switch]$Demo
)
$ErrorActionPreference = "Stop"
$Root = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$Py = Join-Path $Root ".venv\Scripts\python.exe"
$Brain = Join-Path $Root ".venv\Scripts\freefall.exe"
$Client = Join-Path $Root "clients\target\release\freefall-windows.exe"

if (-not (Test-Path $Py)) {
  Write-Host "Installing the Freefall brain in .venv (Python 3.11 or later)..."
  py -3 -m venv (Join-Path $Root ".venv")
  & $Py -m pip install --quiet --disable-pip-version-check -e "$Root"
}
if (-not (Test-Path $Client)) {
  if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "Rust is needed to build the Windows client: install it from https://rustup.rs and run this again."
  }
  Write-Host "Building the Windows client..."
  cargo build --locked --release --manifest-path (Join-Path $Root "clients\Cargo.toml") -p freefall-windows
}

$serve = @("serve", "--host", "127.0.0.1", "--port", "$Port")
if ($Demo) { $serve += @("--provider", "fake:demo", "--decider", "local") }
elseif ($Provider) { $serve += @("--provider", $Provider) }
if ($Decider) { $serve += @("--decider", $Decider) }

Write-Host "Starting the brain on ws://127.0.0.1:$Port ..."
$brainProc = Start-Process -FilePath $Brain -ArgumentList $serve -PassThru -NoNewWindow
try {
  $deadline = (Get-Date).AddSeconds(20)
  while ((Get-Date) -lt $deadline) {
    if (Test-NetConnection -ComputerName 127.0.0.1 -Port $Port -InformationLevel Quiet -WarningAction SilentlyContinue) { break }
    Start-Sleep -Milliseconds 300
  }
  $clientArgs = @("--brain", "ws://127.0.0.1:$Port/v1/session", "--text", $Text, "--mode", $Mode, "--display", "$Display", "--seconds", "$Seconds")
  if ($Private) { $clientArgs += @("--private", $Private) }
  & $Client @clientArgs
} finally {
  Stop-Process -Id $brainProc.Id -ErrorAction SilentlyContinue
}
