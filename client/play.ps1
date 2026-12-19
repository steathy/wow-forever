<#
.SYNOPSIS
  Starts the WoW Forever client against your own server. Windows PowerShell 5.1 (64-bit); no administrator rights.
.DESCRIPTION
  Client 1.60.1.71427 needs two things that this script provides while the game runs:
   1. Login relay. The client contacts its login portal only when the portal name resolves to this PC (127.0.0.1); a
      portal on a LAN address is never contacted. The script relays 127.0.0.1:1119 and 8081 (login and login REST) to
      the server. The world connection goes to the server directly (the realm's address).
   2. Server key. The world server signs its handshake with the server's key. The client checks it against a table of
      12 public keys (12 records of 40 bytes: number 1-12, 32-byte key, flag, padding) that it builds in memory when you
      press Log in. The script finds that table in the running game and writes the server's public key into the record
      of the server's region group (8). Nothing on disk is changed.
  It writes WTF\ForeverLauncher.wtf (a copy of Config.wtf with SET portal, and the display mode when asked) and starts
  the game with -config ForeverLauncher.wtf; Config.wtf itself is not changed. The portal name must resolve to 127.0.0.1
  (hosts line "127.0.0.1 trinity.actual.battle.net", or a Pi-hole record); the script checks this first. If the first
  login fails because the key arrived too late, log in again without closing the game.
.EXAMPLE
  .\play.ps1 -Client "C:\Program Files (x86)\World of Warcraft" -Server 198.51.100.10 -CheckOnly
.EXAMPLE
  .\play.ps1 -Client "C:\Program Files (x86)\World of Warcraft" -Server 198.51.100.10 -Windowed -WindowSize 1600x900
#>
[CmdletBinding()]
param(
  [string]$Client,                                 # the World of Warcraft folder (holds _forever_), or _forever_ itself
  [Parameter(Mandatory = $true)][string]$Server,   # the server's address (SERVER_ADDRESS)
  [string]$Portal = 'trinity.actual.battle.net',
  [string]$PublicKey = '02596F0D0C061A8B30745988FD72C59E29EC367FB0F341F28E0F08D037BAFC69',   # the server's (stock TrinityCore)
  [int]$RegionGroup = 8,
  [switch]$Windowed,                               # play in a window (gxMaximize 0)
  [string]$WindowSize,                             # with -Windowed: e.g. 1600x900 (gxWindowedResolution)
  [switch]$Fullscreen,                             # back to full screen (gxMaximize 1)
  [switch]$Attach,                                 # the game is already running: relay and key only
  [switch]$CheckOnly                               # print what would happen; start and write nothing
)
$ErrorActionPreference = 'Stop'
$LoginPorts = @(1119, 8081)   # bnetserver: login (bnet) and login REST

if ($Server -notmatch '^[A-Za-z0-9.-]+$') { throw "Server '$Server' is not a host name or IPv4 address." }
if ($Portal -notmatch '^[A-Za-z0-9.-]+\.actual\.battle\.net$') { throw "Portal '$Portal' must be a name under actual.battle.net." }
if ($PublicKey -notmatch '^[0-9A-Fa-f]{64}$') { throw 'PublicKey must be 64 hex characters.' }
if ($RegionGroup -lt 1 -or $RegionGroup -gt 12) { throw 'RegionGroup must be 1-12.' }
if ($Windowed -and $Fullscreen) { throw 'Use -Windowed or -Fullscreen, not both.' }
if ($WindowSize -and -not $Windowed) { throw '-WindowSize needs -Windowed.' }
if ($WindowSize -and $WindowSize -notmatch '^\d{3,5}x\d{3,5}$') { throw "Window size '$WindowSize' must look like 1600x900." }
if ($Attach -and ($Windowed -or $Fullscreen)) { throw '-Windowed and -Fullscreen apply when this script starts the game, not with -Attach.' }
if (-not $Attach -and -not $Client) { throw 'Give -Client "<World of Warcraft folder>" (or use -Attach).' }
if (-not [Environment]::Is64BitProcess) { throw 'Run this script in 64-bit Windows PowerShell (the game is 64-bit).' }
$key = New-Object byte[] 32
for ($i = 0; $i -lt 32; $i++) { $key[$i] = [Convert]::ToByte($PublicKey.Substring($i * 2, 2), 16) }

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
if (-not $Attach) {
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
if ($Attach) { Write-Host 'Game:    already running (-Attach)' } else { Write-Host "Game:    $(Join-Path $gameDir 'Wow.exe')"; Write-Host "Display: $display" }
Write-Host "Portal:  $Portal -> $(if ($portalIps) { $portalIps -join ', ' } else { 'does not resolve' })"
Write-Host "Relay:   127.0.0.1:$($LoginPorts -join ',') -> $Server"
Write-Host "Key:     region group $RegionGroup <- $($PublicKey.Substring(0, 8))..."
if ($portalIps -notcontains '127.0.0.1') {
  $msg = "$Portal must resolve to 127.0.0.1 on this PC. As administrator, add this line to $env:SystemRoot\System32\drivers\etc\hosts:  127.0.0.1 $Portal  (or point a Pi-hole Local DNS record for it at 127.0.0.1)."
  if ($CheckOnly) { Write-Warning $msg } else { throw $msg }
}
if ($CheckOnly) { Write-Host 'Check only: nothing started, nothing written.'; return }
$games = @(Get-Process -Name Wow -ErrorAction SilentlyContinue)
if ($Attach -and $games.Count -eq 0) { throw 'The game (Wow.exe) is not running.' }
if ($Attach -and $games.Count -gt 1) { throw 'More than one Wow.exe is running: close the others first.' }
$running = $games | Select-Object -First 1
if (-not $Attach -and $running) { throw 'The game is already running: close it first, or use -Attach.' }

# --- relay and key writer (C#) -----------------------------------------------------------------------------------------------------------
$clientSource = @'
using System;
using System.Collections.Generic;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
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

public static class ForeverKeys
{
    [StructLayout(LayoutKind.Sequential)]
    struct MemInfo { public IntPtr BaseAddress; public IntPtr AllocationBase; public uint AllocationProtect; public IntPtr RegionSize; public uint State; public uint Protect; public uint Type; }

    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr VirtualQueryEx(IntPtr h, IntPtr address, out MemInfo info, IntPtr size);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool ReadProcessMemory(IntPtr h, IntPtr address, byte[] buffer, IntPtr size, out IntPtr done);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool WriteProcessMemory(IntPtr h, IntPtr address, byte[] buffer, IntPtr size, out IntPtr done);

    const uint Access = 0x0400 | 0x0010 | 0x0020 | 0x0008;   // query information, read, write, operation
    const int Records = 12, RecordSize = 40, TableSize = Records * RecordSize, Chunk = 8 << 20;
    static byte[] buffer;   // one 8 MB buffer for every scan

    public static IntPtr Open(int pid) { return OpenProcess(Access, false, pid); }
    public static void Close(IntPtr h) { if (h != IntPtr.Zero) CloseHandle(h); }

    // Record i holds the number i+1, a 32-byte key that is not all zero, a flag 0 or 1, a byte 0 or 0x7F and two zero
    // bytes; at least 6 records are flagged.
    static bool IsTable(byte[] b, int at)
    {
        int flagged = 0;
        for (int i = 0; i < Records; i++)
        {
            int o = at + i * RecordSize;
            if (BitConverter.ToUInt32(b, o) != (uint)(i + 1)) return false;
            byte flag = b[o + 36], extra = b[o + 37];
            if (flag > 1 || (extra != 0 && extra != 0x7F) || b[o + 38] != 0 || b[o + 39] != 0) return false;
            bool any = false;
            for (int k = 4; k < 36; k++) if (b[o + k] != 0) { any = true; break; }
            if (!any) return false;
            flagged += flag;
        }
        return flagged >= 6;
    }

    // addresses of every key table in the game's committed, private, read/write memory
    public static List<long> Find(IntPtr h)
    {
        List<long> found = new List<long>();
        if (buffer == null) buffer = new byte[Chunk];
        byte[] buf = buffer;
        MemInfo m;
        IntPtr infoSize = (IntPtr)Marshal.SizeOf(typeof(MemInfo));
        long address = 0;
        while (VirtualQueryEx(h, (IntPtr)address, out m, infoSize) != IntPtr.Zero)
        {
            long start = m.BaseAddress.ToInt64(), size = m.RegionSize.ToInt64();
            if (size <= 0) break;
            if (m.State == 0x1000 && m.Type == 0x20000 && m.Protect == 0x04)
            {
                for (long pos = 0; pos < size; )
                {
                    int want = (int)Math.Min(Chunk, size - pos);
                    IntPtr got;
                    if (!ReadProcessMemory(h, (IntPtr)(start + pos), buf, (IntPtr)want, out got)) break;
                    int n = (int)got.ToInt64();
                    for (int i = 0; i + TableSize <= n; i += 4)
                        if (buf[i] == 1 && buf[i + 1] == 0 && buf[i + 40] == 2 && IsTable(buf, i)) found.Add(start + pos + i);
                    if (pos + want >= size) break;
                    pos += want - TableSize + 4;   // overlap, so a table across a chunk border is still seen once
                }
            }
            address = start + size;
        }
        return found;
    }

    // "invalid" (no table there any more), "original" or "patched"
    public static string State(IntPtr h, long table, int group, byte[] key)
    {
        byte[] b = new byte[TableSize];
        IntPtr got;
        if (!ReadProcessMemory(h, (IntPtr)table, b, (IntPtr)TableSize, out got) || got.ToInt64() != TableSize || !IsTable(b, 0)) return "invalid";
        int o = (group - 1) * RecordSize + 4;
        for (int k = 0; k < 32; k++) if (b[o + k] != key[k]) return "original";
        return "patched";
    }

    public static bool Write(IntPtr h, long table, int group, byte[] key)
    {
        IntPtr done;
        long at = table + (group - 1) * RecordSize + 4;
        if (!WriteProcessMemory(h, (IntPtr)at, key, (IntPtr)32, out done) || done.ToInt64() != 32) return false;
        return State(h, table, group, key) == "patched";
    }
}
'@
if (-not ('ForeverKeys' -as [type])) {
  # the C# compiler warns about LIB folders that no longer exist, which ErrorActionPreference Stop turns into an error
  $savedLib = $env:LIB
  $env:LIB = (@($env:LIB -split ';') | Where-Object { $_ -and (Test-Path -LiteralPath $_) }) -join ';'
  try { Add-Type -TypeDefinition $clientSource } finally { $env:LIB = $savedLib }
}
foreach ($p in $LoginPorts) {
  try { [ForeverRelay]::Add($Server, $p, $p) }
  catch { [ForeverRelay]::Stop(); throw "Port $p on 127.0.0.1 is in use (is the WoW Forever launcher or another copy of this script running?). Close it and try again." }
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

$h = [IntPtr]::Zero
try {
  if ($Attach) {
    $proc = $running
  } else {
    New-Item -ItemType Directory -Force -Path $wtfDir | Out-Null
    [System.IO.File]::WriteAllLines($wtf, [string[]]$lines, $utf8)
    $proc = Start-Process -FilePath (Join-Path $gameDir 'Wow.exe') -ArgumentList '-config', 'ForeverLauncher.wtf' -WorkingDirectory $gameDir -PassThru
  }
  $h = [ForeverKeys]::Open($proc.Id)
  if ($h -eq [IntPtr]::Zero) { throw 'Could not open the game process: run this script as the same Windows user as the game (not as administrator).' }
  Write-Host "Game running (process $($proc.Id)). Log in; keep this window open while you play: the login goes through it, and the server key is written when you press Log in."

  $table = $null   # the key table that holds the server key
  $nextScan = [DateTime]::MinValue
  $burstUntil = [DateTime]::MinValue
  $connections = 0
  $writeFailSaid = $false
  $severalSaid = $false
  while (-not $proc.HasExited) {
    Show-Relay
    if ([ForeverRelay]::Connections -ne $connections) {
      $connections = [ForeverRelay]::Connections
      $burstUntil = (Get-Date).AddSeconds(20)   # a login started: look for the key table without pause
    }
    $burst = (Get-Date) -lt $burstUntil
    if ($table) {
      # guard the table: write the key again if the game puts its own key back; look again if the table is gone
      $state = [ForeverKeys]::State($h, $table, $RegionGroup, $key)
      if ($state -eq 'invalid') { $table = $null; continue }
      if ($state -eq 'original') {
        if ([ForeverKeys]::Write($h, $table, $RegionGroup, $key)) { Write-Host 'The game put its own key back: server key written again.' -ForegroundColor Yellow }
        elseif (-not $writeFailSaid) { Write-Host 'Could not write the server key into the game (does it run as administrator?).' -ForegroundColor Yellow; $writeFailSaid = $true }
      }
    } elseif ($burst -or (Get-Date) -ge $nextScan) {
      # no table yet: look without pause during a login, otherwise every 3 s. Write only when exactly one table exists:
      # writing into the other table the game builds while the world loads crashed it.
      $nextScan = (Get-Date).AddSeconds(3)
      $found = [ForeverKeys]::Find($h)
      if ($found.Count -eq 1) {
        if ([ForeverKeys]::Write($h, $found[0], $RegionGroup, $key)) {
          $table = $found[0]
          Write-Host 'Server key written. If this login attempt fails, log in again without closing the game.' -ForegroundColor Green
        } elseif (-not $writeFailSaid) { Write-Host 'Could not write the server key into the game (does it run as administrator?).' -ForegroundColor Yellow; $writeFailSaid = $true }
      } elseif ($found.Count -gt 1 -and -not $severalSaid) {
        Write-Host "$($found.Count) key tables found; waiting until there is one." -ForegroundColor Yellow
        $severalSaid = $true
      }
    }
    Start-Sleep -Milliseconds $(if ($burst -and -not $table) { 100 } else { 500 })
  }
  Write-Host 'The game was closed.'
} finally {
  [ForeverKeys]::Close($h)
  [ForeverRelay]::Stop()
}
