#!/usr/bin/env bash
# Push refs of the kotlin submodule to hafacc/rmapi-kt with the deploy key in
# $RMAPI_KT_DEPLOY_KEY, e.g. `push-rmapi-kt.sh HEAD:refs/heads/main`. See kotlin/RELEASING.md.
set -euo pipefail
: "${RMAPI_KT_DEPLOY_KEY:?set RMAPI_KT_DEPLOY_KEY to the deploy key of hafacc/rmapi-kt}"
cd "$(dirname "$0")/../kotlin"

key=$(mktemp)
trap 'rm -f "$key"' EXIT
printf '%s\n' "$RMAPI_KT_DEPLOY_KEY" > "$key"
# actions/checkout rewrites git@github.com: URLs to HTTPS with its own token, which can't push here
GIT_SSH_COMMAND="ssh -i $key -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new" \
  git push ssh://git@github.com/hafacc/rmapi-kt.git "$@"
