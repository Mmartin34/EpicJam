#!/usr/bin/env bash
# EpicJam build & run helper. Linux, macOS and Windows (run it from Git Bash).
#
#   ./epicjam.sh build [--no-docker]   release clients (dist/clients: this OS + Linux via
#                                      Docker) + native server + Docker image
#   ./epicjam.sh up [--native]         build, then run the server natively (default, foreground)
#   ./epicjam.sh up --docker           build the client, then `docker compose up -d --build`
#   ./epicjam.sh package               native server packages: Linux (dist/*.tar.gz, systemd),
#                                      + Windows setup (dist/*.exe) when run on Windows
#   ./epicjam.sh down                  stop the Docker stack
#
# Arguments after `--` are passed to the native server, e.g.
#   ./epicjam.sh up -- --http-bind 127.0.0.1:8080
set -euo pipefail
cd "$(dirname "$0")"

usage() {
  sed -n '2,14s/^# \{0,1\}//p' "$0"
}

log() { printf '\033[1;35m==>\033[0m %s\n' "$*"; }

has_docker() { command -v docker >/dev/null 2>&1; }

build_client() {
  log "Building release client"
  bash scripts/package-client.sh
}

build_linux_client() {
  if ! has_docker; then
    log "Docker not found: skipping the Linux client"
    return
  fi
  log "Building the Linux client (Docker, Ubuntu)"
  bash scripts/package-client-linux.sh
}

build_server() {
  log "Building release server (native)"
  cargo build --release --locked -p nmp-server
}

build_image() {
  if ! has_docker; then
    log "Docker not found: skipping the image"
    return
  fi
  # The image bakes in dist/clients, so the client must be built first.
  log "Building Docker image (corporate proxy: see README, http_proxy / EXTRA_CA_CERT)"
  docker compose build
}

command=${1:-help}
[ $# -gt 0 ] && shift

mode=native
docker_build=1
server_args=()
while [ $# -gt 0 ]; do
  case $1 in
    --native) mode=native ;;
    --docker) mode=docker ;;
    --no-docker) docker_build=0 ;;
    --) shift; server_args=("$@"); break ;;
    *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
  shift
done

case $command in
  build)
    build_client
    [ "$docker_build" = 1 ] && build_linux_client
    build_server
    [ "$docker_build" = 1 ] && build_image
    log "Done: dist/clients/ + target/release/nmp-server$([ "$docker_build" = 1 ] && has_docker && echo ' + Docker image')"
    ;;
  up)
    build_client
    if [ "$mode" = docker ]; then
      log "Starting the Docker stack"
      docker compose up -d --build
      log "Web panel: https://localhost:8080 (audio UDP 7400). First admin password: docker compose logs nmp-server | grep admin. Stop with: ./epicjam.sh down"
    else
      build_server
      log "Starting the native server (Ctrl+C to stop). Web panel: https://localhost:8080 (data in ./tmp)"
      # Dev data lives in the repo's tmp/ folder, passed on the command line so it wins
      # over a machine-wide NMP_DATA_DIR (the Windows installer sets one, which would
      # otherwise hijack this dev run). Override: ./epicjam.sh up -- --data-dir <dir>
      exec target/release/nmp-server --clients-dir dist/clients --data-dir tmp ${server_args[@]+"${server_args[@]}"}
    fi
    ;;
  package)
    build_client
    build_linux_client
    log "Building the native Linux server package"
    bash scripts/package-server.sh
    case "$(uname -s)" in
      MINGW* | MSYS* | CYGWIN*)
        log "Building the Windows server setup"
        bash scripts/package-server-windows.sh
        ;;
    esac
    ;;
  down)
    docker compose down
    ;;
  help | -h | --help)
    usage
    ;;
  *)
    echo "unknown command: $command" >&2
    usage >&2
    exit 2
    ;;
esac