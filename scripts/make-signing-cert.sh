#!/bin/sh
# Creates a self-signed code-signing certificate named "RightMand Local
# Signing" in your login keychain. scripts/bundle.sh uses it automatically
# when it exists.
#
# Why: an ad-hoc signature is tied to the exact binary, so macOS treats every
# rebuild as a new app and Accessibility has to be granted again. A build
# signed with the same certificate each time is recognised as the same app,
# and the grant survives rebuilds.
#
# The certificate is only good for signing code on this Mac: nobody else
# trusts it, and it does not make the app pass Gatekeeper elsewhere. Remove
# it at any time in Keychain Access (login keychain → My Certificates).
#
# The first time codesign uses the new key, macOS may ask for your login
# password; choose "Always Allow" so later builds are not interrupted.
set -eu

name="RightMand Local Signing"
keychain="$HOME/Library/Keychains/login.keychain-db"

if [ "$(uname -s)" != "Darwin" ]; then
    echo "error: this script is for macOS" >&2
    exit 1
fi

if security find-certificate -c "$name" "$keychain" >/dev/null 2>&1; then
    echo "\"$name\" is already in your login keychain; nothing to do."
    exit 0
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cat > "$work/cert.conf" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no

[dn]
CN = $name

[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
EOF

# The system OpenSSL (LibreSSL) writes PKCS#12 files that `security import`
# reads; a newer OpenSSL from Homebrew would need `-legacy`.
openssl=/usr/bin/openssl
"$openssl" req -x509 -newkey rsa:2048 -nodes -days 3650 \
    -config "$work/cert.conf" \
    -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null

# The archive only exists for the hand-over to the keychain, under a
# throwaway password, and is deleted with the rest of the work folder.
password=$("$openssl" rand -hex 16)
"$openssl" pkcs12 -export -name "$name" \
    -inkey "$work/key.pem" -in "$work/cert.pem" \
    -out "$work/identity.p12" -passout "pass:$password"

security import "$work/identity.p12" -k "$keychain" -P "$password" \
    -T /usr/bin/codesign >/dev/null

echo "Created \"$name\" in your login keychain."
echo "scripts/bundle.sh will now sign RightMand.app with it."
