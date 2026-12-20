<#
.SYNOPSIS
  Builds WoWForeverLauncher.exe (release) for Windows x64, and for Windows ARM64 when the MSVC ARM64 build tools
  and the Rust target are installed. Prints each exe's size.
.EXAMPLE
  powershell -ExecutionPolicy Bypass -File client\launcher\build.ps1
#>
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
  $cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
  if (Test-Path -LiteralPath (Join-Path $cargoBin 'cargo.exe')) { $env:Path = "$cargoBin;$env:Path" }
  else { throw 'cargo was not found: install Rust with rustup (https://rustup.rs), then run this script again.' }
}

function Build([string]$target) {
  # through cmd, so cargo's progress lines on stderr never become PowerShell errors
  & cmd /c "cargo build --release --locked --target $target 2>&1"
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed for $target" }
  $exe = Join-Path $PSScriptRoot "target\$target\release\WoWForeverLauncher.exe"
  '{0}: {1:N0} bytes  {2}' -f $target, (Get-Item -LiteralPath $exe).Length, $exe
}

Build 'x86_64-pc-windows-msvc'

$arm = 'aarch64-pc-windows-msvc'
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = if (Test-Path -LiteralPath $vswhere) { & $vswhere -latest -products * -property installationPath } else { $null }
$armTools = $vs -and (Test-Path (Join-Path $vs 'VC\Tools\MSVC\*\lib\arm64\libcmt.lib'))
$armTarget = @(& cmd /c 'rustup target list --installed 2>&1') -contains $arm
if ($armTools -and $armTarget) { Build $arm }
else { "${arm}: skipped (needs the Visual Studio component 'MSVC ARM64 build tools' and 'rustup target add $arm')" }
