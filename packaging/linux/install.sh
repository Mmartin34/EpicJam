#!/usr/bin/env bash
# Installs (or upgrades) the EpicJam server as a systemd service. Run as root from the
# extracted package: sudo ./epicjam/install.sh
#   /opt/epicjam            binaries and client downloads (replaced on upgrade)
#   /etc/epicjam/epicjam.env settings (kept on upgrade)
#   /var/lib/epicjam        users, secrets, certificate, sequences, recordings (kept)
# Uninstall: systemctl disable --now epicjam; rm -r /opt/epicjam /etc/epicjam
#            /etc/systemd/system/epicjam.service (and /var/lib/epicjam to drop the data).
set -euo pipefail
[ "$(id -u)" = 0 ] || { echo "run as root (sudo $0)" >&2; exit 1; }
src="$(cd "$(dirname "$0")" && pwd)"

if ! id epicjam >/dev/null 2>&1; then
  useradd --system --home-dir /var/lib/epicjam --no-create-home \
    --shell /usr/sbin/nologin epicjam
fi
install -d -m 755 /opt/epicjam/bin /opt/epicjam/clients
install -m 755 "$src/bin/nmp-server" "$src/bin/ffmpeg" /opt/epicjam/bin/
rm -f /opt/epicjam/clients/*
if compgen -G "$src/clients/*" >/dev/null; then
  install -m 644 "$src"/clients/* /opt/epicjam/clients/
fi
install -d -m 750 -o root -g epicjam /etc/epicjam
if [ ! -f /etc/epicjam/epicjam.env ]; then
  install -m 640 -o root -g epicjam "$src/epicjam.env" /etc/epicjam/epicjam.env
fi
install -m 644 "$src/epicjam.service" /etc/systemd/system/epicjam.service
systemctl daemon-reload
systemctl enable epicjam >/dev/null
systemctl restart epicjam

echo "EpicJam is running: https://$(hostname -f 2>/dev/null || hostname):8080 (audio UDP 7400)"
echo "First admin password (if not set in /etc/epicjam/epicjam.env):"
echo "  journalctl -u epicjam | grep admin"
echo "Open/forward 7400/udp and 3478/udp (video wall STUN), and 8080/tcp, or put a reverse proxy in front."