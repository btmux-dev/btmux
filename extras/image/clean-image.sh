#!/bin/bash
# Last step of the agent image build: leaves nothing of this machine, its
# build login, or any secret in the image. Runs as root.
set -euo pipefail

# The build's login: ubuntu stays, with no password hash (locked, so key
# logins still work) and no keys. The shadow backups hold the old hash.
usermod -p '!' ubuntu
rm -f /etc/shadow- /etc/gshadow- /etc/passwd- /etc/group-
rm -f /home/ubuntu/.ssh/authorized_keys /root/.ssh/authorized_keys
rm -f /etc/ssh/sshd_config.d/50-cloud-init.conf

# No oodi state or tokens, no agent logins or histories.
rm -rf /var/lib/oodi /home/ubuntu/.local/state /home/ubuntu/.cache \
    /home/ubuntu/.npm /home/ubuntu/.bash_history /root/.local /root/.cache \
    /root/.npm /root/.bash_history /root/.config /root/.openvscode-server \
    /root/.launchpadlib
rm -f /etc/oodi/firstboot.env /etc/issue.d/oodi.issue
# Tailscale's state would carry the build's node key.
systemctl stop tailscaled.service 2>/dev/null || true
rm -rf /var/lib/tailscale/*

apt-get -q clean
rm -rf /var/lib/apt/lists/*
rm -rf /tmp/* /var/tmp/*

# A new identity on first boot. The netplan file cloud-init wrote matches
# this build machine's MAC; it writes another when it runs, and without it
# the initramfs's catch-all DHCP config (zzzz-dracut-default.network) applies.
cloud-init clean --logs --seed --configs network
rm -f /etc/ssh/ssh_host_*
truncate -s 0 /etc/machine-id
rm -f /var/lib/dbus/machine-id
ln -s /etc/machine-id /var/lib/dbus/machine-id
journalctl --rotate --vacuum-time=1s >/dev/null 2>&1 || true
rm -rf /var/log/journal/*
find /var/log -type f -name '*.gz' -delete
find /var/log -type f -exec truncate -s 0 {} +

# What must not ship.
for path in /root/.local/state/oodi /home/ubuntu/.local/state/oodi /etc/shadow- \
    /home/ubuntu/.ssh/authorized_keys; do
    [[ ! -e "$path" ]] || { echo "clean-image.sh: $path remains" >&2; exit 1; }
done
[[ "$(getent shadow ubuntu | cut -d: -f2)" == '!' ]]
if compgen -G '/etc/ssh/ssh_host_*' >/dev/null; then exit 1; fi
[[ ! -s /etc/machine-id ]]

# Free blocks read as zeros, which qemu-img convert leaves out.
fstrim -av
sync
