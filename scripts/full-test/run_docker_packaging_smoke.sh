#!/usr/bin/env bash
# Offline checks of the actual image probe and Docker's build-context filtering.
set -euo pipefail

repo_root=$(git rev-parse --show-toplevel)
image="${KEI_DOCKER_IMAGE:-kei:dev}"
tmp_root="${TMPDIR:-${KEI_TEST_ROOT:-$HOME/kei-testing}/full-test/tmp}"
mkdir -p "$tmp_root"
work=$(mktemp -d "$tmp_root/kei-docker-packaging-XXXXX")
server_pid=""
cleanup() {
    if [[ -n "$server_pid" ]]; then
        kill "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
    fi
    rm -rf "$work"
}
trap cleanup EXIT

# .dockerignore lists the only inputs the image builds from; everything else,
# credentials and release archives included, must stay out of the context.
excluded=(fuzz/target/output fuzz/artifacts/crash fuzz/corpus/seed tests/data/sample.heic
    assets/logo.png docs/index.md scripts/check.sh dist/kei.tar.gz README.md .env
    .test-cookies/cookie .git/HEAD src/nested/.DS_Store)
required=(src/main.rs src/nested/mod.rs docker/entrypoint.sh Cargo.toml Cargo.lock build.rs)
mkdir -p "$work/context"
cp "$repo_root/.dockerignore" "$work/context/.dockerignore"
for path in "${excluded[@]}" "${required[@]}"; do
    mkdir -p "$(dirname "$work/context/$path")"
    touch "$work/context/$path"
done
printf 'FROM scratch\nCOPY . /\n' >"$work/context/Dockerfile"
docker buildx build --output "type=local,dest=$work/export" "$work/context"
for path in "${excluded[@]}"; do
    if [[ -e "$work/export/$path" ]]; then
        echo "Docker build context includes $path" >&2
        exit 1
    fi
done
for path in "${required[@]}"; do
    if [[ ! -f "$work/export/$path" ]]; then
        echo "Docker build context is missing $path" >&2
        exit 1
    fi
done
echo "Docker context exclusions and required inputs passed"

probe=$(docker inspect --format '{{index .Config.Healthcheck.Test 1}}' "$image")
cat >"$work/server.py" <<'PY'
import http.server
import pathlib
import sys

root = pathlib.Path(sys.argv[1])


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        status = int((root / "status").read_text()) if self.path == "/healthz" else 404
        self.send_response(status)
        self.end_headers()

    def log_message(self, *args):
        pass


server = http.server.HTTPServer(("127.0.0.1", int(sys.argv[2])), Handler)
(root / "port").write_text(str(server.server_port))
server.serve_forever()
PY
start_server() {
    rm -f "$work/port"
    printf 200 >"$work/status"
    python3 "$work/server.py" "$work" "$1" >"$work/server.log" 2>&1 &
    server_pid=$!
    for _ in {1..50}; do
        [[ -f "$work/port" ]] && return
        kill -0 "$server_pid" || {
            cat "$work/server.log"
            return 1
        }
        sleep 0.1
    done
    return 1
}
start_server 9090
docker run --rm --network host --entrypoint sh "$image" -ec "$probe"
kill "$server_pid"
wait "$server_pid" 2>/dev/null || true
server_pid=""
start_server 0
port=$(cat "$work/port")
docker run --rm --network host -e KEI_HEALTHCHECK_PORT="$port" --entrypoint sh "$image" -ec "$probe"
printf 503 >"$work/status"
if docker run --rm --network host -e KEI_HEALTHCHECK_PORT="$port" --entrypoint sh "$image" -ec "$probe"; then
    echo "healthcheck accepted HTTP 503" >&2
    exit 1
fi
echo "Actual image healthcheck passed default port, custom port and HTTP failure checks"
