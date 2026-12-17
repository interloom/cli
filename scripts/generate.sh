#!/usr/bin/env bash
set -euo pipefail

SPEC_URL="${SPEC_URL:-https://dev.interloom.com/api/v1/public/openapi.json}"
SPEC="api/openapi.json"

cd "$(dirname "$0")/.."

echo "fetching latest spec from $SPEC_URL"
curl -fsSL "$SPEC_URL" -o "$SPEC"
echo "updated $SPEC"
