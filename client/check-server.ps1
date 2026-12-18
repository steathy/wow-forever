<#
.SYNOPSIS
  Checks that this PC can reach the WoW Forever server: name resolution of trinity.actual.battle.net, TLS on 1119
  and 8081 with the certificate verified for that name, and TCP on the world port.
.EXAMPLE
  .\check-server.ps1
#>
param([int]$WorldPort = 8095)
$name = 'trinity.actual.battle.net'
$ok = $true
try {
  $ip = (Resolve-DnsName -Name $name -Type A -ErrorAction Stop | Where-Object { $_.Type -eq 'A' } | Select-Object -First 1).IPAddress
} catch {
  "DNS  $name does not resolve: add a Local DNS record in Pi-hole (or a hosts entry) pointing at the server."
  exit 1
}
$hostsFile = Join-Path $env:SystemRoot 'System32\drivers\etc\hosts'
$inHosts = Select-String -Path $hostsFile -Pattern ('^\s*[0-9.]+\s+' + [regex]::Escape($name) + '(\s|$)') -Quiet
$source = 'DNS'
if ($inHosts) { $source = 'hosts file' }
"DNS  $name -> $ip (from the $source)"
foreach ($port in 1119, 8081) {
  $client = New-Object System.Net.Sockets.TcpClient
  try {
    $client.Connect($ip, $port)
    $ssl = New-Object System.Net.Security.SslStream($client.GetStream(), $false)
    $ssl.AuthenticateAsClient($name)   # default validation: trusted chain and matching name
    "TLS  ${ip}:$port certificate OK for $name (issuer: $($ssl.RemoteCertificate.Issuer))"
  } catch {
    $msg = $_.Exception.Message
    if ($_.Exception.InnerException) { $msg = $_.Exception.InnerException.Message }
    "TLS  ${ip}:$port FAILED: $msg"
    $ok = $false
  } finally {
    $client.Dispose()
  }
}
$t = Test-NetConnection -ComputerName $ip -Port $WorldPort -WarningAction SilentlyContinue
if ($t.TcpTestSucceeded) { "TCP  ${ip}:$WorldPort open" } else { "TCP  ${ip}:$WorldPort closed"; $ok = $false }
if ($ok) { "All checks passed."; exit 0 } else { exit 1 }
