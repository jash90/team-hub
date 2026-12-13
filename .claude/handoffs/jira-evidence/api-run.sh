#!/bin/bash
# api-run.sh <account slug> <dir> <budget usd> <brief file> <out json> [extra claude args]
# Runs one claude -p on an API key from keyvault; the key lives only in this process.
set -eu
slug=$1 dir=$2 budget=$3 brief=$4 out=$5; shift 5
file=/tmp/kv_secrets/$slug.env; [ -f "$file" ] || { echo "no key for $slug"; exit 3; }
set -a; . "$file"; set +a
var=KV_$(echo "$slug" | tr 'a-z-' 'A-Z_'); key=${!var}
for name in $(compgen -e | grep '^KV_'); do unset "$name"; done
cd "$dir"
ANTHROPIC_API_KEY="$key" exec claude --bare -p --max-budget-usd "$budget" --output-format json "$@" < "$brief" > "$out" 2> "$out.err"
