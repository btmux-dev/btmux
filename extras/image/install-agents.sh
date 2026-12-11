#!/bin/bash
# Agents installed at first boot rather than baked into images. Runs as root
# after provision.sh, which installs npm.
set -o pipefail
# DNS can fail early in the first boot, so retry.
retry() { for _ in 1 2 3 4 5 6; do "$@" && return; sleep 10; done; return 1; }
# A hung installer would hold up initialization until launch times out.
status=0
retry timeout 600 su - ubuntu -c 'set -o pipefail; curl -fsSL https://claude.ai/install.sh | bash' || status=1
retry timeout 600 npm install -g @openai/codex || status=1
exit $status
