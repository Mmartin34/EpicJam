# Sourced by the packaging scripts: `docker build` options for corporate networks,
# the same ones docker-compose.yml passes (both optional, see README).
docker_build_args=()
if [ -n "${http_proxy:-}" ]; then
  docker_build_args+=(--build-arg "http_proxy=$http_proxy")
fi
if [ -n "${https_proxy:-}" ]; then
  docker_build_args+=(--build-arg "https_proxy=$https_proxy")
fi
if [ -n "${EXTRA_CA_CERT:-}" ]; then
  docker_build_args+=(--secret id=extra_ca_cert,env=EXTRA_CA_CERT)
fi
# Release version compiled into the binaries (shown by both UIs).
if [ -n "${EPICJAM_VERSION:-}" ]; then
  docker_build_args+=(--build-arg "EPICJAM_VERSION=$EPICJAM_VERSION")
fi