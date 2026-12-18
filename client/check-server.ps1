<#
.SYNOPSIS
  Checks that this PC can use the WoW Forever server: TLS on 1119 and 8081 with the certificate verified for
  trinity.actual.battle.net, TCP on the world port, and that the name resolves to 127.0.0.1 (as client\play.ps1 needs).
.EXAMPLE
  .\check-server.ps1 -Server 192.0.2.10
#>
param(
  [Parameter(Mandatory = $true)][string]$Server,
  [int]$WorldPort = 8095
)
$name = 'trinity.actual.battle.net'
$ok = $true
$ips = @(try { [System.Net.Dns]::GetHostAddresses($name) | Where-Object { $_.AddressFamily -eq 'InterNetwork' } | ForEach-Object { $_.IPAddressToString } } catch { })
if ($ips -contains '127.0.0.1') {
  "NAME $name -> 127.0.0.1 (as play.ps1 needs)"
} else {
  "NAME $name -> $(if ($ips) { $ips -join ', ' } else { 'does not resolve' }): play.ps1 needs 127.0.0.1 (as administrator, add '127.0.0.1 $name' to the hosts file, or use a Pi-hole record)"
  $ok = $false
}
foreach ($port in 1119, 8081) {
  $client = New-Object System.Net.Sockets.TcpClient
  try {
    $client.Connect($Server, $port)
    $ssl = New-Object System.Net.Security.SslStream($client.GetStream(), $false)
    $ssl.AuthenticateAsClient($name)   # default validation: trusted chain and matching name
    "TLS  ${Server}:$port certificate OK for $name (issuer: $($ssl.RemoteCertificate.Issuer))"
  } catch {
    $msg = $_.Exception.Message
    if ($_.Exception.InnerException) { $msg = $_.Exception.InnerException.Message }
    "TLS  ${Server}:$port FAILED: $msg"
    $ok = $false
  } finally {
    $client.Dispose()
  }
}
$t = Test-NetConnection -ComputerName $Server -Port $WorldPort -WarningAction SilentlyContinue
if ($t.TcpTestSucceeded) { "TCP  ${Server}:$WorldPort open" } else { "TCP  ${Server}:$WorldPort closed"; $ok = $false }
if ($ok) { "All checks passed."; exit 0 } else { exit 1 }
