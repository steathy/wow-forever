<#
.SYNOPSIS
  Imports your Forever root CA into this PC's Trusted Root store, after checking that it is exactly the CA you
  created: its SHA-256 fingerprint must match the one gen-certs.sh printed (keep it with the CA key in your password
  manager), and its critical name-constraints extension must permit only DNS actual.battle.net.
.EXAMPLE
  .\trust-ca.ps1 -CaCertificate .\forever_root_ca.crt -ExpectedSha256 11AAC6C4...
.EXAMPLE
  .\trust-ca.ps1 -CaCertificate .\forever_root_ca.crt -ExpectedSha256 11AAC6C4... -CheckOnly
#>
param(
  [Parameter(Mandatory = $true)][string]$CaCertificate,
  [Parameter(Mandatory = $true)][string]$ExpectedSha256,
  [switch]$CheckOnly
)
$ErrorActionPreference = 'Stop'
# DER of NameConstraints { permittedSubtrees [ GeneralSubtree { dNSName "actual.battle.net" } ] }, as gen-certs.sh writes it
$ExpectedNameConstraints = '3017A0153013821161637475616C2E626174746C652E6E6574'

function ConvertTo-Hex([byte[]]$Bytes) { -join ($Bytes | ForEach-Object { $_.ToString('X2') }) }

$path = (Resolve-Path $CaCertificate).Path
$cert = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2($path)
$sha = [System.Security.Cryptography.SHA256]::Create()
$fingerprint = ConvertTo-Hex $sha.ComputeHash($cert.RawData)
$want = ($ExpectedSha256 -replace '[:\s]', '').ToUpperInvariant()
if ($fingerprint -ne $want) { throw "Fingerprint mismatch: the file is $fingerprint, expected $want. Do not trust this certificate." }
$bc = @($cert.Extensions | Where-Object { $_.Oid.Value -eq '2.5.29.19' })
$nc = @($cert.Extensions | Where-Object { $_.Oid.Value -eq '2.5.29.30' })
# two of a kind: programs may read different ones (Windows' CertFindExtension reads the first)
if ($bc.Count -gt 1) { throw "The CA has two basicConstraints extensions: programs may read different ones. Do not trust this certificate." }
if ($nc.Count -gt 1) { throw "The CA has two name-constraints extensions: programs may read different ones. Do not trust this certificate." }
if ($bc.Count -eq 0 -or -not $bc[0].CertificateAuthority) { throw "This is not a CA certificate." }
if ($nc.Count -eq 0) { throw "The CA has no name-constraints extension." }
$nc = $nc[0]
if (-not $nc.Critical) { throw "The CA's name-constraints extension is not critical." }
$actual = ConvertTo-Hex $nc.RawData
if ($actual -ne $ExpectedNameConstraints) {
  throw "The CA's name constraints are not exactly 'permitted: DNS actual.battle.net' (found $actual)."
}
if ($CheckOnly) { "OK: $($cert.Subject), SHA-256 $fingerprint, permits only DNS actual.battle.net."; exit 0 }
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw "Run this from an elevated PowerShell to import." }
Import-Certificate -FilePath $path -CertStoreLocation Cert:\LocalMachine\Root | Out-Null
"Trusted $($cert.Subject) (SHA-256 $fingerprint), limited to DNS actual.battle.net."
