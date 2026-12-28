# interloom

An agent-first command line interface for the Interloom REST API.

Output is JSON by default. Errors are a JSON envelope on stderr with stable exit
codes (auth, not found, validation, usage, generic), so the CLI is easy to drive
from scripts and agents.

## Install

```sh
# npm (installs the right prebuilt binary for your platform)
npm i -g @interloom/cli

# or from source with Cargo
cargo install --locked --git https://github.com/interloom/cli
```

Or grab a prebuilt binary from the [releases](https://github.com/interloom/cli/releases).

Existing configs work without migration.

If you saved a shell completion script, regenerate it after you upgrade.
The old scripts call `__complete`, which the Rust CLI no longer provides.
Run `interloom completion bash --help` for installation instructions. For other
shells, replace `bash` with `zsh`, `fish`, or `powershell`.

Use decimal numbers for numeric flags. For example, `--limit 010` now means
10 instead of 8. Help formatting, error messages, JSON field order and character
escaping can differ. In scripts, check the exit code and parse JSON fields.
The CLI sends `--data` and `--file` request bodies without changes.

## Authentication

`auth login` stores a long-lived API key for an instance. It defaults to
`app.interloom.com`; pass another instance as an argument (a short name like
`dev`, a host like `dev.interloom.com`, or a local address like `localhost:8080`,
which always uses http).

The API key is **never** read from a flag. It comes from piped stdin, then
`INTERLOOM_API_KEY`, then a hidden interactive prompt. When prompting, the
instance's personal-tokens page is opened in your browser so you can create a
key, then paste it back. Pass `--organization-slug` to open a specific
organization's page (`/<slug>/personal-tokens`):

```sh
# Pipe the key (recommended for CI / agents)
echo "$MY_KEY" | interloom auth login dev

# Opens <base-url>/personal-tokens to create a key, then prompts for it
interloom auth login

# Verify the credentials and show the authenticated user and organization
interloom auth status
```

Each saved set of credentials is a **config**, identified by the instance host
and the key's organization and named `<host>-<org>` (e.g. `dev-acme`), so the
same host can hold several organizations side by side. Configs live in
`~/.config/interloom/<config-name>.json`; the current one is tracked in
`~/.config/interloom/config.json`.

### Switching configs

```sh
interloom config list              # list saved configs (marks the current one)
interloom config use dev-acme      # set the current config
interloom config current           # print the current config
interloom config delete dev-acme   # remove a saved config (does not revoke the key)
```

### Environment overrides

These always override the saved config:

| Variable             | Purpose                          |
| -------------------- | -------------------------------- |
| `INTERLOOM_API_KEY`  | API key                          |
| `INTERLOOM_BASE_URL` | API base URL                     |
| `INTERLOOM_CONFIG`   | config to use                    |

You can also override per-invocation with `--config-name/-c` and `--base-url`.

## Resources

`spaces`, `cases`, `notes`, `procedures`, `agents`, and `tools` use the standard
resource commands supported by their API endpoints:

```sh
interloom cases list
interloom cases get <id>
interloom cases create --title "New case" --description "Details"
interloom cases update <id> --status completed
interloom cases delete <id>
```

`create`/`update` accept the body either as **typed field flags** or as raw
JSON. The common fields are exposed as flags (run `<resource> create --help` to
see them); repeatable fields like `--tags` take a comma-separated list or repeat
the flag. Required-on-create fields are marked `(required)` in help.

```sh
interloom notes create --title "Note" --body "..." --space-id <id> --tags a,b
interloom agents update <id> --model gpt-5 --reasoning-effort HIGH
```

Agent creation accepts `--skill-ids <id-1>,<id-2>` to equip up to 100 skills on
the new agent. MCP `agents_create` accepts the same `skill_ids` array. This is
create-only; use `agents skills equip/remove` to change an existing agent.

Note and Case creation accept `--idempotency-key <key>` with field flags or a raw body.
Choose a key of 1–255 characters. Retrying with the same key and body within
7 days returns the original result instead of creating another object. A different
body with the same key returns HTTP 409 `idempotency_key_reused`. The CLI does
not generate keys or retry automatically. MCP `notes_create` and `cases_create` accept the
separate `idempotency_key` argument; it is an HTTP header, not a body field.

Spaces are private by default. Use `spaces create --name "Shared space"
--is-public` to give everyone in the organization access and automatic
membership. Use `--is-public=false` for an explicit private setting. Visibility
cannot change after creation. The MCP `spaces_create` tool accepts the boolean
`is_public` argument too.

Organizations can restrict Space and Agent creation to managers and owners.
When that restriction applies, the API returns HTTP 403 with
`space_creation_not_allowed` or `agent_creation_not_allowed`. The CLI reports
the API error; it does not change organization permissions.

Raw JSON still works via `--data/-d` (inline), `--file/-f` (a path, or `-` for
stdin), or piped stdin — use it for fields without a flag (e.g. a procedure's
`stages`). Field flags and a raw body are mutually exclusive.

```sh
interloom cases create -d '{"title":"New case"}'
interloom cases update <id> -f patch.json
```

`agents` and `tools` have no `delete`. `users` is read-only (`list`, `get`) and
adds `me`. `models` is list-only for discovering model IDs accepted by agent
commands.
`secrets` supports `list`, `create`, and `delete`; secret values are never
returned by the API.
`case-ingestions` imports cases from JSONL manifest files and exposes ingestion
status plus failed-entry pagination.
`databases` describes database schemas, queries bounded pages of selected
columns, calculates aggregate values, and adds or replaces rows. It also
supports `list`, `create`, and `delete`, but not `update`.

### Listing and pagination

```sh
interloom cases list --space-id <id> --sort created_at --direction desc
interloom cases list --parent-case-id <id> --sort position --direction asc
interloom cases list --status open --status started   # repeat for multiple statuses
interloom cases list --limit 50 --cursor <next_cursor>
interloom notes list --all          # fetch every page into one list
```

Unscoped `cases list` sends `sort=created_at&direction=desc` by default. Lists
scoped to a Space or parent Case send `sort=position&direction=asc` for
case-tree browsing.

Available list filters per resource:

| Resource     | Filters                                                       |
| ------------ | ------------------------------------------------------------- |
| `spaces`     | —                                                             |
| `cases`      | `space-id`, `parent-case-id`, `assignee-id`, `status` (repeatable), `sort`, `direction` |
| `notes`      | `space-id`, `case-id`, `thread-id`, `sort`, `direction`       |
| `procedures` | `space-id`                                                    |
| `databases`  | `space-id` (required)                                         |
| `models`     | —                                                             |
| `tools`      | —                                                             |
| `secrets`    | —                                                             |
| `skills`     | `scope`, `search`, `agent-id`                                  |
| `files`      | `space-id`, `case-id`, `sort`, `direction`                    |

### Skills

```sh
interloom skills list --scope managed --search example
interloom skills list --scope equipped --agent-id <agent-id> --all
interloom skills get <skill-id>
interloom skills create --name Example --description "Example skill" --instructions "Follow the review checklist."
interloom skills update <skill-id> --instructions ""
interloom skills update <skill-id> --manager-id <human-user-id>
interloom skills delete <skill-id>
interloom agents skills equip <agent-id> <skill-id>
interloom agents skills remove <agent-id> <skill-id>
```

List scopes are `discovery` (default), `managed`, `eligible`, and `equipped`.
Lists return metadata and permission fields, never instructions. Get returns
instructions only to owners, managers, or callers with access through an
equipped agent. Creating a skill does not equip it. Updates change only supplied
fields; an empty string clears instructions and null is rejected. Owners and
managers can edit content. Only the owner can delete a skill; other callers get
HTTP 403 `skill_owner_required`. Deleting a skill also removes it from all
equipped agents. A successful delete returns
`{"id":"<skill-id>","deleted":true}`. Delete does not accept an idempotency key;
a missing skill returns HTTP 404 `skill_not_found`.

Equip requires skill management and agent configuration permission. Remove
requires agent configuration permission, not skill management. Removing an
absent assignment, including an unknown skill ID, succeeds without changing
anything. It does not delete the skill. Assignment commands return `agent_id`,
`skill_id`, and `equipped` (true after equip, false after remove).

Only the owner can transfer skill ownership to an active human member of
the same organization; other callers get HTTP 403 `skill_owner_required`. Send `manager_id` alone, through `--manager-id` or MCP
`skills_update`; do not combine it with content fields or an idempotency key.
Null is rejected. Both the old and new owner lose any additional manager
grants. Other managers, content, and agent assignments stay unchanged.

Create, content update, equip, and remove accept `--idempotency-key`. Reuse a key with
the same request for up to seven days; a different body returns HTTP 409.
A keyed retry returns the original result only while the caller can still read
the skill; otherwise it returns HTTP 404 `skill_not_found`.
The CLI does not generate keys or retry automatically.

MCP exposes `skills_list`, `skills_get`, `skills_create`, `skills_update`, `skills_delete`,
`agents_skills_equip`, and `agents_skills_remove`. Assignment tools require
`agent_id` and `skill_id`. Delete requires `id`. Create, content update, equip,
and remove accept the separate `idempotency_key` argument, which is sent as a
header, not in the request body.

### Relationships

List the resources connected to a Space, Case, Note, Procedure, Agent, File, or
User. Relationship lists use the same cursor pagination flags as other lists.

```sh
interloom cases relationships <case-id>
interloom cases relationships <case-id> --limit 50 --cursor <next_cursor>
interloom cases relationships <case-id> --all
```

Each item contains the linked resource `id`, `type`, and `url`. When available,
it also contains `relationship_type` and `relationship_direction` relative to
the requested resource. Database links use the resource type `DATABASE`.

### Expectations

```sh
interloom cases expectations <case-id>
interloom procedures expectations <procedure-id>
interloom stages expectations <stage-id>
interloom procedure-stages expectations <procedure-stage-id>
```

These read-only commands return the directly attached root suite and checks in
stored order. They do not run evaluation, modify reviews, or combine stage
expectations. A missing or inaccessible suite returns HTTP 404
`expectations_not_found`. Applying a procedure copies its direct expectations
to the case.
There are no pagination flags.

Set a complete definition for a stage, procedure stage, case, or procedure with a raw JSON body
(`--data`, `--file`, or stdin):

```sh
interloom expectations set --data '{"target":{"type":"STAGE","id":"<stage-id>"},"checks":[{"title":"Review the result","definition":{"type":"human_review"}}]}'
```

Targets must be `STAGE`, `PROCEDURE_STAGE`, `CASE`, or `PROCEDURE`, and you must have edit permission.
Check definitions use `human_review`, `output_assertion`, `state_assertion`,
`tool_calls`, or `llm_judge`. An `llm_judge` (Model) check has a model grade the
completed work against the check title; set `model` to a model ID from
`models list`, or null for the organization's default. Saved Model checks
that you send unchanged are kept.
A target can have up to 10 Model checks, because each one runs separately and
adds time and cost; merge related criteria into one check. A request that adds
more is rejected. A target that already has more stays editable, so you can
reduce it.
Output assertions support only stages and procedure stages.
Supply at least one check. This creates or replaces the complete definition;
it does not append checks. Omitted `mode` and `is_gating` reset to `all` and
`false`. Identical submissions leave the suite unchanged. Changed check lists
receive new IDs; unchanged lists retain their IDs. Do not send check IDs.
MCP `expectations_set` accepts the same request body in its required `data`
argument.

For state-assertion scopes, use `object_type: "CASE"` for cases. The schema no
longer accepts `"TASK"`. Raw expectation bodies pass through unchanged; update
existing caller payloads to use `"CASE"`.
Scopes also accept `object_type: "SKILL"`. State assertions check only `id`,
`type`, and supported properties stored in the object graph.

Text comparisons in state, output, and tool-call assertions accept `op` values
`equals`, `not_equals`, `str_contains`, `str_starts_with`, `str_ends_with`, and
`regex`; state assertions also accept `in`, `gte`, and `lte`. A `regex` value is
a non-empty RE2 pattern without slash delimiters, up to 512 UTF-8 bytes and 256
compiled instructions. It matches anywhere in the text and is case-sensitive
unless you add an inline flag such as `(?i)`. Lookaround and backreferences are
not supported. Text over 1 MiB produces an evaluation error; it is not
truncated.

Delete a stage, procedure-stage, case, or procedure suite with `interloom expectations delete
<suite-id>`, or MCP `expectations_delete` with the suite ID in `id`. Use the
root suite's `id` from a read or set response, not `target.id`. This deletes the
suite and its owned checks and requires target edit permission. A successful
deletion returns `{"id":"<suite-id>","deleted":true}`. Missing or inaccessible
suites, unsupported owner types, and repeated deletion return HTTP 404
`expectations_not_found`. Deletion dismisses pending human reviews; a waiting
stage or case can then continue. Recorded results remain in history.
Set and delete return HTTP 409 `expectations_being_graded` during grading;
try again shortly. The CLI does not retry automatically.

MCP exposes `cases_expectations`, `procedures_expectations`,
`stages_expectations`, and `procedure_stages_expectations`, each with a required
`id` argument. The stage command groups expose only `expectations`; they do not
add stage list, create, update, or delete endpoints.

### Case recommendations

```sh
interloom cases similar-cases <case-id> --limit 10
interloom cases relevant-objects <case-id> --limit 20
```

These commands return ranked results without pagination (`--all` and `--cursor`
are not supported). Similar cases accept limits from 1 to 30, with a server
default of 10. Relevant objects accept limits from 1 to 100, with a server
default of 20. Limits do not change scores. Scores are comparable only within
one response and are not confidence estimates.

Both commands use the containing root case. Similar cases combine semantic
and shared-object matches. Responses include `anchor_case` and `data`;
similar cases also include a nullable `score_source`. Relevant objects contain
links and titles, not object contents. Their `source_cases` are stored links,
not ranking contributions. These commands are not exposed as MCP tools.

### Case stages

`interloom cases stages <case-id>` returns all stages in order as a `data`
array, without pagination. MCP exposes `cases_stages` with required `case_id`.
Stage positions increase but are not consecutive. Status is `pending`,
`in_progress`, `waiting`, `completed`, `blocked`, or `skipped`; `in_progress`,
`waiting`, and `blocked` identify the current stage. Assignee, title, start
time, and completion time can be null.

### Space email addresses

```sh
interloom spaces email-addresses get <space-id>
interloom spaces email-addresses configure <space-id> -d '{"local_part":"example","previous_alias_inbound":"retain"}'
interloom spaces email-addresses configure <space-id> -d '{"local_part":"inbound","previous_alias_inbound":"retain","set_as_sender":false}'
interloom spaces email-addresses configure <space-id> -d '{"local_part":null,"previous_alias_inbound":"disable"}'
interloom spaces email-addresses disable <space-id> <local-part>
```

Configure selects the outbound alias on the instance domain. Both JSON fields
are required: `local_part` selects an alias, or null clears the selection;
`previous_alias_inbound` explicitly retains or disables the previous alias's
inbound routing. Disabled names remain reserved. Responses contain `domain`
and `addresses`, with `local_part`, `inbound_enabled`, and `is_outbound` per alias.
Configure and disable accept `--idempotency-key` for safe retries.

The optional `set_as_sender` field defaults to true. Set it to false to enable
incoming mail for an alias without changing the outbound sender. This requires
a non-null `local_part` and `previous_alias_inbound: "retain"`. CLI JSON bodies
and MCP `data` objects both support this field.

MCP exposes `spaces_email_addresses_get`, `spaces_email_addresses_configure`,
and `spaces_email_addresses_disable`. All require `space_id`; configure also
requires a `data` object, and disable requires `local_part`. Writes accept
`idempotency_key` separately from the body.

### Space triggers

Get or update the triage trigger applied to new cases in a Space. Updates use
the trigger JSON shape from the API schema; set `trigger_type` to `null` to
disable the trigger.

```sh
interloom spaces trigger get <space-id>
interloom spaces trigger update <space-id> -d '{"trigger_type":"assignee","assignee_id":"<user-or-agent-id>"}'
interloom spaces trigger update <space-id> -d '{"trigger_type":null}'
```

### Space members

List the users with access to a Space, add or update a membership, or remove a
member. Membership roles accepted by writes are `member`, `manager`, and
`viewer`.

```sh
interloom spaces members list <space-id>
interloom spaces members add <space-id> <user-id> --role viewer
interloom spaces members remove <space-id> <user-id>
```

### Space quality watches

List the stage metrics that a Space watches and the ones it can watch, or add
and remove watches for everyone in the Space. Both commands require Space
manager or owner access. Each item has a `procedure_stage` target, a `metric`
(`pass_rate` or `average_elapsed_seconds`), and a `status` (`watched` or
`available`); the list has no values or dates. The `set` body needs both
`watch` and `unwatch` arrays. New watches go last. Adding an existing watch or
removing a missing one does nothing. MCP exposes `spaces_quality_watches_list`
and `spaces_quality_watches_set`.

```sh
interloom spaces quality-watches list <space-id>
interloom spaces quality-watches set <space-id> -d '{"watch":[{"target":{"type":"procedure_stage","id":"<procedure-stage-id>"},"metric":"pass_rate"}],"unwatch":[]}'
```

### Databases

List databases in one space with `databases list --space-id <space-id>`.
The list supports `--limit`, `--cursor`, and `--all` without loading rows.
Create a database with `databases create -f database.json`, using this body:

```json
{"space_id":"<space-id>","key":"example_records","title":"Example records","schema":{"columns":[{"name":"row_id","type":"string"},{"name":"status","type":"string","nullable":true}],"row_key_column":"row_id"}}
```

The initial schema accepts at most 100 columns. Its row-key column
must be a non-nullable string. Creation with a compatible schema and the same
space-local key returns the existing database without changing its title,
rows, or revision. An incompatible schema returns `database_schema_conflict`.
The scalar fields have `--space-id`, `--key`, and `--title` flags, but the
required nested `schema` needs a complete raw JSON body (`--data`, `--file`,
or stdin). Raw JSON and field flags cannot be combined.

Append optional columns with `databases add-columns <database-id> -f columns.json`:

```json
{"expected_revision":3,"columns":[{"name":"reviewed","type":"boolean","description":"Review completed"}]}
```

First use `databases get` to obtain the current revision and column names.
Existing columns and the row key cannot change. Existing rows read as null in
each new column. For an exact retry, keep the original revision and columns;
the API returns the committed result with `idempotent_replay: true`. A stale
or different request returns `write_conflict`. This command is not exposed
as an MCP tool.

Use `databases delete <database-id>` to permanently delete a database, its
rows, and its write-idempotency records. There is no revision precondition.

Describe a database without loading rows, query up to 100 rows from selected
columns, or calculate up to 10 named aggregate values. Query and aggregate
requests accept the JSON body through `--data`, `--file`, or stdin. Equality
filters are optional. Queries also support one scalar sort. Pass `next_cursor`
back as `cursor` in the next query request; restart without a cursor if the
database revision changes.

```sh
interloom databases get <database-id>
interloom databases query <database-id> -d '{"selected_columns":["row_id","status"],"page_size":100}'
interloom databases query <database-id> -f query.json
interloom databases aggregate <database-id> -d '{"expressions":[{"name":"rows","function":"count"},{"name":"total","function":"sum","column":"amount"}]}'
```

Use `databases upsert <database-id> -f batch.json` to add or fully replace rows.
The command also accepts `--data` or stdin. Fetch the schema and revision with
`databases get` first. The body must contain `expected_revision` and `rows`:

```json
{"expected_revision":4,"rows":[{"row_id":"example-1","status":"open"}]}
```

Use the actual revision and declared column names from your database. Each row
must include its key and all required columns. Omitted optional values become
null; this is not a partial update. Send decimals, UUIDs, and timestamps as
strings, with a timezone for timestamps. Aim for 100–250 rows per batch. The
limits are 1,000 rows per request, 64 KiB per row, and 5 MiB per batch (compact,
normalized UTF-8 JSON). A database can hold up to 100,000 rows.

Use the revision returned with the rows you read as `expected_revision`.
Each new batch, including an empty batch, advances the revision once. Later
writes to other row keys do not prevent the batch from being applied. A later
insert, replacement, or deletion of a batch row key, or a revision more than
1,000 revisions old, returns `write_conflict` without writing. If a response
is lost, retry the same rows with the original `expected_revision` to get the
original result. On `write_conflict`, read the affected rows again and revise
the batch before retrying.

## Files

Files use the shared `list`/`get`/`update`/`delete` plus `upload` and `download`:

```sh
interloom files upload ./report.pdf --space-id <id>
interloom files update <id> --name revised-report.pdf
interloom files download <id> --out ./report.pdf
interloom files download <id> > report.pdf      # stream to stdout
```

File updates accept `--name`, or `name` in MCP `files_update`. Include the
extension. Renaming keeps the file ID and content unchanged. Omit the name to
keep it; null, empty, and whitespace-only names are rejected by the API.

File responses can include `thumbnail_urls` with short-lived signed URLs for
WebP previews: `small` is 192 pixels wide and `large` is 480 pixels wide. The
CLI and MCP return these URLs unchanged. The field is null when the
`rasterizer-thumbnails` feature flag is off. A preview URL returns HTTP 404
when no thumbnail is available, including unsupported file types or temporary
rendering failures. The first preview request after upload or replacement
renders the thumbnail and can take a few seconds. Read the file again to get
fresh URLs. `files download` still downloads the original file.

## Dictation

Transcribe one local audio clip with the organization's voice model:

```sh
interloom dictation transcribe ./clip.m4a
interloom dictation transcribe ./clip.webm --languages de,en --recorded-seconds 4.2
interloom dictation transcribe ./clip.bin --content-type audio/ogg --thread-id <thread-id>
```

The CLI sends the raw file bytes and returns `{"text":"..."}`. It infers the
content type from the extension (`.m4a`, `.mp4`, `.aac`, `.mp3`, `.ogg`,
`.oga`, `.opus`, `.wav`, `.webm`, `.flac`); use `--content-type` for other
names. Supported types are `audio/flac`, `audio/mp4`, `audio/mpeg`,
`audio/ogg`, `audio/wav`, `audio/webm`, and `audio/x-wav`. Clips can be up to
25,000,000 bytes.

`--languages` takes up to five ISO 639-1 codes, most likely first;
single-language models use the first. Omit it for automatic detection.
`--recorded-seconds` (0–86,400) and `--thread-id` only add usage metrics. The
service does not store the audio or the transcript.

Errors: `403 dictation_unavailable` (dictation off or no voice model),
`400 empty_audio`, `413 audio_too_large`, `415 unsupported_audio_type`,
`502 transcription_failed`, and `504 transcription_timed_out`.

MCP exposes `dictation_transcribe` with a required local `audio` path and
optional `content_type`, `languages`, `recorded_seconds`, and `thread_id`.

## Case ingestions

```sh
interloom case-ingestions create ./manifest.jsonl --space-id <id>
interloom case-ingestions get <id>
interloom case-ingestions errors <id> --limit 50
interloom case-ingestions errors <id> --all
```

## Users

```sh
interloom users me        # the authenticated user
interloom users list
interloom users get <id>
```

Each user has `is_agent`, which is true for agents and personal assistants.
It is also true for agents that `agents list` omits because you cannot access
them.

### Pinned items

List, add, or remove the API key user's pins. The list keeps the user's order,
has no pagination, and omits pins the user cannot open. Pin types are `CASE`,
`DATABASE`, `FILE`, `NOTE`, `PROCEDURE`, `SKILL`, `SPACE`, `TOOL`, and `USER`
(use `USER` for agents); the CLI changes the type to upper case. Pinning again
keeps the position. A user can have at most 50 pins (HTTP 409 at the limit),
and an object the user cannot read returns HTTP 404. `remove` takes the object
ID, does not delete the object, and succeeds when the object is not pinned.
MCP exposes `users_pinned_items_list`, `users_pinned_items_add`, and
`users_pinned_items_remove`.

```sh
interloom users pinned-items list
interloom users pinned-items add case <case-id>
interloom users pinned-items remove <object-id>
```

## Quality metrics

Read stage quality for a `space`, `procedure`, or `procedure_stage` (source
stages, Space managers and owners only), or for a visible `case` or `stage`
(runtime stages):

```sh
interloom quality-metrics get space <space-id>
interloom quality-metrics get case <case-id> --completed-at-from 2026-12-01T00:00:00Z --completed-at-to 2027-01-01T00:00:00Z
```

Counts include completed pass and fail attempts, also retries. `pass_rate` is a
fraction, or null when no attempt was evaluated. Source scopes return
`average_elapsed_seconds`; case scopes return `elapsed_seconds`, and
`case_quality` when case-level observations exist. Decimals are JSON strings.
`--completed-at-from` (inclusive) and `--completed-at-to` (exclusive) filter by
completion time, and `--as-of` (inclusive) sets the observation cutoff. All
bounds need a timezone offset; omitted bounds mean all time up to now. An
invalid range returns HTTP 400. For agent usage and cost, use the usage
commands. MCP exposes `quality-metrics_get`.

## Activity

List the conversations relevant to the API key owner, latest activity first:

```sh
interloom activity list --limit 30
interloom activity list --all
```

The list covers cases the owner follows (created, assigned, posted in, or
mentioned in), cases with an agent request for the owner, and the owner's Odin
chats. Each item has `kind` (`case` or `assistant_chat`), `id`, `title`,
`thread`, `last_activity_at`, `reasons` (`following`, `mentioned`, `request`),
`viewer_has_updates`, `pending_request_count`, `request_ids`, and
`latest_mention_event_id`. Read requests with `agent-requests get` and events
with `threads events`. A sub-case is its own item. Listing does not mark
anything as viewed. New activity moves a conversation to the top, so reload
the first page to see it. There is no `get` command. MCP exposes
`activity_list`.

## Agent requests

```sh
interloom agent-requests list --all
interloom agent-requests get <id>
interloom agent-requests answer <id> --selected-option-ids <option-id> --answer-text "Use this option."
interloom agent-requests answer <id> --data '{"answer_text":"Another answer"}'
interloom agent-requests dismiss <id>
```

The list contains pending requests in the API key owner's Inbox, newest first.
Answered and dismissed requests leave the list. A page can be short or empty
while `has_more` is true; use `--all` or follow `next_cursor`.
Get can read requests in cases and Odin chats that the API key owner can read.

Answer accepts typed fields or JSON through `--data`, `--file`, or stdin.
Use option IDs from the request, not their labels. Binary and single-choice
requests accept at most one option; multiple-choice requests accept several.
Answer text can replace option selection. An answer closes the request for
everyone and resumes the agent. Dismissal closes it without an answer, does
not resume the agent, and blocks a waiting stage.

Repeating the same answer or dismissal returns the closed request. Conflicting
actions return `409 agent_request_closed`; inactive work can return
`409 agent_request_obsolete`. Invalid answers return
`400 invalid_agent_request_answer`.

A dismissed request has a `closure_reason`: `human_dismissed` when a person
dismissed it, or `work_cancelled`, `work_replaced`, `case_closed`,
`integration_disabled`, or `integration_deleted` when Interloom closed it.

MCP exposes `agent-requests_list`, `agent-requests_get`,
`agent-requests_answer`, and `agent-requests_dismiss`. Action tools take `id`;
answer also takes `answer_text` and `selected_option_ids`, or a raw `data` object.

## Agent tools

List or replace the tools assigned to an Agent. For assistants, replacement
accepts only custom tool IDs. Existing built-in tools remain assigned. An empty
`tool_ids` list removes custom tools but keeps an assistant's built-in tools.

```sh
interloom agents tools list <agent-id>
interloom agents tools replace <agent-id> --tool-ids <tool-id-1>,<tool-id-2>
interloom agents tools replace <agent-id> -d '{"tool_ids":[]}'
```

## Custom tools

Create and update custom tools with the standard `tools` commands. A tool's
`input_schema` is a nested JSON object, so create requests should use a JSON
body; scalar and repeatable update fields are also available as flags.

```sh
interloom tools create -f tool.json
interloom tools update <tool-id> --description "Updated description"
interloom tools update <tool-id> --secret-ids <secret-id-1>,<secret-id-2>
```

Owners and managers can edit a tool; `is_editable` shows whether you can.
With `--secret-ids`, you can keep or remove any attached secret, but you can
newly attach only secrets you created. Only the owner can transfer ownership
with `--manager-id`, sent alone; other callers get HTTP 403
`tool_owner_required`. Attached secrets stay attached after a transfer. Both
the old and new owner lose any additional manager grants; other managers stay.

Use `outbound-networks list` to find available sandbox network IDs. This list
has no pagination. Set `--outbound-network <id>` on `tools create` or `tools
update`. Creation defaults to `internet`; omitting the field on update keeps
the current setting. The same field is available to MCP tools.

```sh
interloom outbound-networks list
interloom tools update <tool-id> --outbound-network disabled
```

`internet` allows direct internet access. `disabled` blocks outbound traffic.
An egress lane ID routes TCP traffic through its `public_ip_prefix` range.
DNS and other UDP traffic do not use that range. If a lane is removed, tools
that use it fail to run. Tool details include `outbound_network`; internal
tools return null for this field.

## Secrets

Create, list, or delete organization secrets. The API never returns stored
secret values.

```sh
interloom secrets create --name EXAMPLE_API_TOKEN --value "$EXAMPLE_API_TOKEN"
interloom secrets list
interloom secrets delete <id>
```

## Models

```sh
interloom models list
```

## Assistant chats

List, create, or delete the API key owner's personal Odin chats in the key's organization:

```sh
interloom assistant-chats list --limit 30
interloom assistant-chats list --cursor <next_cursor>
interloom assistant-chats list --all
interloom assistant-chats create
interloom assistant-chats delete <chat-id>
```

Lists are newest first. Creation takes no body and returns an empty chat with
a `thread` link. Use that thread ID with `threads messages create` to send a
message and `threads events` to read replies. Sending returns the submitted
event; assistant replies arrive asynchronously. The API has no chat get or
update endpoint. These commands are not exposed as MCP tools.
Chat responses include an optional `title`, generated from the first message.
The title is null until generation completes.

Creation accepts `--idempotency-key <key>` (1–255 characters). Reuse the key
within seven days to receive the same chat. The key is sent as an HTTP header;
creation still sends no body. The CLI does not generate keys or retry automatically.

Deletion permanently removes the chat and its thread and stops runs in progress.
Pass the chat ID, not its thread ID. Legacy Odin chats can also be deleted.
Success returns `{"id":"<chat-id>","deleted":true}`. Missing, other users', and
already deleted chats return HTTP 404 `assistant_chat_not_found`.

## Threads

Threads have no collection list. `get` fetches a single thread, `events` lists
its event stream with cursor pagination, and `messages create` posts a message:

```sh
interloom threads get <id>
interloom threads events <id> --limit 50 --direction desc
interloom threads events <id> --cursor <next_cursor>
interloom threads events <id> --all      # fetch every page into one list
interloom threads messages create <id> --text "Hello from the CLI"
interloom threads messages create <id> --text "See attached" --file-ids <file-id>
interloom threads messages create <id> -d '{"text":"Hello from JSON"}'
```

Message creation accepts `--idempotency-key` with typed flags or a raw body.
MCP `threads_messages_create` accepts `idempotency_key` separately from the
body. Reuse a key with the same body within seven days to receive the original
result without a duplicate message. A different body with the same key returns
HTTP 409. The CLI does not generate keys or retry automatically.

The API saves text longer than 40,000 characters as an attached text file.
The message then keeps the beginning of the text and every mention. The CLI
sends the full text unchanged; inspect the returned event for attachments.

Thread event payloads can also contain `agent_invocation` links. Use the
linked invocation ID to inspect an agent execution.

## Invocations

Invocations are read-only agent executions, not individual LLM turns. There is
no collection list or write command. Discover IDs through thread events:

```sh
interloom invocations get <id>
interloom invocations steps <id> --limit 50
interloom invocations steps <id> --cursor <next_cursor>
interloom invocations steps <id> --all
```

Steps are ordered by creation time and ID. Tool-call steps include raw inputs
and outputs, which may contain sensitive data. Thinking and reasoning-summary
steps expose metadata only; their content is withheld. Final responses remain
in thread messages. Invocations and steps include nullable `token_usage` counts.
Metrics can arrive late. Cache-read and cache-write counts are included in input
tokens, not additional tokens. Step counts are allocated shares of an LLM response;
visible steps can exclude final or unsaved steps, so their sum can differ from the
invocation total. Per-step costs are not exposed.

## Usage

```sh
interloom cases usage <case-id>
interloom spaces usage <space-id>
interloom spaces usage breakdowns <space-id> --group-by case
interloom spaces usage breakdowns <space-id> --group-by model --limit 20
interloom spaces usage breakdowns <space-id> --group-by agent
```

Usage covers all time; date filters are not available. Case totals include
descendants. Space totals and breakdowns require owner or manager access.
Breakdowns require `--group-by case|model|agent`. Groups are ordered by group key,
not usage. Omit `--limit` for all groups, or supply an integer of at least 1.
There are no `--cursor` or `--all` flags for these commands.

Metrics can arrive late. With no metrics, counts are zero and token totals and
averages are null. The CLI preserves the API values without calculating totals.
Cache reads are included in input tokens. Interactions count distinct LLM calls
plus tool-call steps. Costs are customer costs in EUR; they can be incomplete or
null when customer pricing is disabled or no priced usage exists.

Case groups use the recorded root case and its space. Model and agent groups,
like Space totals, use the invocation's recorded space. Thus, case breakdown
totals can differ from Space totals. Deleted cases and agents can remain in groups.
These usage commands are not exposed as MCP tools.

## MCP server

`mcp` runs a Model Context Protocol server that exposes the CLI's API operations
as MCP tools. It uses stdio by default, so MCP clients can launch it directly as
`interloom mcp`. API calls use your saved CLI config token and the normal
environment overrides.

```sh
interloom auth login              # if you have not saved credentials yet
interloom mcp
```

Pass `--http` to serve Streamable HTTP instead of stdio. The HTTP endpoint has
no MCP auth because it only binds to loopback addresses.

```sh
interloom mcp --http
# MCP endpoint: http://127.0.0.1:8765/mcp

interloom mcp --http --addr 127.0.0.1:9000 --config-name dev-acme
```

For safety, HTTP `--addr` must be `localhost` or a loopback IP. Use `--endpoint`
with `--http` to change the HTTP path if your MCP client expects a different one.

The server uses the official [Rust MCP SDK](https://github.com/modelcontextprotocol/rust-sdk).
HTTP clients must accept both `application/json` and `text/event-stream`.
For sessions, send the `Mcp-Session-Id` from initialization with subsequent requests.

## Version

```sh
interloom version
```

## Development

The CLI is a single Rust binary (`src/`). The toolchain is pinned in
`rust-toolchain.toml`.

```sh
./scripts/generate.sh     # pull the latest OpenAPI spec into api/openapi.json
cargo build
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
INTERLOOM_VERSION=1.2.3 cargo build --release   # embed a version string
```

`cargo test` runs the CLI and MCP integration tests against a local API on
Linux, macOS and Windows. No API key is required.

Release tags (`v*`) start parallel Cargo builds on Linux x64, Linux ARM64,
macOS ARM64 and Windows x64. A Linux x64 runner cross-compiles the Linux ARM32
binary and checks it with QEMU. GitHub Releases and npm use the same binaries.
Pull requests that change the release workflow or npm packaging configuration
build and package all five targets as `0.0.0-dry-run` without publishing.

## License

[MIT](LICENSE) © Interloom Technologies GmbH
