#!/bin/sh
# /etc/update-motd.d/90-oodi on the agent image: where oodi serves and its
# access token, as oodi-firstboot.service last found them.
[ -r /var/lib/oodi/urls ] || exit 0
token="$(cat /home/ubuntu/.local/state/oodi/state.token 2>/dev/null)" || exit 0
echo
echo "oodi is serving at:"
sed 's/^/  /' /var/lib/oodi/urls
echo "  access token: $token"
