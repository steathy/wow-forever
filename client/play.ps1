<#
.SYNOPSIS
  Starts the WoW Forever client against your own server. Windows PowerShell 5.1; no administrator rights.
.DESCRIPTION
  Client 1.60.1.71427 contacts its login portal only when the portal name resolves to this PC (127.0.0.1); a portal on
  a LAN address is never contacted. This script:
   1. writes WTF\ForeverLauncher.wtf (a copy of Config.wtf with SET portal, and the display mode when asked) and starts
      the game with -config ForeverLauncher.wtf; Config.wtf itself is not changed;
   2. runs a plain TCP relay on 127.0.0.1 for the login ports (1119 and 8081) to the server while the game runs.
  The world connection goes to the server directly (the realm's address). The portal name must resolve to 127.0.0.1
  (hosts line "127.0.0.1 trinity.actual.battle.net", or a Pi-hole record); the script checks this first.
.EXAMPLE
  .\play.ps1 -Client "C:\Program Files (x86)\World of Warcraft" -Server 192.0.2.10 -CheckOnly
.EXAMPLE
  .\play.ps1 -Client "C:\Program Files (x86)\World of Warcraft" -Server 192.0.2.10 -Windowed -WindowSize 1600x900
#>
[CmdletBinding()]
param(
  [string]$Client,                                 # the World of Warcraft folder (holds _forever_), or _forever_ itself
  [Parameter(Mandatory = $true)][string]$Server,   # the server's address (SERVER_ADDRESS)
  [string]$Portal = 'trinity.actual.battle.net',
  [switch]$Windowed,                               # play in a window (gxMaximize 0)
  [string]$WindowSize,                             # with -Windowed: e.g. 1600x900 (gxWindowedResolution)
  [switch]$Fullscreen,                             # back to full screen (gxMaximize 1)
  [switch]$RelayOnly,                              # run only the relay (start the game another way); Ctrl+C ends it
  [switch]$CheckOnly                               # print what would happen; start and write nothing
)
$ErrorActionPreference = 'Stop'
$LoginPorts = @(1119, 8081)   # bnetserver: login (bnet) and login REST

if ($Server -notmatch '^[A-Za-z0-9.-]+$') { throw "Server '$Server' is not a host name or IPv4 address." }
if ($Portal -notmatch '^[A-Za-z0-9.-]+\.actual\.battle\.net$') { throw "Portal '$Portal' must be a name under actual.battle.net." }
if ($Windowed -and $Fullscreen) { throw 'Use -Windowed or -Fullscreen, not both.' }
if ($WindowSize -and -not $Windowed) { throw '-WindowSize needs -Windowed.' }
if ($WindowSize -and $WindowSize -notmatch '^\d{3,5}x\d{3,5}$') { throw "Window size '$WindowSize' must look like 1600x900." }
if (-not $RelayOnly -and -not $Client) { throw 'Give -Client "<World of Warcraft folder>" (or use -RelayOnly).' }

function Get-IPv4([string]$name) {
  @(try { [System.Net.Dns]::GetHostAddresses($name) | Where-Object { $_.AddressFamily -eq 'InterNetwork' } | ForEach-Object { $_.IPAddressToString } } catch { })
}
$serverIps = Get-IPv4 $Server
if (-not $serverIps) { throw "Server '$Server' does not resolve." }
if (@($serverIps | Where-Object { $_ -like '127.*' }).Count -gt 0) { throw "Server '$Server' is this PC's loopback address: give the server's own address." }
$portalIps = Get-IPv4 $Portal

# --- game folder and client config -------------------------------------------------------------------------------------------------
function Set-Cvar([string[]]$all, [string]$name, [string]$value) {
  $line = 'SET ' + $name + ' "' + $value + '"'
  $seen = $false
  foreach ($l in $all) { if ($l -like "SET $name *") { $line; $seen = $true } else { $l } }
  if (-not $seen) { $line }
}
$utf8 = New-Object System.Text.UTF8Encoding $false
if (-not $RelayOnly) {
  $gameDir = $null
  foreach ($d in @($Client, (Join-Path $Client '_forever_'))) { if (Test-Path -LiteralPath (Join-Path $d 'Wow.exe')) { $gameDir = $d; break } }
  if (-not $gameDir) { throw "Wow.exe not found in '$Client' or in its _forever_ folder." }
  $wtfDir = Join-Path $gameDir 'WTF'
  $wtf = Join-Path $wtfDir 'ForeverLauncher.wtf'
  $cfg = Join-Path $wtfDir 'Config.wtf'
  $lines = @()
  if (Test-Path -LiteralPath $wtf) { $lines = @([System.IO.File]::ReadAllLines($wtf, $utf8)) }
  elseif (Test-Path -LiteralPath $cfg) { $lines = @([System.IO.File]::ReadAllLines($cfg, $utf8)) }
  $lines = @(Set-Cvar $lines 'portal' $Portal)
  if ($Windowed) {
    $lines = @(Set-Cvar $lines 'gxMaximize' '0')
    if ($WindowSize) { $lines = @(Set-Cvar $lines 'gxWindowedResolution' $WindowSize) }
  }
  if ($Fullscreen) { $lines = @(Set-Cvar $lines 'gxMaximize' '1') }
}

$display = if ($Windowed) { 'window' + $(if ($WindowSize) { " $WindowSize" } else { '' }) } elseif ($Fullscreen) { 'full screen' } else { 'as the game last saved it' }
if ($RelayOnly) { Write-Host 'Game:    not started (-RelayOnly)' } else { Write-Host "Game:    $(Join-Path $gameDir 'Wow.exe')"; Write-Host "Display: $display" }
Write-Host "Portal:  $Portal -> $(if ($portalIps) { $portalIps -join ', ' } else { 'does not resolve' })"
Write-Host "Relay:   127.0.0.1:$($LoginPorts -join ',') -> $Server"
if ($portalIps -notcontains '127.0.0.1') {
  $msg = "$Portal must resolve to 127.0.0.1 on this PC. As administrator, add this line to $env:SystemRoot\System32\drivers\etc\hosts:  127.0.0.1 $Portal  (or point a Pi-hole Local DNS record for it at 127.0.0.1)."
  if ($CheckOnly) { Write-Warning $msg } else { throw $msg }
}
if ($CheckOnly) { Write-Host 'Check only: nothing started, nothing written.'; return }
if (-not $RelayOnly -and (Get-Process -Name Wow -ErrorAction SilentlyContinue)) { throw 'The game is already running: close it first, or use -RelayOnly.' }

# --- relay -------------------------------------------------------------------------------------------------------------------------
$relaySource = @'
using System;
using System.Collections.Generic;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Threading;
using System.Threading.Tasks;

public static class ForeverRelay
{
    static readonly List<TcpListener> Listeners = new List<TcpListener>();
    static int connections;
    public static int Connections { get { return connections; } }
    public static string LastError = "";

    public static void Add(string server, int localPort, int remotePort)
    {
        TcpListener l = new TcpListener(IPAddress.Loopback, localPort);
        l.ExclusiveAddressUse = true;
        l.Start();
        lock (Listeners) { Listeners.Add(l); }
        AcceptLoop(l, server, remotePort);
    }

    public static void Stop()
    {
        lock (Listeners) { foreach (TcpListener l in Listeners) { try { l.Stop(); } catch { } } Listeners.Clear(); }
    }

    static async void AcceptLoop(TcpListener l, string server, int port)
    {
        while (true)
        {
            TcpClient c;
            try { c = await l.AcceptTcpClientAsync().ConfigureAwait(false); }
            catch { return; }   // listener stopped
            Pipe(c, server, port);
        }
    }

    static async void Pipe(TcpClient c, string server, int port)
    {
        Interlocked.Increment(ref connections);
        TcpClient s = new TcpClient();
        try
        {
            c.NoDelay = true; s.NoDelay = true;
            await s.ConnectAsync(server, port).ConfigureAwait(false);
            NetworkStream a = c.GetStream(), b = s.GetStream();
            await Task.WhenAll(Copy(a, b, s), Copy(b, a, c)).ConfigureAwait(false);
        }
        catch (Exception e) { LastError = port + ": " + e.Message; }
        finally { try { c.Close(); } catch { } try { s.Close(); } catch { } }
    }

    static async Task Copy(Stream from, Stream to, TcpClient toEnd)
    {
        try { await from.CopyToAsync(to, 65536).ConfigureAwait(false); } catch { }
        try { toEnd.Client.Shutdown(SocketShutdown.Send); } catch { }
    }
}
'@
if (-not ('ForeverRelay' -as [type])) {
  # the C# compiler warns about LIB folders that no longer exist, which ErrorActionPreference Stop turns into an error
  $savedLib = $env:LIB
  $env:LIB = (@($env:LIB -split ';') | Where-Object { $_ -and (Test-Path -LiteralPath $_) }) -join ';'
  try { Add-Type -TypeDefinition $relaySource } finally { $env:LIB = $savedLib }
}
foreach ($p in $LoginPorts) {
  try { [ForeverRelay]::Add($Server, $p, $p) }
  catch { [ForeverRelay]::Stop(); throw "Port $p on 127.0.0.1 is in use (is the WoW Forever launcher or another relay running?). Close it and try again." }
}

$script:seen = 0
$script:lastError = ''
function Show-Relay {
  $n = [ForeverRelay]::Connections
  if ($n -gt 0 -and $script:seen -eq 0) { Write-Host 'The game connected through the relay.' -ForegroundColor Green }
  $script:seen = $n
  $e = [ForeverRelay]::LastError
  if ($e -and $e -ne $script:lastError) { Write-Host "Relay: could not reach $Server on port $e" -ForegroundColor Yellow; $script:lastError = $e }
}

try {
  if ($RelayOnly) {
    Write-Host 'Relay running. Start the game now; press Ctrl+C here when you are done.'
    while ($true) { Show-Relay; Start-Sleep -Seconds 1 }
  } else {
    New-Item -ItemType Directory -Force -Path $wtfDir | Out-Null
    [System.IO.File]::WriteAllLines($wtf, [string[]]$lines, $utf8)
    $proc = Start-Process -FilePath (Join-Path $gameDir 'Wow.exe') -ArgumentList '-config', 'ForeverLauncher.wtf' -WorkingDirectory $gameDir -PassThru
    Write-Host "Game started (process $($proc.Id)). Keep this window open while you play: the login goes through it."
    while (-not $proc.HasExited) { Show-Relay; Start-Sleep -Seconds 1 }
    Write-Host 'The game was closed.'
  }
} finally {
  [ForeverRelay]::Stop()
}
