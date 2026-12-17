#!/usr/bin/env bash
# Copies a built image to a server and runs it there as the dog.ceo API.
#
# The API runs as a rootless Podman container, started and kept running by
# systemd through a Quadlet file (~/.config/containers/systemd/dog-ceo-api-rust.container).
# Quadlet turns that file into a normal systemd service, dog-ceo-api-rust.service,
# which starts at boot and restarts the container if it stops.
#
# Run by `make deploy-to-production`, which checks, tests and builds the image
# first. Run it by hand only with an image tar you have built.
#
# Usage:
#   scripts/deploy.sh --host SSH_ALIAS --port PORT --image-tar FILE
#
#   --host       an SSH alias from ~/.ssh/config (it supplies the address, user and key)
#   --port       the port on the server the API listens on
#   --image-tar  the image, saved with `docker save`
set -euo pipefail

host=""
port=""
image_tar=""

while [ $# -gt 0 ]; do
    case "$1" in
        --host) host="$2"; shift 2 ;;
        --port) port="$2"; shift 2 ;;
        --image-tar) image_tar="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

fail() {
    echo "deploy: $*" >&2
    exit 1
}

[ -n "$host" ] || fail "--host is required"
[[ "$port" =~ ^[0-9]+$ ]] || fail "--port must be a number"
[ -f "$image_tar" ] || fail "image tar not found: $image_tar"

# 1. Copy the image to the server.
#    Paths without a leading / are relative to the deploy user's home folder.
echo "==> Copying the image to $host"
ssh "$host" 'mkdir -p dog-ceo-api-rust && chmod 700 dog-ceo-api-rust'
scp "$image_tar" "$host:dog-ceo-api-rust/image.tar"

# 2. On the server: load the image, write the service, and (re)start it.
#    The script between the REMOTE markers runs on the server, with the port
#    passed in as $1.
echo "==> Starting the API on $host, port $port"
ssh "$host" bash -s -- "$port" <<'REMOTE'
set -euo pipefail
port="$1"
app_dir="$HOME/dog-ceo-api-rust"

podman load --quiet --input "$app_dir/image.tar"
rm -f "$app_dir/image.tar"

# Earlier deploys ran the container from a service made by
# `podman generate systemd`, with the image named docker.io/library/...
# Remove the service, its container and that image once, so the old service
# cannot start a second copy alongside the one below.
old_service="container-dog_ceo_api_rust.service"
if [ -f "$HOME/.config/systemd/user/$old_service" ]; then
    systemctl --user disable --now "$old_service" || true
    rm -f "$HOME/.config/systemd/user/$old_service"
    podman rm --force --ignore dog_ceo_api_rust >/dev/null
    podman rmi --ignore docker.io/library/dog-ceo-api-rust:runtime >/dev/null
fi

# The service definition. Changing a setting here and deploying again is all
# it takes to change how the container runs.
#   PublishPort  only the port changes between servers; the API inside always listens on 3000
#   Pull=never   the image is loaded from the tar above, never downloaded
#   ReadOnly     nothing in the container can change, except /tmp
mkdir -p "$HOME/.config/containers/systemd"
cat > "$HOME/.config/containers/systemd/dog-ceo-api-rust.container" <<UNIT
[Unit]
Description=dog.ceo API

[Container]
ContainerName=dog_ceo_api_rust
Image=localhost/dog-ceo-api-rust:runtime
Pull=never
PublishPort=$port:3000
Environment=PORT=3000
ReadOnly=true
Tmpfs=/tmp:rw,noexec,nosuid,nodev,size=64m

[Service]
Restart=always

[Install]
WantedBy=default.target
UNIT

# Quadlet services are created by daemon-reload; they start at boot through
# [Install] above, so there is nothing to enable. Restart picks up the new image.
systemctl --user daemon-reload
systemctl --user restart dog-ceo-api-rust.service
systemctl --user is-active dog-ceo-api-rust.service

# Loading the new image leaves the previous one with no name. Remove such
# unnamed images (only those: an image a container uses is never removed).
podman image prune --force >/dev/null
REMOTE

echo "==> Deployed to $host"
