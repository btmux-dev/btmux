---
title: "Agent VM image"
sidebar:
  order: 6
---

The agent image is a Linux VM disk with oodi, its tools, and the coding
agents installed. It gives agents an isolated machine where they can run
with broad permissions, and it serves oodi to your browser a minute after
it boots.

It is Ubuntu 26.04 as a compressed qcow2 disk, for amd64 and arm64. It runs
in QEMU, UTM, Multipass, Proxmox, and other hypervisors that read qcow2.

## What's in it

- oodi, at `/usr/local/bin/oodi`;
- Chromium for the [browser](../features/browser.md), openvscode-server for
  [VS Code](../features/vscode.md), and Neovim 0.12+;
- Git, ripgrep, fd, fzf, jq, lsof, build tools, Node, Bun, and the bash,
  zsh, and fish shells;
- Rust (through rustup, for the `ubuntu` user) and Go;
- the GitHub, GitLab, and Gitea CLIs (`gh`, `glab`, `gt`);
- language servers for the native editor: rust-analyzer, gopls, clangd,
  typescript-language-server, ty, ruff, basedpyright, bash-language-server,
  yaml-language-server, the JSON, CSS, and HTML servers from
  vscode-langservers-extracted, lua-language-server, taplo, just-lsp,
  rumdl, and harper-ls;
- Codex, and Tailscale.

The first boot installs Claude Code, Antigravity CLI (`agy`), and Grok Build
with their official installers, since their licenses may not allow
redistributing them. The image holds no logins, tokens, or SSH keys.

## Download it

Each release has an image for each architecture, with its SHA-256 checksum.
Take `arm64` for Apple silicon and other ARM machines, `amd64` for Intel and
AMD:

```sh
base=https://github.com/oodi-dev/oodi/releases/latest/download
curl -fLO $base/oodi-agent-ubuntu-26.04-amd64.qcow2 &&
  curl -fLO $base/oodi-agent-ubuntu-26.04-amd64.qcow2.sha256 &&
  sha256sum -c oodi-agent-ubuntu-26.04-amd64.qcow2.sha256 # macOS: shasum -a 256 -c
```

The image is about 1.8 GB. These URLs always give the latest release's
image; for another release, use `releases/download/v<version>/` instead of
`releases/latest/download/`. Images are built after a release is
published and added to it later, so just after a release the latest one may
have none yet.

## Build it

On Linux, install QEMU (and for arm64, its UEFI firmware), then build from
a checkout of oodi:

```sh
sudo apt install qemu-system-x86 qemu-system-arm qemu-efi-aarch64 qemu-utils
just image amd64          # or arm64
just image arm64 v0.0.248 # oodi from a release tag, or a path to a binary
```

The build fetches Packer if it isn't installed, boots the Ubuntu cloud
image, runs the same provisioning scripts as
[sandboxed sessions](../features/sandbox.md), and writes
`target/image/oodi-agent-ubuntu-26.04-<arch>.qcow2` with a `.sha256` file.
It takes a few minutes with KVM (Linux) or HVF (macOS, which can build too
with QEMU from Homebrew) for the host's own architecture. Building the other
architecture emulates the machine and is much slower.

## Run it

Give the VM 2 or more CPUs, 4 GB of memory or more, and grow the disk to
the size you want: it is 20 GB, and the root file system grows to fill a
larger disk at boot.

On the first boot, the console shows the address and access token once oodi
is up, which takes under a minute. The agents install after that, in a
minute or so on a fast connection:

```
oodi is serving at:
  http://192.168.64.5:8004
  access token: 3eb5…
```

Open the address in your browser and sign in with the token. The console's
login prompt and the message of the day show them again. oodi allows each of
the VM's IPv4 addresses and `localhost`; a later boot with a new address
allows that one instead.

Log in to each agent from an oodi pane.

### Serve it over HTTPS

On a plain `http://` address other than `localhost`, browsers don't give
pages the clipboard API, OS notifications, or WebGPU. Over the VM's LAN
address, oodi's paste action and copy buttons, desktop notifications from
agents, and shader wallpapers don't work; pasting with `Ctrl+V` or `Cmd+V`
and the alerts inside oodi still do. Serve oodi over HTTPS with Tailscale
instead, either way:

- **Log in from the VM.** In an oodi pane (or over `ssh`), run
  `sudo tailscale up --operator=ubuntu` and open the link it prints. Then
  run `sudo systemctl restart oodi-firstboot`, or reboot. This restarts
  oodi, ending the programs in its panes, and the LAN address stops
  working: open the tailnet address below instead, with the machine name
  `tailscale status --json | jq -r .Self.DNSName` prints, without its
  final dot.
- **Give an auth key** in `TAILSCALE_AUTHKEY` (see [Options](#options)), so
  the VM joins your tailnet on its first boot.

Either way, oodi then serves only on your tailnet, at
`https://<machine>.<tailnet>.ts.net:8004`, which the console and message of
the day show. Your tailnet needs HTTPS certificates turned on.
[oodi connect](../features/remote-access.mdx) and a port forward to
`localhost` give a secure context too.

### QEMU

QEMU's user networking hides the VM's address, so forward port 8004 and
open `http://localhost:8004`. To forward another port, add its address to
`OODI_PUBLIC_URLS` (see [Options](#options)), as oodi checks the browser's
address.

```sh
qemu-img create -f qcow2 -F qcow2 -b oodi-agent-ubuntu-26.04-arm64.qcow2 vm.qcow2 60G
cp /opt/homebrew/share/qemu/edk2-arm-vars.fd vars.fd
qemu-system-aarch64 -machine virt,accel=hvf -cpu host -smp 4 -m 8G \
  -drive if=pflash,format=raw,readonly=on,file=/opt/homebrew/share/qemu/edk2-aarch64-code.fd \
  -drive if=pflash,format=raw,file=vars.fd \
  -drive if=virtio,file=vm.qcow2 \
  -nic user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:8004-:8004 -nographic
```

On Linux, use `accel=kvm` and the firmware in `/usr/share/AAVMF`.

amd64 boots without firmware lines. Name the CPU model: QEMU's default
lacks SSE4.2, which Bun needs. With KVM, use `-cpu host`. Without KVM,
`-cpu max` emulates the machine, which is slow.

```sh
qemu-img create -f qcow2 -F qcow2 -b oodi-agent-ubuntu-26.04-amd64.qcow2 vm.qcow2 60G
qemu-system-x86_64 -machine q35,accel=kvm -cpu host -smp 4 -m 8G \
  -drive if=virtio,file=vm.qcow2 \
  -nic user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:8004-:8004 -nographic
```

### UTM

Create a virtual machine with **Virtualize**, **Other**, skip the ISO, and
import the qcow2 as its drive. With **Shared Network**, open the address the
console shows.

On Apple silicon, use the arm64 image; amd64 needs **Emulate**, which is
slow.

### Multipass

The VM's Multipass address is plain HTTP, so serve it
[over HTTPS](#serve-it-over-https) with Tailscale: put your auth key in
user-data (see [Options](#options)) and add `--cloud-init user-data.yaml`,
or once it's up, run `multipass exec agents -- sudo tailscale up
--operator=ubuntu`, open the link it prints, and restart
`oodi-firstboot` as below.

```sh
multipass launch file://$PWD/oodi-agent-ubuntu-26.04-arm64.qcow2 \
  --name agents --cpus 4 --memory 8G --disk 40G
```

`multipass launch` returns once cloud-init is done, before oodi has started.
This waits about two minutes for the address and token, retrying while the
VM isn't reachable yet; `perl` stops a `multipass exec` that hangs:

```sh
SECONDS=0
until perl -e 'alarm 10; exec @ARGV' multipass exec agents -- \
  sudo cat /etc/issue.d/oodi.issue 2>/dev/null | grep .; do
  if [ "$SECONDS" -ge 120 ]; then
    echo "oodi didn't show its address; try again, or read the console" >&2
    break
  fi
  sleep 2
done
```

After `tailscale up`, switch oodi to the tailnet and show its new address:

```sh
multipass exec agents -- sudo systemctl restart oodi-firstboot
multipass exec agents -- sudo cat /etc/issue.d/oodi.issue
```

### Proxmox

On the Proxmox host, import the amd64 image as a new VM's disk and grow it
(9000 is a free VM ID, `local-lvm` your storage):

```sh
qm create 9000 --name agents --cores 4 --memory 8192 --cpu host \
  --net0 virtio,bridge=vmbr0 --scsihw virtio-scsi-pci --ostype l26
qm disk import 9000 oodi-agent-ubuntu-26.04-amd64.qcow2 local-lvm
qm set 9000 --scsi0 local-lvm:vm-9000-disk-0 --boot order=scsi0
qm disk resize 9000 scsi0 60G
```

To set [options](#options), do this before the first start: enable the
**Snippets** content type on a storage (here `local`, under Datacenter →
Storage), put your user-data in its `snippets` directory
(`/var/lib/vz/snippets/oodi.yaml` for `local`), and add a cloud-init drive
that uses it:

```sh
qm set 9000 --ide2 local-lvm:cloudinit --cicustom user=local:snippets/oodi.yaml
```

Then start it with `qm start 9000`. The VM's console in the web interface
shows the address and token.

### libvirt

Copy the image into libvirt's storage, grow it, and import it with
`virt-install`:

```sh
sudo cp oodi-agent-ubuntu-26.04-amd64.qcow2 /var/lib/libvirt/images/agents.qcow2
sudo qemu-img resize /var/lib/libvirt/images/agents.qcow2 60G
sudo virt-install --name agents --import --vcpus 4 --memory 8192 \
  --disk /var/lib/libvirt/images/agents.qcow2,bus=virtio \
  --osinfo ubuntu24.04 --network network=default --graphics none --noautoconsole
sudo virsh console agents
```

The console shows the address and token; `sudo virsh domifaddr agents` shows
the address too. To set [options](#options), add `--cloud-init
user-data=user-data.yaml`. On arm64, libvirt boots the image with UEFI by
itself.

## Options

Write `/etc/oodi/firstboot.env` from your cloud-init user-data to change
what the first boot does:

```yaml
#cloud-config
write_files:
  - path: /etc/oodi/firstboot.env
    permissions: "0600"
    content: |
      TAILSCALE_AUTHKEY=tskey-auth-…
      OODI_CONNECT_INVITE=…
      OODI_PUBLIC_URLS=http://localhost:18004
```

| Variable | Effect |
| --- | --- |
| `TAILSCALE_AUTHKEY` | Joins your tailnet and serves oodi only there, over HTTPS (`--tailscale`), at `https://<machine>.<tailnet>.ts.net:8004`. Your tailnet needs HTTPS certificates turned on. If joining fails, oodi serves only inside the VM; fix the key and reboot. Without it, a VM you log in with `sudo tailscale up` serves there too. |
| `OODI_CONNECT_INVITE` | Registers the machine with [oodi connect](../features/remote-access.mdx). Setting it agrees to Let's Encrypt's Subscriber Agreement for the machine's certificate. The console then shows a link to enroll a passkey, valid for 5 minutes; run `oodi connect-enroll` in the VM for another. |
| `OODI_PUBLIC_URLS` | Extra browser addresses for oodi to allow (`--public-url`); quote several, separated by spaces: `OODI_PUBLIC_URLS="http://localhost:18004 http://vm.example:8004"`. Each must be an `http://` or `https://` origin without a path; others are skipped. oodi allows only the addresses it serves at, so a port forwarded to another port needs one: with `OODI_PUBLIC_URLS=http://localhost:18004`, `ssh -L 18004:localhost:8004 ubuntu@<vm>` lets you open `http://localhost:18004` while your own oodi uses 8004, also when oodi serves on your tailnet. Both oodis name their sign-in cookie after port 8004, and browsers share cookies across a host's ports, so signing in to one signs you out of the other; to use both in one browser, open the VM's at another host name, such as `http://127.0.0.1:18004` (with that in `OODI_PUBLIC_URLS`). After changing it in the VM, run `sudo systemctl restart oodi-firstboot`. The console shows these addresses only once oodi's service runs with them, not when you replaced the service. |

To use the image without oodi's server, such as for your own setup, create
`/etc/oodi/firstboot.disabled` in user-data; the first boot then does
nothing. Sandboxed sessions and `just vm` do this.

## Limits

- Over plain HTTP on an address other than `localhost`, the clipboard API
  (oodi's paste action and copy buttons), OS notifications, WebGPU, and VS
  Code's webviews (Markdown preview, extension pages) don't work, as
  browsers allow them only in secure contexts.
  [Serve it over HTTPS](#serve-it-over-https).
- Chromium has no CJK fonts.

## Internals

`extras/image/build.sh` runs Packer's QEMU builder (`agent-image.pkr.hcl`),
which boots the cloud image with a NoCloud seed served over HTTP and runs, as
root, `provision.sh` (shared with sandboxes and `just vm`),
`provision-image.sh` (Chromium from the xtradeb PPA, since Ubuntu's is a
snap that can't write oodi's hidden profile directory; openvscode-server;
Tailscale; oodi; `oodi-firstboot.service`; and `net.ifnames=0`, so the
network interface is `eth0` from the start, as Multipass's network config
names it), and `clean-image.sh`
(`cloud-init clean`, machine ID, SSH host keys and authorized keys, the
password, apt lists, logs; then `fstrim`). Packer's `qemu-img convert -c`
then writes the compressed disk.

`oodi-firstboot.service` runs `/usr/local/lib/oodi/firstboot.sh` at every
boot, after cloud-init if it runs; it works with cloud-init disabled, as it
is when a hypervisor gives no datasource. Each time, it grows the root
partition, makes missing SSH host keys, turns on linger for `ubuntu`, and
reinstalls and restarts oodi's user service (`oodi install`) when its
addresses (including `OODI_PUBLIC_URLS`) changed, unless you replaced that service, and again at the next boot when that server didn't answer. It serves with
`--tailscale` on loopback when `TAILSCALE_AUTHKEY` is set or `tailscale
status` reports the machine logged in (`BackendState` `Running`, waiting up
to 30 s while tailscaled starts), and then makes `ubuntu` Tailscale's
operator, so oodi can run `tailscale serve`. It goes back to the LAN only
once Tailscale is logged out or stopped; when Tailscale doesn't answer or is
still starting, oodi keeps serving where it last did. The addresses it shows are
those of the server that answered, so a service you replaced shows its own. Once oodi answers, it
writes the address and token to the console, `/etc/issue.d/oodi.issue`, and
`/var/lib/oodi/urls`, which `/etc/update-motd.d/90-oodi` reads. Then it
installs the agents (`install-agents.sh`) and oodi's agent hooks, at every
boot until that succeeds; `sudo systemctl restart oodi-firstboot` retries at
once.

The release workflow's `image` job builds both architectures on GitHub's
Linux runners (arm64 on an arm64 runner) from the release's Linux binaries,
after the release is published, and adds each image and its `.sha256` to it.
It fails rather than upload a file of 2 GiB or more, GitHub's limit for
release files. A manual run of the workflow keeps them as workflow artifacts.
