#!/usr/bin/bash
# Usage: trust-image.sh PUBLIC_KEY [ROOT]
#
# Makes updates of this image require its signature. The base policy knows only
# ghcr.io/ublue-os and accepts everything else in a registry unsigned. The entry is
# merged in, so changes to the base policy still arrive.
set -euo pipefail

image=ghcr.io/kevin06055/nika-os
key=/etc/pki/containers/nika-os.pub
root=${2:-}
policy=$root/etc/containers/policy.json

# With any other default, bootc refuses to use the policy and updates stop.
jq -e '.default[0].type == "reject"' "$policy" >/dev/null

merged=$(jq --arg image "$image" --arg key "$key" '.transports.docker[$image] = [{
    type: "sigstoreSigned", keyPath: $key, signedIdentity: {type: "matchRepository"}
}]' "$policy")
printf '%s\n' "$merged" >"$policy"
install -D -m 0644 "$1" "$root$key"
