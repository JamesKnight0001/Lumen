#!/bin/sh
# Makes the certificates of tests/tls again. They are for tests only: the
# private keys are public, and no computer trusts the authority.
#
#     sh tests/tls/make_certificates.sh        (needs OpenSSL 3.4 or later)
#
# authority.pem signed intermediate, which signed the others. A server
# file holds its key, its certificate and the intermediate, as servers send it.
set -eu
cd "$(dirname "$0")/certificates"
work=making   # a relative name: Git Bash does not change it for Windows programs
mkdir "$work"
trap 'rm -rf "$work"' EXIT
from=20240101000000Z
until=21240101000000Z

key() { openssl ecparam -name prime256v1 -genkey -noout -out "$work/$1.key"; }

# sign NAME ISSUER FROM UNTIL EXTENSIONS
sign() {
    key "$1"
    printf '%b' "$5" > "$work/$1.ext"
    MSYS_NO_PATHCONV=1 openssl req -new -key "$work/$1.key" -subj "/O=Lumen tests/CN=$1" -out "$work/$1.csr"
    if [ "$2" = "$1" ]; then
        set -- "$1" "$2" "$3" "$4" -signkey "$work/$1.key"
    else
        set -- "$1" "$2" "$3" "$4" -CA "$work/$2.crt" -CAkey "$work/$2.key"
    fi
    name=$1; first=$3; last=$4
    shift 4
    openssl x509 -req -sha256 -in "$work/$name.csr" "$@" -not_before "$first" -not_after "$last" \
        -extfile "$work/$name.ext" -out "$work/$name.crt" 2>/dev/null
}

ca='basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n'
server='basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\n'
here='subjectAltName=DNS:localhost,IP:127.0.0.1\n'

sign authority authority $from $until "$ca"
sign intermediate authority $from $until "$ca"
sign good intermediate $from $until "$server$here"
sign other_host intermediate $from $until "${server}subjectAltName=DNS:other.example\n"
sign expired intermediate 20010101000000Z 20020101000000Z "$server$here"
sign client_only intermediate $from $until "$(echo "$server" | sed s/serverAuth/clientAuth/)$here"
sign self_signed self_signed $from $until "$server$here"

cp "$work/authority.crt" authority.pem
for name in good other_host expired client_only; do
    cat "$work/$name.key" "$work/$name.crt" "$work/intermediate.crt" > "$name.pem"
done
cat "$work/self_signed.key" "$work/self_signed.crt" > self_signed.pem
