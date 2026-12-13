#!/usr/bin/env bash
# Installs (or upgrades) the EpicJam server as a systemd service. Run as root from the
# extracted package: sudo ./epicjam/install.sh
# On the first install it asks for the 'admin' password (unattended:
# sudo EPICJAM_ADMIN_PASSWORD=... ./epicjam/install.sh; empty = random, in the journal).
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

# First install: let the installer choose the 'admin' password (interactive prompt, or
# EPICJAM_ADMIN_PASSWORD for unattended installs). Empty = random password, logged.
# It goes through a private temporary file, never a command line.
chosen=0
if [ ! -f /var/lib/epicjam/users.json ] && ! grep -q '^NMP_ADMIN_PASSWORD=' /etc/epicjam/epicjam.env; then
  password="${EPICJAM_ADMIN_PASSWORD:-}"
  if [ -z "$password" ] && [ -t 0 ]; then
    while :; do
      read -r -s -p "Password for the 'admin' account (10+ characters, empty = random): " password; echo
      [ -z "$password" ] && break
      if [ "${#password}" -lt 10 ]; then echo "Too short." >&2; continue; fi
      read -r -s -p "Confirm: " confirm; echo
      [ "$password" = "$confirm" ] && break
      echo "The two passwords are different." >&2
    done
  fi
  if [ -n "$password" ]; then
    if [ "${#password}" -lt 10 ]; then echo "admin password: 10 characters or more" >&2; exit 1; fi
    install -d -m 700 -o epicjam -g epicjam /var/lib/epicjam
    pwfile="$(mktemp)"
    trap 'rm -f "$pwfile"' EXIT
    printf '%s\n' "$password" > "$pwfile"
    chown epicjam "$pwfile"
    # Same settings as the service (certificate host names...), as the service user.
    ( set -a; . /etc/epicjam/epicjam.env; set +a
      runuser -u epicjam -- /opt/epicjam/bin/nmp-server --init --admin-password-file "$pwfile" )
    rm -f "$pwfile"
    chosen=1
  fi
fi

systemctl enable epicjam >/dev/null
systemctl restart epicjam

echo "EpicJam is running: https://$(hostname -f 2>/dev/null || hostname):8080 (audio UDP 7400)"
if [ "$chosen" = 1 ]; then
  echo "Log in as 'admin' with the password you chose."
else
  echo "First admin password (if not set in /etc/epicjam/epicjam.env):"
  echo "  journalctl -u epicjam | grep admin"
fi
echo "Open/forward 7400/udp and 8080/tcp, or put a reverse proxy in front (3478/udp only with NMP_STUN_URLS=none)."
echo "Stop / start the server: sudo systemctl stop epicjam / sudo systemctl start epicjam"