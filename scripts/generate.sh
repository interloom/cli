#!/usr/bin/env bash
# Fetch the latest OpenAPI spec into api/openapi.json.
#
# The CLI passes JSON through raw, so nothing is generated from the spec; it is
# tracked so that endpoint changes show up in diffs (see the
# syncing-api-endpoints skill).
set -euo pipefail

# Defaults to dev; override with SPEC_URL to fetch from another instance,
# e.g. SPEC_URL=http://localhost:8000/api/v1/public/openapi.json ./scripts/generate.sh
SPEC_URL="${SPEC_URL:-https://dev.interloom.com/api/v1/public/openapi.json}"
SPEC="api/openapi.json"

# Run from the repo root regardless of where the script is invoked.
cd "$(dirname "$0")/.."

echo "fetching latest spec from $SPEC_URL"
curl -fsSL "$SPEC_URL" -o "$SPEC"
echo "updated $SPEC"
