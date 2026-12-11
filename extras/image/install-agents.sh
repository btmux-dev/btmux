#!/bin/bash
# Agents installed at first boot rather than baked into images, by their
# official installers, as the ubuntu user. Runs as root after provision.sh.
# A failed agent doesn't stop the others; the exit status reports it.
set -o pipefail
# DNS can fail early in the first boot, so retry.
retry() { for _ in 1 2 3 4 5 6; do "$@" && return; sleep 10; done; return 1; }
# Run an installer script as ubuntu, with ~/.local/bin on PATH, where Claude
# Code and agy go and Grok links grok. A hung installer would hold up
# initialization until launch times out.
install_as_ubuntu() {
    retry timeout 600 su - ubuntu -c "set -o pipefail; mkdir -p ~/.local/bin &&
        export PATH=\"\$HOME/.local/bin:\$PATH\" && curl -fsSL $1 | bash"
}
status=0
install_as_ubuntu https://claude.ai/install.sh || status=1
install_as_ubuntu https://antigravity.google/cli/install.sh || status=1
# Grok's unified build: oodi's chats need 2.0.9+, which the stock build
# (1.0.x) isn't.
install_as_ubuntu https://x.ai/cli/unified/install.sh || status=1
exit $status
