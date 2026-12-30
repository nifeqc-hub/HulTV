#!/bin/bash
# Usage: bash Tests/Apple/cold_stream.sh <disposable-simulator-UDID> <new-temp-directory>
set -euo pipefail
umask 077
id=$1
dir=$2
[[ "$id" =~ ^[A-F0-9-]{36}$ ]] || exit 2
xcrun simctl list devices | grep -F "($id) (Booted)" | grep -F 'TVE-Cold-' >/dev/null
mkdir "$dir"
cleanup() {
    if [[ -n "${server:-}" ]]; then kill "$server" 2>/dev/null || true; fi
    python3 - "$dir" <<'PY'
import sys
from pathlib import Path
for name in ('ca.key','ca.pem','ca.srl','server.key','server.csr','server.pem','ext','media.bin'):
    (Path(sys.argv[1])/name).unlink(missing_ok=True)
PY
}
trap cleanup EXIT
trap 'exit 0' TERM INT
(
cd "$dir"
openssl req -new -newkey rsa:2048 -nodes -x509 -days 1 -subj '/CN=TVE Cold Test CA' -keyout ca.key -out ca.pem 2>ca.log
openssl req -new -newkey rsa:2048 -nodes -subj '/CN=localhost' -keyout server.key -out server.csr 2>csr.log
printf 'subjectAltName=DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n' >ext
openssl x509 -req -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out server.pem -days 1 -extfile ext
ffmpeg -loglevel error -f lavfi -i testsrc2=size=448x252:rate=25 -f lavfi -i sine=sample_rate=48000 -t 6 -c:v libx264 -b:v 440k -preset veryfast -g 25 -bf 0 -c:a aac -b:a 96k -ac 2 -f mpegts pipe:1 | openssl enc -aes-128-cbc -K 00000000000000000000000000000000 -iv 00000000000000000000000000000000 -out media.bin
wc -c media.bin
xcrun simctl keychain "$id" add-root-cert ca.pem
)
node "$(dirname "$0")/cold_stream.mjs" "$dir/server.pem" "$dir/server.key" "$dir/media.bin" >"$dir/requests.jsonl" &
server=$!
echo $$ >"$dir/shell.pid"
wait "$server"
