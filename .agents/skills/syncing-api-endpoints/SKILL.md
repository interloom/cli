---
name: syncing-api-endpoints
description: "Regenerates the Interloom API schema and extends the CLI to cover updated and newly added endpoints. Use when the OpenAPI spec changed, after running scripts/generate.sh, or when asked to add/update CLI commands for API resources."
---

# Syncing API endpoints

Pull the latest OpenAPI spec and wire updated or new endpoints into the CLI command tree.

## How the codebase fits together

- `scripts/generate.sh` fetches the spec into the tracked `api/openapi.json`.
  Nothing is generated from it; the CLI passes JSON through raw.
- `src/commands.rs` holds the command tree. `root_for_first_arg()` registers every top-level
  command, and `api_resources()` is the resource catalog: one `Resource {...}`
  per standard REST resource. `resource_cmd()` builds the uniform verbs
  `list/get/create/update/delete` from it. You rarely touch those builders.
- `src/mcp.rs` `tools()` derives the MCP tools from the same catalog, plus
  hand-written tools for special endpoints.
- `src/client.rs` is resource-agnostic transport (one path shape drives every
  resource). Only touch it for a genuinely new transport shape.
- Special, non-uniform endpoints have their own builder in `src/commands.rs`:
  `files_cmd()` (`upload`/`download`), `users_cmd()` (read-only + `me`).
- `src/cli.rs` handles argument parsing and shell completions with `clap`. Add commands in `src/commands.rs`.
- `README.md` documents the resources, their list filters, and any special
  verbs — keep it in sync.

## Workflow

### 1. Regenerate the schema

```sh
./scripts/generate.sh
```

Defaults to the `dev` instance. Override the source if needed:
`SPEC_URL=http://localhost:8000/api/v1/public/openapi.json ./scripts/generate.sh`.

### 2. Diff the endpoint surface

Compare the committed spec against the freshly generated one so you see exactly
which paths and query params changed:

```sh
git show HEAD:api/openapi.json \
  | node .agents/skills/syncing-api-endpoints/scripts/list-endpoints.js - > /tmp/before.txt
node .agents/skills/syncing-api-endpoints/scripts/list-endpoints.js api/openapi.json > /tmp/after.txt
diff /tmp/before.txt /tmp/after.txt
```

Also skim `git diff api/openapi.json` for changed request/response
shapes on existing endpoints (the CLI passes JSON through raw, so most body
changes need no code — but they may need a README or filter update).

### 3. Map each change to the CLI

A standard REST resource exposes a collection path (`/foo`) and an item path
(`/foo/{foo_id}`). Add it once to `api_resources()` and register it in
the `COMMANDS` list in `root_for_first_arg()` with `("foo", || resource_cmd(&api_resource("foo")))`:

```rust
Resource { filters: vec![...], fields: vec![...], ..r("foo", "foo") },
```

Set the `Resource` fields from the spec:

| Spec observation                               | Resource field          |
| ---------------------------------------------- | ----------------------- |
| Only `GET` (collection + item), no write verbs | `read_only: true`       |
| Collection has no `POST`                       | `no_create: true`       |
| Item has no `DELETE`                           | `no_delete: true`       |
| Collection `GET` query params (excl. paging)   | `filters: vec![...]`    |
| Create/update request-body properties          | `fields: vec![...]`     |

List filters come from the collection `GET` query parameters, **excluding**
`limit` and `cursor`, which `list_cmd` adds. Reuse `F_SPACE_ID`, `F_CASE_ID`,
`F_SORT`, and `F_DIRECTION` when the names match; declare others with
`fl("parent_case_id", "filter by parent Case ID")`.

Body fields come from the `Create*Request`/`Update*Request` schemas. Each scalar
or string-array property becomes `fd(name, usage)`; `name` is the snake_case
JSON key and the flag is kebab-case. Chain `.req()` for properties the create
schema requires (enforced only when the body is built from flags), `.multi()`
for arrays, `.boolean()` for booleans, and `.create_only()`/`.update_only()` to
match where the property exists. Skip nested-object properties; those stay
raw-JSON-only via `--data`/`--file`.

Current examples in `api_resources()` and `root_for_first_arg()`:

- `agents` → `no_delete: true`.
- `users` → `read_only: true` plus `me` in `users_cmd()`.
- `files` → `no_create: true` plus `upload`/`download` in `files_cmd()`.

### 4. Non-uniform endpoints

If a new path is not a plain collection/item pair — a sub-resource
(`/foo/{id}/bar`), an action (`/foo/{id}:run`), or anything multipart/binary —
don't force it through `resource_cmd`. Add a dedicated `<name>_cmd()` builder
in `src/commands.rs` modeled on `files_cmd()`, call the `Client` (extend it
only if no existing method fits), and `print_result(&raw)`. Register it in
`root_for_first_arg()`. Add a matching MCP tool in `src/mcp.rs` when agents need it.

### 5. Update the README

Reflect new resources, new list filters, new create/update field flags, removed
verbs (`readOnly`/`noCreate`/`noDelete`), and any special commands in the
relevant `README.md` sections (Resources, the filters table, and per-feature
sections like Files/Users).

### 6. Verify

```sh
cargo build
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Then spot-check a new command's help. Perform live calls only through the
credential-isolated dev workflow in step 7.

```sh
cargo run -q -- <resource> --help
```

### 7. Smoke-test against dev

When `DEV_INTERLOOM_API_KEY` is available, exercise both read and write command
paths against `https://dev.interloom.com`. Ignore any ambient
`INTERLOOM_API_KEY` or `INTERLOOM_BASE_URL`: every live command must override
both values so the dev credential cannot be sent to another instance and a
credential for another instance cannot be sent to dev. If
`DEV_INTERLOOM_API_KEY` is unavailable, skip live calls even when
`INTERLOOM_API_KEY` is set.

Validate response shapes without printing credentials or resource details.
Writes are allowed on dev: use unique, clearly named test data, clean it up when
the API supports deletion, and note any fixture that cannot be deleted. Define
and use this wrapper for every smoke-test CLI call:

For example, the secrets and Agent tools endpoints can be checked with:

```sh
test -n "${DEV_INTERLOOM_API_KEY:-}"
run_dev() {
  INTERLOOM_API_KEY="$DEV_INTERLOOM_API_KEY" \
    INTERLOOM_BASE_URL=https://dev.interloom.com \
    cargo run -q -- "$@"
}

secrets_json=$(run_dev secrets list --limit 1)
printf '%s' "$secrets_json" \
  | jq -e '(.data | type == "array") and (.has_more | type == "boolean")' >/dev/null

agents_json=$(run_dev agents list --limit 1)
printf '%s' "$agents_json" \
  | jq -e '(.data | type == "array") and (.has_more | type == "boolean")' >/dev/null

agent_id=$(printf '%s' "$agents_json" | jq -r '.data[0].id // empty')
if test -n "$agent_id"; then
  tools_json=$(run_dev agents tools list "$agent_id")
  printf '%s' "$tools_json" | jq -e 'type == "array"' >/dev/null
fi
```

Also exercise changed write endpoints. Pass secret values through stdin rather
than command-line arguments, and use a dedicated Agent fixture because the API
key may not be allowed to modify an arbitrary existing Agent:

```sh
secret_name="AMP_SCHEMA_SMOKE_$(date +%s)_$$"
secret_value=$(openssl rand -hex 24)
secret_body=$(jq -nc --arg name "$secret_name" --arg value "$secret_value" \
  '{name:$name,value:$value}')
secret_json=$(printf '%s' "$secret_body" | run_dev secrets create)
secret_id=$(printf '%s' "$secret_json" | jq -r '.id')
printf '%s' "$secret_json" | jq -e --arg name "$secret_name" \
  '(.id | type == "string" and length > 0) and .name == $name' >/dev/null
run_dev secrets delete "$secret_id" >/dev/null

agent_name="AMP Schema Smoke $(date -u +%Y-%m-%dT%H:%M:%SZ)"
agent_body=$(jq -nc --arg name "$agent_name" '{name:$name}')
agent_json=$(printf '%s' "$agent_body" | run_dev agents create)
agent_id=$(printf '%s' "$agent_json" | jq -r '.id')
current_tools=$(run_dev agents tools list "$agent_id")
replace_body=$(printf '%s' "$current_tools" | jq -c '{tool_ids: map(.id)}')
replaced_tools=$(printf '%s' "$replace_body" \
  | run_dev agents tools replace "$agent_id")
test "$(printf '%s' "$current_tools" | jq -c 'map(.id) | sort')" = \
  "$(printf '%s' "$replaced_tools" | jq -c 'map(.id) | sort')"
```

If a write test creates a resource and a later assertion fails, make a
best-effort cleanup call before reporting the failure. Agents currently have no
delete endpoint, so the dedicated smoke Agent remains in dev as test data.

Adapt these calls to the endpoints changed by the current schema update. Report
which calls passed or were skipped, but do not include returned IDs, names,
secret metadata, or other organization data.

## Conventions to preserve

- Output is JSON on stdout; pass API responses through raw via `print_result`.
- Don't add flags for the API key (see the auth rules in `auth_cmd()`).
- Keep `Client` resource-agnostic; prefer the generic methods over per-resource
  ones.
