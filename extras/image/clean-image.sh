#!/bin/bash
# Last step of the agent image build: leaves nothing of this machine, its
# build login, or any secret in the image. Runs as root.
set -euo pipefail

# The build's login: ubuntu stays, with its password locked and no keys.
passwd -l ubuntu
rm -f /home/ubuntu/.ssh/authorized_keys /root/.ssh/authorized_keys
rm -f /etc/ssh/sshd_config.d/50-cloud-init.conf

# No oodi state or tokens, no agent logins or histories.
rm -rf /var/lib/oodi /home/ubuntu/.local/state /home/ubuntu/.cache \
    /home/ubuntu/.npm /home/ubuntu/.bash_history /root/.cache /root/.npm \
    /root/.bash_history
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

# Free blocks read as zeros, which qemu-img convert leaves out.
fstrim -av
sync
