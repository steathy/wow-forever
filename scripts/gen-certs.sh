#!/bin/sh
# Creates (or reuses) your own root CA, limited to *.actual.battle.net, and a server certificate for
# trinity.actual.battle.net signed by it (design §11.1).
# Usage: scripts/gen-certs.sh <output-dir> [server-days]   (default 395: the Mac client rejects more than 398 days)
#   <out>/ca/forever_root_ca.crt  CA certificate: import it on every client PC (client/trust-ca.ps1)
#   <out>/ca/forever_root_ca.key  CA private key: keep it offline (password manager), never on the server
#   <out>/forever.cert.pem        server certificate chain -> the server's certs folder
#   <out>/forever.key.pem         server private key       -> the server's certs folder
# To renew the server certificate later, put forever_root_ca.key back into <out>/ca first.
# CERT_HOST overrides the server name (integration test negative case only).
# Needs OpenSSL 3 (`openssl version`): OpenSSL 1.1.1, as older Git for Windows ships it, adds `req -addext` extensions
# beside those of its default config, so the CA gets a second basicConstraints and the verify at the end fails.
set -eu
OUT=${1:?usage: gen-certs.sh <output-dir> [server-days]}
DAYS=${2:-395}
HOST=${CERT_HOST:-trinity.actual.battle.net}
CA=$OUT/ca
mkdir -p "$CA"
umask 077
if [ ! -f "$CA/forever_root_ca.key" ]; then
  if [ -f "$CA/forever_root_ca.crt" ]; then
    echo "gen-certs: $CA/forever_root_ca.crt exists but its key does not: put the key back from your password manager first" >&2
    exit 1
  fi
  echo "== new root CA (valid 10 years, limited to actual.battle.net names)"
  openssl req -x509 -newkey rsa:4096 -sha256 -nodes -days 3650 \
    -keyout "$CA/forever_root_ca.key" -out "$CA/forever_root_ca.crt" \
    -subj "/CN=Forever Private Root CA" \
    -addext "basicConstraints=critical,CA:TRUE,pathlen:0" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" \
    -addext "nameConstraints=critical,permitted;DNS:actual.battle.net"
else
  echo "== reusing the root CA in $CA"
fi
echo "== server certificate for $HOST ($DAYS days)"
openssl req -newkey rsa:2048 -sha256 -nodes -keyout "$OUT/forever.key.pem" -out "$CA/server.csr" -subj "/CN=$HOST"
cat > "$CA/server.ext" <<EXT
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
subjectAltName=DNS:$HOST
EXT
openssl x509 -req -in "$CA/server.csr" -CA "$CA/forever_root_ca.crt" -CAkey "$CA/forever_root_ca.key" \
  -CAcreateserial -days "$DAYS" -sha256 -extfile "$CA/server.ext" -out "$CA/server.crt"
cat "$CA/server.crt" "$CA/forever_root_ca.crt" > "$OUT/forever.cert.pem"
rm -f "$CA/server.csr" "$CA/server.ext"
chmod 644 "$OUT/forever.cert.pem" "$CA/forever_root_ca.crt"
chmod 600 "$OUT/forever.key.pem" "$CA/forever_root_ca.key"
openssl verify -CAfile "$CA/forever_root_ca.crt" "$CA/server.crt"
fp=$(openssl x509 -in "$CA/forever_root_ca.crt" -noout -fingerprint -sha256 | sed -e 's/^.*=//' -e 's/://g')
echo "CA SHA-256 fingerprint: $fp"
echo "Keep this fingerprint with the CA key; client/trust-ca.ps1 -ExpectedSha256 needs it."
