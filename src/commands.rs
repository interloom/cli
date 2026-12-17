//! The interloom command tree: a port of the Go `cmd` package (without the
//! TUI). Help texts, flags and request shapes match the Go CLI.

use crate::cli::{Args, Cmd, Ctx, Flag, Kind};
use crate::client::{Body, Client};
use crate::config;
use crate::error::Error;
use crate::goutil::{Query, format_go_float, path_escape};
use crate::json::{self, Obj, go_quote};
use std::io::Write;

pub const IDEMPOTENCY_HELP: &str = "client key (1–255 characters); reuse with the same body for up to 7 days; different bodies return 409";
pub const HEADER_IDEMPOTENCY: &str = "Idempotency-Key";
const CURSOR_HELP: &str = "pagination cursor from a previous next_cursor";
const ALL_HELP: &str = "fetch all pages and aggregate into a single list";

pub fn version() -> &'static str {
    option_env!("INTERLOOM_VERSION")
        .filter(|v| !v.is_empty())
        .unwrap_or("dev")
}

// ---------------------------------------------------------------- resources

#[derive(Clone, Copy)]
pub struct Filter {
    pub name: &'static str,
    pub usage: &'static str,
    pub multi: bool,
}

#[derive(Clone, Copy)]
pub struct Field {
    pub name: &'static str,
    pub usage: &'static str,
    pub multi: bool,
    pub boolean: bool,
    pub on_create: bool,
    pub on_update: bool,
    pub required: bool,
}

const fn fl(name: &'static str, usage: &'static str) -> Filter {
    Filter {
        name,
        usage,
        multi: false,
    }
}

/// A field on create and update.
const fn fd(name: &'static str, usage: &'static str) -> Field {
    Field {
        name,
        usage,
        multi: false,
        boolean: false,
        on_create: true,
        on_update: true,
        required: false,
    }
}

impl Field {
    const fn req(mut self) -> Field {
        self.required = true;
        self
    }
    const fn multi(mut self) -> Field {
        self.multi = true;
        self
    }
    const fn boolean(mut self) -> Field {
        self.boolean = true;
        self
    }
    const fn create_only(mut self) -> Field {
        self.on_update = false;
        self
    }
    const fn update_only(mut self) -> Field {
        self.on_create = false;
        self
    }
    pub fn flag_name(&self) -> String {
        self.name.replace('_', "-")
    }
}

#[derive(Clone, Default)]
pub struct Resource {
    pub name: &'static str,
    pub singular: &'static str,
    pub read_only: bool,
    pub no_get: bool,
    pub no_create: bool,
    pub no_update: bool,
    pub no_delete: bool,
    pub no_paging: bool,
    pub has_relationships: bool,
    pub idempotent_create: bool,
    pub idempotent_update: bool,
    pub filters: Vec<Filter>,
    pub fields: Vec<Field>,
}

impl Resource {
    pub fn fields_for(&self, create: bool) -> Vec<Field> {
        self.fields
            .iter()
            .filter(|f| if create { f.on_create } else { f.on_update })
            .copied()
            .collect()
    }
}

const F_SPACE_ID: Filter = fl("space_id", "filter by Space ID");
const F_CASE_ID: Filter = fl("case_id", "filter by Case ID");
const F_SORT: Filter = fl("sort", "sort field: created_at or updated_at");
const F_DIRECTION: Filter = fl("direction", "sort direction: asc or desc");
const D_TAGS: Field = fd("tags", "tags (repeatable)").multi();

/// The shared resource catalog, as Go's `apiResources()`.
pub fn api_resources() -> Vec<Resource> {
    let r = |name, singular| Resource {
        name,
        singular,
        ..Default::default()
    };
    vec![
        Resource { read_only: true, ..r("agent-requests", "agent request") },
        Resource {
            idempotent_create: true,
            idempotent_update: true,
            filters: vec![
                fl("scope", "discovery (default), managed, eligible, or equipped"),
                fl("search", "search skill metadata"),
                fl("agent_id", "agent context for skill permissions and assignments"),
            ],
            fields: vec![
                fd("name", "Skill name").req(),
                fd("description", "Skill description").req(),
                fd("instructions", "Skill instructions; empty string clears them on update, null is rejected").req(),
                fd("manager_id", "transfer ownership to an active human member; owner only; cannot combine with content or idempotency key").update_only(),
            ],
            ..r("skills", "skill")
        },
        Resource {
            has_relationships: true,
            fields: vec![
                fd("name", "Space name").req(),
                fd("description", "Space description"),
                fd("is_public", "give everyone in the organization access and membership; cannot change after creation").boolean().create_only(),
            ],
            ..r("spaces", "space")
        },
        Resource {
            has_relationships: true,
            idempotent_create: true,
            filters: vec![
                F_SPACE_ID,
                fl("parent_case_id", "filter by parent Case ID"),
                fl("assignee_id", "filter by assignee User ID"),
                Filter { name: "status", usage: "filter by status (repeatable): open, started, completed, cancelled, blocked", multi: true },
                fl("sort", "sort field: position, created_at, or updated_at"),
                F_DIRECTION,
            ],
            fields: vec![
                fd("title", "Case title").req(),
                fd("description", "Case description"),
                fd("space_id", "owning Space ID (exactly one of space-id or parent-case-id)"),
                fd("parent_case_id", "parent Case ID (exactly one of space-id or parent-case-id)"),
                fd("assignee_id", "assignee User ID"),
                fd("due_at", "due date (RFC3339 timestamp)"),
                fd("external_id", "external identifier").create_only(),
                fd("status", "status: open, started, completed, cancelled, blocked").update_only(),
                D_TAGS,
                fd("attached_file_ids", "attached File IDs (repeatable)").multi().create_only(),
            ],
            ..r("cases", "case")
        },
        Resource {
            has_relationships: true,
            idempotent_create: true,
            filters: vec![F_SPACE_ID, F_CASE_ID, fl("thread_id", "filter by thread ID"), F_SORT, F_DIRECTION],
            fields: vec![
                fd("title", "Note title").req(),
                fd("body", "Note body"),
                fd("space_id", "owning Space ID (exactly one of space-id or case-id)"),
                fd("case_id", "owning Case ID (exactly one of space-id or case-id)"),
                D_TAGS,
            ],
            ..r("notes", "note")
        },
        Resource {
            has_relationships: true,
            filters: vec![F_SPACE_ID],
            fields: vec![fd("title", "Procedure name").req(), fd("space_id", "owning Space ID").create_only().req()],
            ..r("procedures", "procedure")
        },
        Resource {
            no_delete: true,
            has_relationships: true,
            fields: vec![
                fd("name", "Agent name").req(),
                fd("job_description", "Agent job description"),
                fd("skill_ids", "Skill IDs to equip on the new agent (maximum 100)").multi().create_only(),
                fd("model", "model the agent uses"),
                fd("reasoning_effort", "reasoning effort: LOW, MEDIUM, HIGH, or XHIGH"),
            ],
            ..r("agents", "agent")
        },
        Resource { read_only: true, no_get: true, no_paging: true, ..r("models", "model") },
        Resource { read_only: true, no_get: true, no_paging: true, ..r("outbound-networks", "outbound network") },
        Resource {
            no_delete: true,
            fields: vec![
                fd("name", "Tool name").req(),
                fd("description", "Tool description").req(),
                fd("script", "Python tool script").req(),
                fd("outbound_network", "sandbox network ID: internet, disabled, or an ID from outbound-networks list"),
                fd("secret_ids", "associated Secret IDs (repeatable); newly attached secrets must be ones you created").multi(),
                fd("manager_id", "new owner User ID; owner only; cannot combine with other fields").update_only(),
            ],
            ..r("tools", "tool")
        },
        Resource {
            no_get: true,
            no_update: true,
            fields: vec![fd("name", "Secret name").create_only().req(), fd("value", "Secret value").create_only().req()],
            ..r("secrets", "secret")
        },
        Resource {
            no_create: true,
            has_relationships: true,
            filters: vec![F_SPACE_ID, F_CASE_ID, F_SORT, F_DIRECTION],
            fields: vec![
                fd("name", "new file name, including extension (cannot be empty)").update_only(),
                fd("space_id", "owning Space ID"),
                fd("case_id", "owning Case ID"),
                D_TAGS,
            ],
            ..r("files", "file")
        },
        Resource { read_only: true, has_relationships: true, ..r("users", "user") },
    ]
}

pub fn api_resource(name: &str) -> Resource {
    static CATALOG: std::sync::LazyLock<Vec<Resource>> = std::sync::LazyLock::new(api_resources);
    CATALOG
        .iter()
        .find(|r| r.name == name)
        .expect("unknown API resource")
        .clone()
}

// ---------------------------------------------------------------- helpers

fn config_name(ctx: &Ctx) -> String {
    if ctx.has_flag("config-name") {
        ctx.str("config-name")
    } else {
        String::new()
    }
}

fn base_url_flag(ctx: &Ctx) -> String {
    ctx.str("base-url")
}

/// Go's `newClient`.
pub fn new_client(ctx: &Ctx) -> Result<Client, Error> {
    let out = ctx.str("output");
    if out != "json" {
        return Err(Error::msg(format!(
            "unsupported output format {} (only json is supported)",
            go_quote(out.as_bytes())
        )));
    }
    let r = config::resolve(&config_name(ctx), &base_url_flag(ctx))?;
    Ok(Client::new(&r.base_url, &r.api_key))
}

/// Go's `output.JSON`: pretty-prints raw JSON; prints invalid JSON verbatim.
pub fn print_result(raw: &[u8]) -> Result<(), Error> {
    if raw.trim_ascii().is_empty() {
        return Ok(());
    }
    let mut buf = Vec::with_capacity(raw.len() + raw.len() / 2 + 2);
    if !json::indent_into(raw, &mut buf) {
        buf.clear();
        buf.extend_from_slice(raw);
    }
    buf.push(b'\n');
    let mut out = std::io::stdout().lock();
    out.write_all(&buf).and_then(|_| out.flush()).map_err(|e| {
        Error::msg(format!(
            "write /dev/stdout: {}",
            crate::sys::io_error_text(&e, None)
        ))
    })
}

fn idem_headers(ctx: &Ctx, enabled: bool) -> Vec<(&'static str, String)> {
    if enabled && ctx.changed("idempotency-key") {
        vec![(HEADER_IDEMPOTENCY, ctx.str("idempotency-key"))]
    } else {
        Vec::new()
    }
}

fn hdrs<'a>(h: &'a [(&'static str, String)]) -> Vec<(&'a str, &'a str)> {
    h.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

fn body_flags(c: Cmd) -> Cmd {
    c.flag(
        Flag::new(
            Kind::Str,
            "file",
            "path to a JSON body file, or - for stdin",
        )
        .short(b'f'),
    )
    .flag(Flag::new(Kind::Str, "data", "inline JSON body").short(b'd'))
}

fn config_flag() -> Flag {
    Flag::new(
        Kind::Str,
        "config-name",
        "name of the config to use (defaults to the current config)",
    )
    .short(b'c')
}

fn paging_flags(c: Cmd, limit_help: &str) -> Cmd {
    c.flag(Flag::new(Kind::Int, "limit", limit_help))
        .flag(Flag::new(Kind::Str, "cursor", CURSOR_HELP))
        .flag(Flag::new(Kind::Bool, "all", ALL_HELP))
}

/// Go's `readBody`: --data > --file / piped stdin > error.
pub fn read_body(ctx: &Ctx) -> Result<Vec<u8>, Error> {
    let data = ctx.str("data");
    if !data.is_empty() {
        return Ok(data.into_bytes());
    }
    let file = ctx.str("file");
    if file == "-" || (file.is_empty() && !crate::sys::stdin_is_tty()) {
        return crate::sys::read_all_stdin().map_err(|e| {
            Error::msg(format!(
                "read /dev/stdin: {}",
                crate::sys::io_error_text(&e, None)
            ))
        });
    }
    if !file.is_empty() {
        return crate::sys::read_file(&file);
    }
    Err(Error::msg(
        "no request body: pass --data, --file, or pipe JSON via stdin",
    ))
}

fn raw_body_given(ctx: &Ctx) -> bool {
    ctx.changed("data") || ctx.changed("file")
}

/// Go's `resource.body`.
pub fn resource_body(r: &Resource, ctx: &Ctx, create: bool) -> Result<Vec<u8>, Error> {
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    let mut missing = Vec::new();
    for f in r.fields_for(create) {
        let flag = f.flag_name();
        if ctx.changed(&flag) {
            let mut v = Vec::new();
            if f.multi {
                let vals = ctx.slice(&flag);
                v = Obj::new().strs("x", Some(&vals)).finish();
                v = v[5..v.len() - 1].to_vec();
            } else if f.boolean {
                v.extend_from_slice(if ctx.bool(&flag) { b"true" } else { b"false" });
            } else {
                json::write_str(&mut v, ctx.str(&flag).as_bytes(), true);
            }
            out.push((f.name.to_string(), v));
            continue;
        }
        if create && f.required {
            missing.push(format!("--{flag}"));
        }
    }
    if out.is_empty() {
        return read_body(ctx);
    }
    if raw_body_given(ctx) {
        return Err(Error::msg(
            "pass either field flags or a JSON body, not both",
        ));
    }
    if !missing.is_empty() {
        return Err(Error::msg(format!(
            "missing required flag(s): {}",
            missing.join(", ")
        )));
    }
    Ok(encode_sorted_map(out))
}

/// Encodes a Go `map[string]any` of pre-encoded values (sorted keys).
pub fn encode_sorted_map(mut m: Vec<(String, Vec<u8>)>) -> Vec<u8> {
    m.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = vec![b'{'];
    for (i, (k, v)) in m.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        json::write_str(&mut out, k.as_bytes(), true);
        out.push(b':');
        out.extend_from_slice(v);
    }
    out.push(b'}');
    out
}

/// Go's `fmt.Appendf(nil, `{"id":%q,"deleted":true}`, id)`.
pub fn deleted_body(id: &str) -> Vec<u8> {
    format!("{{\"id\":{},\"deleted\":true}}", go_quote(id.as_bytes())).into_bytes()
}

// ---------------------------------------------------------------- resource commands

/// Go's `resource.listQuery` (paging flags plus filters plus case defaults).
fn list_query(r: &Resource, ctx: &Ctx) -> Query {
    let mut q = Query::new();
    if !r.no_paging && ctx.changed("limit") {
        q.set("limit", ctx.int("limit").to_string());
    }
    if !r.no_paging {
        let cur = ctx.str("cursor");
        if !cur.is_empty() {
            q.set("cursor", cur);
        }
    }
    for f in &r.filters {
        let flag = f.name.replace('_', "-");
        if f.multi {
            for v in ctx.slice(&flag) {
                if !v.is_empty() {
                    q.add(f.name, v);
                }
            }
        } else {
            let v = ctx.str(&flag);
            if !v.is_empty() {
                q.set(f.name, v);
            }
        }
    }
    apply_list_defaults(r.name, &mut q);
    q
}

pub fn apply_list_defaults(name: &str, q: &mut Query) {
    if name != "cases" {
        return;
    }
    let scoped = !q.get("space_id").is_empty() || !q.get("parent_case_id").is_empty();
    if q.get("sort").is_empty() {
        q.set("sort", if scoped { "position" } else { "created_at" });
    }
    if q.get("direction").is_empty() {
        let dir = if scoped || q.get("sort") == "position" {
            "asc"
        } else {
            "desc"
        };
        q.set("direction", dir);
    }
}

fn list_or_all(c: &Client, path: &str, q: &Query, all: bool) -> Result<Vec<u8>, Error> {
    if all {
        c.list_all(path, Some(q))
    } else {
        c.list(path, Some(q))
    }
}

fn paged_query(ctx: &Ctx) -> Query {
    list_query(&Resource::default(), ctx)
}

fn list_cmd(r: &Resource) -> Cmd {
    let rr = r.clone();
    let mut c = Cmd::new("list", format!("List {}", r.name))
        .args(Args::None)
        .run(move |ctx| {
            let c = new_client(ctx)?;
            let q = list_query(&rr, ctx);
            let all = !rr.no_paging && ctx.bool("all");
            print_result(&list_or_all(&c, rr.name, &q, all)?)
        });
    if !r.no_paging {
        c = paging_flags(c, "maximum number of items to return");
    }
    for f in &r.filters {
        let kind = if f.multi { Kind::Slice } else { Kind::Str };
        c = c.flag(Flag::new(kind, &f.name.replace('_', "-"), f.usage));
    }
    c
}

fn get_cmd(name: &'static str, singular: &str) -> Cmd {
    Cmd::new("get <id>", format!("Get a single {singular} by ID"))
        .args(Args::Exact(1))
        .run(move |ctx| {
            let c = new_client(ctx)?;
            print_result(&c.get(name, &ctx.args[0])?)
        })
}

fn field_flags(r: &Resource, mut c: Cmd, create: bool) -> Cmd {
    for f in r.fields_for(create) {
        let mut usage = f.usage.to_string();
        if create && f.required {
            usage.push_str(" (required)");
        }
        let kind = if f.multi {
            Kind::Slice
        } else if f.boolean {
            Kind::Bool
        } else {
            Kind::Str
        };
        c = c.flag(Flag::new(kind, &f.flag_name(), usage));
    }
    c
}

fn create_cmd(r: &Resource) -> Cmd {
    let rr = r.clone();
    let mut c = Cmd::new(
        "create",
        format!("Create a {} from a JSON body", r.singular),
    )
    .args(Args::None)
    .run(move |ctx| {
        let c = new_client(ctx)?;
        let body = resource_body(&rr, ctx, true)?;
        let h = idem_headers(ctx, rr.idempotent_create);
        print_result(&c.create(rr.name, &body, &hdrs(&h))?)
    });
    c = body_flags(field_flags(r, c, true));
    if r.idempotent_create {
        c = c.flag(Flag::new(Kind::Str, "idempotency-key", IDEMPOTENCY_HELP));
    }
    c
}

fn update_cmd(r: &Resource) -> Cmd {
    let rr = r.clone();
    let mut c = Cmd::new(
        "update <id>",
        format!("Update a {} from a JSON body", r.singular),
    )
    .args(Args::Exact(1))
    .run(move |ctx| {
        let c = new_client(ctx)?;
        let body = resource_body(&rr, ctx, false)?;
        let h = idem_headers(ctx, rr.idempotent_update);
        print_result(&c.update(rr.name, &ctx.args[0], &body, &hdrs(&h))?)
    });
    c = body_flags(field_flags(r, c, false));
    if r.idempotent_update {
        c = c.flag(Flag::new(Kind::Str, "idempotency-key", IDEMPOTENCY_HELP));
    }
    c
}

fn delete_cmd(name: &'static str, singular: &str) -> Cmd {
    Cmd::new("delete <id>", format!("Delete a {singular} by ID"))
        .args(Args::Exact(1))
        .run(move |ctx| {
            let c = new_client(ctx)?;
            let mut raw = c.delete(name, &ctx.args[0], &[])?;
            if raw.is_empty() {
                raw = deleted_body(&ctx.args[0]);
            }
            print_result(&raw)
        })
}

fn relationships_cmd(r: &Resource) -> Cmd {
    let name = r.name;
    let c = Cmd::new(
        "relationships <id>",
        format!("List a {}'s relationships", r.singular),
    )
    .args(Args::Exact(1))
    .run(move |ctx| {
        let c = new_client(ctx)?;
        let q = paged_query(ctx);
        let path = format!("{name}/{}/relationships", path_escape(&ctx.args[0]));
        print_result(&list_or_all(&c, &path, &q, ctx.bool("all"))?)
    });
    paging_flags(c, "maximum number of relationships to return")
}

fn resource_cmd(r: &Resource) -> Cmd {
    let mut c = Cmd::new(r.name, format!("Manage {}", r.name))
        .pflag(config_flag())
        .sub(list_cmd(r));
    if !r.no_get {
        c = c.sub(get_cmd(r.name, r.singular));
    }
    if r.has_relationships {
        c = c.sub(relationships_cmd(r));
    }
    if r.name == "cases" || r.name == "procedures" {
        c = c.sub(expectations_get_cmd(r.name, r.singular));
    }
    if r.read_only {
        return c;
    }
    if !r.no_create {
        c = c.sub(create_cmd(r));
    }
    if !r.no_update {
        c = c.sub(update_cmd(r));
    }
    if !r.no_delete {
        c = c.sub(delete_cmd(r.name, r.singular));
    }
    c
}

/// A command that GETs a fixed sub-resource of one ID.
fn get_sub(use_: &str, short: &str, path: impl Fn(&str) -> String + 'static) -> Cmd {
    Cmd::new(use_, short).args(Args::Exact(1)).run(move |ctx| {
        let c = new_client(ctx)?;
        print_result(&c.list(&path(&path_escape(&ctx.args[0])), None)?)
    })
}

// ---------------------------------------------------------------- expectations

const EXPECTATIONS_FEATURE_HELP: &str = "Case and procedure targets require the pro-2194-allow-creating-expectations-for-an-entire feature flag.";
const EXPECTATIONS_GRADING_HELP: &str =
    "Returns 409 expectations_being_graded during grading; try again shortly.";

pub fn expectations_help() -> String {
    format!(
        "Read the directly attached root suite and ordered checks; does not evaluate or combine stage expectations. Returns 404 when no accessible suite exists. {EXPECTATIONS_FEATURE_HELP}"
    )
}
pub fn set_expectations_help() -> String {
    format!(
        "Create or replace the complete definition for a STAGE, PROCEDURE_STAGE, CASE, or PROCEDURE target. Output assertions support only stages and procedure stages. Requires edit permission. Omitted mode and is_gating reset to all and false. Identical submissions leave the suite unchanged; changed check lists receive new IDs. {EXPECTATIONS_FEATURE_HELP} {EXPECTATIONS_GRADING_HELP}"
    )
}
pub fn delete_expectations_help() -> String {
    format!(
        "Delete a stage, procedure-stage, case, or procedure root suite and its owned checks by suite ID, not target ID. Requires target edit permission. Dismisses pending human reviews; a waiting stage or case can then continue. Recorded results remain in history. Missing or inaccessible suites, unsupported owner types, and repeated deletion return 404. {EXPECTATIONS_FEATURE_HELP} {EXPECTATIONS_GRADING_HELP}"
    )
}

fn expectations_get_cmd(name: &'static str, singular: &str) -> Cmd {
    get_sub(
        &format!("expectations <{singular}-id>"),
        &format!("Get {singular} expectations"),
        move |id| format!("{name}/{id}/expectations"),
    )
    .long(expectations_help())
}

fn stage_expectations_cmd(name: &'static str, singular: &str) -> Cmd {
    Cmd::new(name, format!("Read {singular} expectations"))
        .pflag(config_flag())
        .sub(expectations_get_cmd(name, singular))
}

fn expectations_write_cmd() -> Cmd {
    let r = Resource {
        name: "expectations",
        singular: "expectation suite",
        ..Default::default()
    };
    let mut set = create_cmd(&r);
    set.use_ = "set".into();
    set.short = "Create or replace a target's complete expectation definition".into();
    set.long = set_expectations_help();
    let mut del = delete_cmd("expectations", "expectation suite");
    del.use_ = "delete <suite-id>".into();
    del.long = delete_expectations_help();
    Cmd::new("expectations", "Manage expectations")
        .pflag(config_flag())
        .sub(set)
        .sub(del)
}

// ---------------------------------------------------------------- spaces

fn spaces_cmd() -> Cmd {
    let members_list = paging_flags(
        Cmd::new("list <space-id>", "List a Space's members")
            .args(Args::Exact(1))
            .run(|ctx| {
                let c = new_client(ctx)?;
                let q = paged_query(ctx);
                let path = format!("spaces/{}/members", path_escape(&ctx.args[0]));
                print_result(&list_or_all(&c, &path, &q, ctx.bool("all"))?)
            }),
        "maximum number of members to return",
    );
    let members_add = body_flags(
        Cmd::new(
            "add <space-id> <user-id>",
            "Add a Space member or update their role",
        )
        .args(Args::Exact(2))
        .run(|ctx| {
            let c = new_client(ctx)?;
            let body = if !ctx.changed("role") {
                read_body(ctx)?
            } else if raw_body_given(ctx) {
                return Err(Error::msg("pass either --role or a JSON body, not both"));
            } else {
                Obj::new().str("role", &ctx.str("role")).finish()
            };
            let path = format!(
                "spaces/{}/members/{}",
                path_escape(&ctx.args[0]),
                path_escape(&ctx.args[1])
            );
            print_result(&c.replace(&path, &body, &[])?)
        })
        .flag(Flag::new(
            Kind::Str,
            "role",
            "member role: member, manager, or viewer",
        )),
    );
    let members_remove = Cmd::new(
        "remove <space-id> <user-id>",
        "Remove a member from a Space",
    )
    .args(Args::Exact(2))
    .run(|ctx| {
        let c = new_client(ctx)?;
        let path = format!("spaces/{}/members", path_escape(&ctx.args[0]));
        print_result(&c.delete(&path, &ctx.args[1], &[])?)
    });
    let members = Cmd::new("members", "Manage a Space's members")
        .sub(members_add)
        .sub(members_list)
        .sub(members_remove);

    let trigger_get = get_sub("get <space-id>", "Get a Space's triage trigger", |id| {
        format!("spaces/{id}/trigger")
    });
    let trigger_update = body_flags(
        Cmd::new(
            "update <space-id>",
            "Update a Space's triage trigger from a JSON body",
        )
        .args(Args::Exact(1))
        .run(|ctx| {
            let c = new_client(ctx)?;
            let body = read_body(ctx)?;
            let res = format!("spaces/{}", path_escape(&ctx.args[0]));
            print_result(&c.update(&res, "trigger", &body, &[])?)
        }),
    );
    let trigger = Cmd::new("trigger", "Manage a Space's triage trigger")
        .sub(trigger_get)
        .sub(trigger_update);

    resource_cmd(&api_resource("spaces"))
        .sub(members)
        .sub(trigger)
        .sub(usage_cmd("spaces"))
        .sub(space_email_cmd())
}

fn space_email_cmd() -> Cmd {
    let mut cmd = Cmd::new("email-addresses", "Manage a Space's email addresses");
    for action in ["get", "configure", "disable"] {
        let (use_, n) = if action == "disable" {
            ("disable <space-id> <local-part>".to_string(), 2)
        } else {
            (format!("{action} <space-id>"), 1)
        };
        let mut child = Cmd::new(use_, format!("{action} a Space's email addresses"))
            .args(Args::Exact(n))
            .run(move |ctx| {
                let c = new_client(ctx)?;
                let body = if action == "configure" {
                    read_body(ctx)?
                } else {
                    Vec::new()
                };
                let local = if action == "disable" {
                    ctx.args[1].clone()
                } else {
                    String::new()
                };
                let h = idem_headers(ctx, action != "get");
                print_result(&space_email_request(
                    &c,
                    action,
                    &ctx.args[0],
                    &local,
                    &body,
                    &hdrs(&h),
                )?)
            });
        if action == "configure" {
            child = body_flags(child);
        }
        if action != "get" {
            child = child.flag(Flag::new(Kind::Str, "idempotency-key", IDEMPOTENCY_HELP));
        }
        cmd = cmd.sub(child);
    }
    cmd
}

pub fn space_email_request(
    c: &Client,
    action: &str,
    space: &str,
    local: &str,
    body: &[u8],
    h: &[(&str, &str)],
) -> Result<Vec<u8>, Error> {
    let path = format!("spaces/{}/email-addresses", path_escape(space));
    match action {
        "configure" => c.replace(&path, body, h),
        "disable" => c.delete(&path, local, h),
        _ => c.list(&path, None),
    }
}

// ---------------------------------------------------------------- cases / usage

fn usage_cmd(resource: &'static str) -> Cmd {
    let mut c = get_sub("usage <id>", "Get all-time usage totals", move |id| format!("{resource}/{id}/usage")).long(
        "Get all-time usage totals. Metrics can arrive late, and costs in EUR can be incomplete or null.\nCase totals include descendants. Space usage requires owner or manager access.",
    );
    if resource == "spaces" {
        let b = Cmd::new("breakdowns <space-id>", "Get all-time Space usage grouped by case, model, or agent")
            .long("Get all-time Space usage groups in group-key order. Requires owner or manager access.\nCase groups can have different totals from Space usage. Omit --limit for all groups.")
            .args(Args::Exact(1))
            .flag(Flag::new(Kind::Str, "group-by", "group by case, model, or agent (required)"))
            .flag(Flag::new(Kind::Int, "limit", "maximum groups to return (at least 1); omit for all groups"))
            .run(|ctx| {
                let group = ctx.str("group-by");
                if !matches!(group.as_str(), "case" | "model" | "agent") {
                    return Err(Error::msg("--group-by must be case, model, or agent"));
                }
                let mut q = Query::new();
                q.set("group_by", group);
                if ctx.changed("limit") {
                    let l = ctx.int("limit");
                    if l < 1 {
                        return Err(Error::msg("--limit must be at least 1"));
                    }
                    q.set("limit", l.to_string());
                }
                let c = new_client(ctx)?;
                let path = format!("spaces/{}/usage/breakdowns", path_escape(&ctx.args[0]));
                print_result(&c.list(&path, Some(&q))?)
            });
        c = c.sub(b);
    }
    c
}

fn recommendations_cmd(name: &'static str, max: i64, default: i64) -> Cmd {
    Cmd::new(format!("{name} <case-id>"), format!("Get ranked {name} for a case"))
        .long("Get ranked results without pagination. Scores are comparable only within this response,\nnot confidence estimates. Both commands use the containing root case.\nSimilar cases combine semantic and shared-object matches.")
        .args(Args::Exact(1))
        .flag(Flag::new(Kind::Int, "limit", format!("maximum ranked results (1–{max}); does not change scores")).def(&default.to_string()))
        .run(move |ctx| {
            let mut q = Query::new();
            if ctx.changed("limit") {
                let l = ctx.int("limit");
                if l < 1 || l > max {
                    return Err(Error::msg(format!("--limit must be between 1 and {max}")));
                }
                q.set("limit", l.to_string());
            }
            let c = new_client(ctx)?;
            let path = format!("cases/{}/{name}", path_escape(&ctx.args[0]));
            print_result(&c.list(&path, Some(&q))?)
        })
}

fn cases_cmd() -> Cmd {
    resource_cmd(&api_resource("cases"))
        .sub(usage_cmd("cases"))
        .sub(get_sub(
            "stages <case-id>",
            "List all stages of a case in order, without pagination",
            |id| format!("cases/{id}/stages"),
        ))
        .sub(recommendations_cmd("similar-cases", 30, 10))
        .sub(recommendations_cmd("relevant-objects", 100, 20))
}

// ---------------------------------------------------------------- agents / skills

pub const SKILL_ASSIGNMENT_HELP: &str = "Equip requires skill management and agent configuration permission. Remove requires agent configuration permission; absent assignments and unknown skill IDs are successful no-ops. Removing an assignment does not delete the skill.";

pub fn set_agent_skill(
    c: &Client,
    agent: &str,
    skill: &str,
    equip: bool,
    h: &[(&str, &str)],
) -> Result<Vec<u8>, Error> {
    let path = format!("agents/{}/skills", path_escape(agent));
    if equip {
        c.replace(&format!("{path}/{}", path_escape(skill)), &[], h)?;
    } else {
        c.delete(&path, skill, h)?;
    }
    let mut m = vec![
        ("agent_id".to_string(), Vec::new()),
        (
            "equipped".to_string(),
            if equip {
                b"true".to_vec()
            } else {
                b"false".to_vec()
            },
        ),
        ("skill_id".to_string(), Vec::new()),
    ];
    json::write_str(&mut m[0].1, agent.as_bytes(), true);
    json::write_str(&mut m[2].1, skill.as_bytes(), true);
    Ok(encode_sorted_map(m))
}

fn agents_cmd() -> Cmd {
    let tools_list = get_sub("list <agent-id>", "List an Agent's assigned tools", |id| {
        format!("agents/{id}/tools")
    });
    let tools_replace = body_flags(
        Cmd::new("replace <agent-id>", "Replace an Agent's assigned tools")
            .long("Replace an Agent's assigned tools. For assistants, supply only custom tool IDs.\nExisting built-in tools remain assigned, including when tool_ids is empty.")
            .args(Args::Exact(1))
            .run(|ctx| {
                let c = new_client(ctx)?;
                let body = if !ctx.changed("tool-ids") {
                    read_body(ctx)?
                } else if raw_body_given(ctx) {
                    return Err(Error::msg("pass either --tool-ids or a JSON body, not both"));
                } else {
                    Obj::new().strs("tool_ids", Some(&ctx.slice("tool-ids"))).finish()
                };
                let path = format!("agents/{}/tools", path_escape(&ctx.args[0]));
                print_result(&c.replace(&path, &body, &[])?)
            })
            .flag(Flag::new(Kind::Slice, "tool-ids", "Tool IDs to assign (repeatable)")),
    );
    let tools = Cmd::new("tools", "Manage an Agent's assigned tools")
        .sub(tools_list)
        .sub(tools_replace);
    let mut skills = Cmd::new("skills", "Manage an agent's skill assignments");
    for action in ["equip", "remove"] {
        skills = skills.sub(
            Cmd::new(
                format!("{action} <agent-id> <skill-id>"),
                format!("{action} an agent skill assignment"),
            )
            .long(SKILL_ASSIGNMENT_HELP)
            .args(Args::Exact(2))
            .flag(Flag::new(Kind::Str, "idempotency-key", IDEMPOTENCY_HELP))
            .run(move |ctx| {
                let c = new_client(ctx)?;
                let h = idem_headers(ctx, true);
                print_result(&set_agent_skill(
                    &c,
                    &ctx.args[0],
                    &ctx.args[1],
                    action == "equip",
                    &hdrs(&h),
                )?)
            }),
        );
    }
    resource_cmd(&api_resource("agents")).sub(tools).sub(skills)
}

pub const ANSWER_AGENT_REQUEST_HELP: &str = "Answer a pending agent request as the API key owner. Closes the request for everyone and resumes the agent. Send selected_option_ids and/or answer_text; binary and single_choice requests accept at most one option. Repeating the same answer returns the resolved request. Closed or obsolete requests return 409.";
pub const DISMISS_AGENT_REQUEST_HELP: &str = "Dismiss a pending agent request as the API key owner. Closes the request for everyone without an answer. The agent does not resume, and a waiting stage becomes blocked. Repeating the dismissal returns the dismissed request. Closed or obsolete requests return 409.";

pub fn agent_request_answer_body() -> Resource {
    Resource {
        fields: vec![
            fd("answer_text", "free-form answer text").create_only(),
            fd(
                "selected_option_ids",
                "chosen option IDs; may be empty when answer text is set",
            )
            .multi()
            .create_only(),
        ],
        ..Default::default()
    }
}

fn agent_requests_cmd() -> Cmd {
    let mut cmd = resource_cmd(&api_resource("agent-requests")).long("Read and answer agent requests. List returns only pending requests in the API key owner's Inbox, newest first. Get can read requests in accessible cases and Odin chats.");
    for action in ["answer", "dismiss"] {
        let help = if action == "answer" {
            ANSWER_AGENT_REQUEST_HELP
        } else {
            DISMISS_AGENT_REQUEST_HELP
        };
        let mut child = Cmd::new(
            format!("{action} <id>"),
            format!("{action} an agent request"),
        )
        .long(help)
        .args(Args::Exact(1))
        .run(move |ctx| {
            let c = new_client(ctx)?;
            let body = if action == "answer" {
                resource_body(&agent_request_answer_body(), ctx, true)?
            } else {
                Vec::new()
            };
            let path = format!("agent-requests/{}/{action}", path_escape(&ctx.args[0]));
            print_result(&c.create(&path, &body, &[])?)
        });
        if action == "answer" {
            child = body_flags(field_flags(&agent_request_answer_body(), child, true));
        }
        cmd = cmd.sub(child);
    }
    cmd
}

fn assistant_chats_cmd() -> Cmd {
    let r = Resource {
        name: "assistant-chats",
        singular: "assistant chat",
        ..Default::default()
    };
    let create = Cmd::new("create", "Create an empty chat with your personal Odin assistant")
        .long("Create an empty chat without a request body. Use the returned thread ID\nwith threads events and threads messages create. Assistant replies arrive asynchronously.")
        .args(Args::None)
        .flag(Flag::new(Kind::Str, "idempotency-key", IDEMPOTENCY_HELP))
        .run(|ctx| {
            let c = new_client(ctx)?;
            let h = idem_headers(ctx, true);
            print_result(&c.create("assistant-chats", &[], &hdrs(&h))?)
        });
    let mut remove = delete_cmd("assistant-chats", "assistant chat");
    remove.use_ = "delete <chat-id>".into();
    remove.long = "Permanently delete your Odin chat and its thread. Use the chat ID, not the thread ID. Stops runs in progress. Missing, other users', and already deleted chats return 404.".into();
    Cmd::new(
        "assistant-chats",
        "List, create, or delete chats with your personal Odin assistant",
    )
    .pflag(config_flag())
    .sub(list_cmd(&r))
    .sub(create)
    .sub(remove)
}

// ---------------------------------------------------------------- databases

fn databases_cmd() -> Cmd {
    let r = Resource {
        name: "databases",
        singular: "database",
        filters: vec![F_SPACE_ID],
        fields: vec![
            fd("space_id", "owning Space ID").create_only().req(),
            fd("key", "stable lower-case key unique within the space")
                .create_only()
                .req(),
            fd("title", "Database title").create_only().req(),
        ],
        ..Default::default()
    };
    let mut list = list_cmd(&r);
    if let Some(f) = list.flags.iter_mut().find(|f| f.name == "space-id") {
        f.required = true;
    }
    let create = create_cmd(&r).long("Create a database or retrieve a compatible database with the same space-local key.\nUse --data, --file, or stdin to supply space_id, key, title, and the required\nnested initial schema (columns and row_key_column).");
    let mut del = delete_cmd("databases", "database");
    del.short = "Permanently delete a database and all its rows".into();
    let action = |use_: &str, short: &str, long: &str, suffix: &'static str| {
        body_flags(
            Cmd::new(use_, short)
                .long(long)
                .args(Args::Exact(1))
                .run(move |ctx| {
                    let c = new_client(ctx)?;
                    let body = read_body(ctx)?;
                    print_result(&c.create(
                        &format!("databases/{}/{suffix}", path_escape(&ctx.args[0])),
                        &body,
                        &[],
                    )?)
                }),
        )
    };
    Cmd::new("databases", "Create, list, inspect, write, and delete databases")
        .pflag(config_flag())
        .sub(list)
        .sub(create)
        .sub(del)
        .sub(get_cmd("databases", "database").tap_short("Describe a database by ID without loading rows"))
        .sub(action("query <id>", "Query a bounded page of database rows", "Query a bounded page of database rows. The JSON body must contain\nselected_columns and page_size, and may contain filters, sort, and cursor.", "query"))
        .sub(action("aggregate <id>", "Calculate aggregate values for database rows", "Calculate aggregate values for database rows. The JSON body must contain\nexpressions and may contain up to five equality filters.", "aggregate"))
        .sub(action("upsert <id>", "Add or fully replace database rows", "Add or fully replace database rows. The JSON body must contain\nexpected_revision and rows (up to 1,000 complete rows with their keys).\nFetch the schema and revision first. Omitted optional values become null.\nFor an exact retry, preserve the original expected_revision and rows.", "upsert"))
        .sub(action("add-columns <id>", "Append optional columns to a database", "Append optional columns using expected_revision and an ordered columns array\nof name, type, and optional description values. Existing rows read as null\nin new columns. Existing columns and the row key cannot change.\nFor an exact retry, preserve the original revision and columns.", "columns"))
}

trait TapShort {
    fn tap_short(self, s: &str) -> Self;
}
impl TapShort for Cmd {
    fn tap_short(mut self, s: &str) -> Cmd {
        self.short = s.into();
        self
    }
}

// ---------------------------------------------------------------- files / dictation / ingestions

pub fn download_url(raw: &[u8], id: &str) -> Result<String, Error> {
    let v = json::parse(raw).ok_or_else(|| Error::msg(go_unmarshal_error(raw)))?;
    let url = match &v {
        json::Value::Obj(_) => match v.get("download_url") {
            Some(json::Value::Str(s)) => s.clone(),
            Some(json::Value::Null) | None => String::new(),
            Some(other) => {
                return Err(Error::msg(format!(
                    "json: cannot unmarshal {} into Go struct field .download_url of type string",
                    other.go_kind()
                )));
            }
        },
        json::Value::Null => String::new(),
        other => {
            return Err(Error::msg(format!(
                "json: cannot unmarshal {} into Go value of type struct {{ DownloadURL string \"json:\\\"download_url\\\"\" }}",
                other.go_kind()
            )));
        }
    };
    if url.is_empty() {
        return Err(Error::msg(format!("file {id} has no download_url")));
    }
    Ok(url)
}

pub fn go_unmarshal_error(raw: &[u8]) -> String {
    if raw.trim_ascii().is_empty() {
        "unexpected end of JSON input".into()
    } else {
        "invalid character in JSON input".into()
    }
}

pub fn create_out_file(path: &str) -> Result<std::fs::File, Error> {
    std::fs::File::create(path).map_err(crate::sys::path_err("open", path))
}

fn files_cmd() -> Cmd {
    let upload = Cmd::new(
        "upload <path>",
        "Upload a file (optionally attached to a Space or Case)",
    )
    .args(Args::Exact(1))
    .flag(Flag::new(
        Kind::Str,
        "space-id",
        "attach the file to a Space",
    ))
    .flag(Flag::new(Kind::Str, "case-id", "attach the file to a Case"))
    .run(|ctx| {
        let c = new_client(ctx)?;
        let (s, k) = (ctx.str("space-id"), ctx.str("case-id"));
        print_result(&c.upload_file(
            "files",
            "file",
            &ctx.args[0],
            &[("space_id", &s), ("case_id", &k)],
        )?)
    });
    let download = Cmd::new(
        "download <id>",
        "Download a file's bytes (to stdout, or --out)",
    )
    .args(Args::Exact(1))
    .flag(Flag::new(
        Kind::Str,
        "out",
        "write to this path instead of stdout",
    ))
    .run(|ctx| {
        let c = new_client(ctx)?;
        let id = &ctx.args[0];
        let raw = c.get("files", id)?;
        let url = download_url(&raw, id)?;
        let out = ctx.str("out");
        if out.is_empty() || out == "-" {
            let mut so = std::io::stdout().lock();
            c.fetch_to(&url, &mut so)?;
            let _ = so.flush();
            return Ok(());
        }
        let mut f = create_out_file(&out)?;
        c.fetch_to(&url, &mut f)?;
        print_result(
            format!(
                "{{\"id\":{},\"path\":{},\"status\":\"downloaded\"}}",
                go_quote(id.as_bytes()),
                go_quote(out.as_bytes())
            )
            .as_bytes(),
        )
    });
    resource_cmd(&api_resource("files"))
        .sub(upload)
        .sub(download)
}

pub const TRANSCRIBE_HELP: &str = "Transcribe one local audio clip (up to 25,000,000 bytes) with the organization's voice model and return {\"text\": ...}. The service does not store the audio or the transcript. Returns 403 dictation_unavailable when voice dictation is off or no voice model is set, 400 empty_audio, 413 audio_too_large, 415 unsupported_audio_type, 502 transcription_failed, and 504 transcription_timed_out.";
pub const CONTENT_TYPE_HELP: &str = "audio MIME type: audio/flac, audio/mp4, audio/mpeg, audio/ogg, audio/wav, audio/webm, or audio/x-wav; default from the file extension";
pub const LANGUAGES_HELP: &str =
    "up to five likely ISO 639-1 codes, most likely first; omit for automatic detection";
pub const RECORDED_SECONDS_HELP: &str = "clip duration measured by the client, 0 to 86400 seconds";
pub const DICTATION_THREAD_HELP: &str = "case conversation thread ID, used only for usage metrics";

/// Go's `filepath.Ext`.
fn ext(path: &str) -> &str {
    let sep: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    let base_start = path.rfind(sep).map_or(0, |i| i + 1);
    match path[base_start..].rfind('.') {
        Some(i) => &path[base_start + i..],
        None => "",
    }
}

pub fn transcribe(
    c: &Client,
    path: &str,
    content_type: &str,
    langs: &[String],
    seconds: &str,
    thread: &str,
) -> Result<Vec<u8>, Error> {
    let ct = if content_type.is_empty() {
        let t = match ext(path).to_lowercase().as_str() {
            ".flac" => "audio/flac",
            ".m4a" | ".mp4" | ".aac" => "audio/mp4",
            ".mp3" => "audio/mpeg",
            ".ogg" | ".oga" | ".opus" => "audio/ogg",
            ".wav" => "audio/wav",
            ".webm" => "audio/webm",
            _ => "",
        };
        if t.is_empty() {
            return Err(Error::msg(format!(
                "cannot infer the audio type from {}; pass the content type",
                go_quote(path.as_bytes())
            )));
        }
        t.to_string()
    } else {
        content_type.to_string()
    };
    let f = std::fs::File::open(path).map_err(crate::sys::path_err("open", path))?;
    let mut q = Query::new();
    for l in langs {
        q.add("languages", l.clone());
    }
    if !seconds.is_empty() {
        q.set("recorded_seconds", seconds);
    }
    if !thread.is_empty() {
        q.set("thread_id", thread);
    }
    c.request(
        "POST",
        "/dictation/transcriptions",
        Some(&q),
        Body::File(f),
        &ct,
        &[],
    )
}

fn dictation_cmd() -> Cmd {
    let t = Cmd::new("transcribe <audio-path>", "Transcribe a local audio clip")
        .long(TRANSCRIBE_HELP)
        .args(Args::Exact(1))
        .flag(Flag::new(Kind::Str, "content-type", CONTENT_TYPE_HELP))
        .flag(Flag::new(
            Kind::Slice,
            "languages",
            format!("{LANGUAGES_HELP} (repeatable)"),
        ))
        .flag(Flag::new(
            Kind::Float,
            "recorded-seconds",
            RECORDED_SECONDS_HELP,
        ))
        .flag(Flag::new(Kind::Str, "thread-id", DICTATION_THREAD_HELP))
        .run(|ctx| {
            let c = new_client(ctx)?;
            let secs = if ctx.changed("recorded-seconds") {
                format_go_float(ctx.float("recorded-seconds"))
            } else {
                String::new()
            };
            print_result(&transcribe(
                &c,
                &ctx.args[0],
                &ctx.str("content-type"),
                &ctx.slice("languages"),
                &secs,
                &ctx.str("thread-id"),
            )?)
        });
    Cmd::new("dictation", "Transcribe voice dictation")
        .pflag(config_flag())
        .sub(t)
}

fn case_ingestions_cmd() -> Cmd {
    let create = Cmd::new(
        "create <manifest-path>",
        "Create a case ingestion from a JSONL manifest",
    )
    .args(Args::Exact(1))
    .flag(Flag::new(
        Kind::Str,
        "space-id",
        "target Space ID for imported root cases (required)",
    ))
    .run(|ctx| {
        let c = new_client(ctx)?;
        let s = ctx.str("space-id");
        if s.is_empty() {
            return Err(Error::msg("missing required flag: --space-id"));
        }
        print_result(&c.upload_file(
            "case-ingestions",
            "manifest",
            &ctx.args[0],
            &[("space_id", &s)],
        )?)
    });
    let get = get_cmd("case-ingestions", "case ingestion").tap_short("Get a case ingestion by ID");
    let errors = paging_flags(
        Cmd::new("errors <id>", "List failed entries for a case ingestion")
            .args(Args::Exact(1))
            .run(|ctx| {
                let c = new_client(ctx)?;
                let q = paged_query(ctx);
                let path = format!("case-ingestions/{}/errors", path_escape(&ctx.args[0]));
                print_result(&list_or_all(&c, &path, &q, ctx.bool("all"))?)
            }),
        "maximum number of failed entries to return",
    );
    Cmd::new("case-ingestions", "Import cases from JSONL manifests")
        .pflag(config_flag())
        .sub(create)
        .sub(get)
        .sub(errors)
}

// ---------------------------------------------------------------- users / threads / invocations

fn users_cmd() -> Cmd {
    resource_cmd(&api_resource("users")).sub(
        Cmd::new("me", "Show the authenticated user")
            .args(Args::None)
            .run(|ctx| {
                let c = new_client(ctx)?;
                print_result(&c.get("users", "me")?)
            }),
    )
}

pub fn thread_message_body_json(text: &str, file_ids: &[String]) -> Vec<u8> {
    let o = Obj::new().str("text", text);
    if file_ids.is_empty() {
        o.finish()
    } else {
        o.strs("file_ids", Some(file_ids)).finish()
    }
}

fn threads_cmd() -> Cmd {
    let get = get_cmd("threads", "thread");
    let events = Cmd::new("events <id>", "List a thread's events")
        .args(Args::Exact(1))
        .flag(Flag::new(
            Kind::Int,
            "limit",
            "maximum number of events to return",
        ))
        .flag(Flag::new(Kind::Str, "cursor", CURSOR_HELP))
        .flag(Flag::new(
            Kind::Str,
            "direction",
            "sort direction: asc or desc",
        ))
        .flag(Flag::new(Kind::Bool, "all", ALL_HELP))
        .run(|ctx| {
            let c = new_client(ctx)?;
            let mut q = paged_query(ctx);
            let d = ctx.str("direction");
            if !d.is_empty() {
                q.set("direction", d);
            }
            let path = format!("threads/{}/events", path_escape(&ctx.args[0]));
            print_result(&list_or_all(&c, &path, &q, ctx.bool("all"))?)
        });
    let create = body_flags(
        Cmd::new("create <thread-id>", "Create a message in a thread")
            .args(Args::Exact(1))
            .flag(Flag::new(
                Kind::Str,
                "text",
                "message text (equivalent to --data '{\"text\":...}')",
            ))
            .flag(Flag::new(
                Kind::Slice,
                "file-ids",
                "File IDs to attach to the created thread event (repeatable)",
            ))
            .flag(Flag::new(Kind::Str, "idempotency-key", IDEMPOTENCY_HELP))
            .run(|ctx| {
                let c = new_client(ctx)?;
                let (has_text, has_files) = (ctx.changed("text"), ctx.changed("file-ids"));
                let body = if !has_text && !has_files {
                    read_body(ctx)?
                } else if raw_body_given(ctx) {
                    return Err(Error::msg(
                        "pass either typed flags or a JSON body, not both",
                    ));
                } else if !has_text {
                    return Err(Error::msg("missing required flag: --text"));
                } else {
                    thread_message_body_json(&ctx.str("text"), &ctx.slice("file-ids"))
                };
                let path = format!("threads/{}/messages", path_escape(&ctx.args[0]));
                let h = idem_headers(ctx, true);
                print_result(&c.create(&path, &body, &hdrs(&h))?)
            }),
    );
    Cmd::new("threads", "Inspect threads")
        .pflag(config_flag())
        .sub(get)
        .sub(events)
        .sub(Cmd::new("messages", "Manage thread messages").sub(create))
}

fn invocations_cmd() -> Cmd {
    let steps = paging_flags(
        Cmd::new("steps <id>", "List recorded steps for an invocation")
            .long("List recorded steps in creation-time and ID order. Raw tool inputs and\noutputs may contain sensitive data. Thinking and reasoning content is withheld.\nFinal responses remain in thread messages; steps are not individual LLM turns.\nToken counts can arrive late or be null. Cache counts are included in input tokens.\nStep counts are allocated shares and may not sum to invocation totals. Costs are not exposed.")
            .args(Args::Exact(1))
            .run(|ctx| {
                let c = new_client(ctx)?;
                let q = paged_query(ctx);
                let path = format!("invocations/{}/steps", path_escape(&ctx.args[0]));
                print_result(&list_or_all(&c, &path, &q, ctx.bool("all"))?)
            }),
        "maximum number of steps to return",
    );
    Cmd::new(
        "invocations",
        "Inspect agent executions discovered through thread events",
    )
    .pflag(config_flag())
    .sub(get_cmd("invocations", "invocation"))
    .sub(steps)
}

// ---------------------------------------------------------------- auth / config / version

fn org_slug_from_user(user: &[u8]) -> Result<String, Error> {
    let parse_err = |m: String| Error::msg(format!("parse /users/me response: {m}"));
    let v = json::parse(user).ok_or_else(|| parse_err(go_unmarshal_error(user)))?;
    let org = match &v {
        json::Value::Obj(m) => m
            .iter()
            .rev()
            .find(|(k, _)| k == "organization")
            .or_else(|| {
                m.iter()
                    .rev()
                    .find(|(k, _)| k.eq_ignore_ascii_case("organization"))
            })
            .map(|(_, v)| v),
        json::Value::Null => None,
        other => {
            return Err(parse_err(format!(
                "json: cannot unmarshal {} into Go value of type struct {{ Organization struct {{ Slug string \"json:\\\"slug\\\"\" }} \"json:\\\"organization\\\"\" }}",
                other.go_kind()
            )));
        }
    };
    let slug = match org {
        Some(json::Value::Obj(m)) => match m
            .iter()
            .rev()
            .find(|(k, _)| k == "slug")
            .or_else(|| m.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case("slug")))
            .map(|(_, v)| v)
        {
            Some(json::Value::Str(s)) => s.clone(),
            Some(json::Value::Null) | None => String::new(),
            Some(o) => {
                return Err(parse_err(format!(
                    "json: cannot unmarshal {} into Go struct field .organization.slug of type string",
                    o.go_kind()
                )));
            }
        },
        Some(json::Value::Null) | None => String::new(),
        Some(o) => {
            return Err(parse_err(format!(
                "json: cannot unmarshal {} into Go struct field .organization of type struct {{ Slug string \"json:\\\"slug\\\"\" }}",
                o.go_kind()
            )));
        }
    };
    if slug.is_empty() {
        return Err(Error::msg("no organization in /users/me response"));
    }
    Ok(slug)
}

fn token_page_url(base: &str, org: &str) -> String {
    let mut b = base.trim_end_matches('/').to_string();
    if !org.is_empty() {
        b.push('/');
        b.push_str(org);
    }
    b + "/personal-tokens?autoCreate=true&name=Interloom%20CLI"
}

fn read_api_key(base: &str, org: &str) -> Result<String, Error> {
    let tty = crate::sys::stdin_is_tty();
    if !tty {
        let data = crate::sys::read_all_stdin().map_err(Error::from)?;
        let key = String::from_utf8_lossy(&data).trim().to_string();
        if !key.is_empty() {
            return Ok(key);
        }
    }
    let env = config::env(config::ENV_API_KEY);
    if !env.is_empty() {
        return Ok(env);
    }
    if tty {
        let url = token_page_url(base, org);
        if crate::sys::open_browser(&url).is_err() {
            eprint!("Open this page to create an API key:\n  {url}\n\n");
        } else {
            eprint!("Opened {url} in your browser to create an API key.\n\n");
        }
        return crate::sys::prompt_hidden("Paste your API key: ");
    }
    Err(Error::msg(format!(
        "no API key: pipe it via stdin or set {}",
        config::ENV_API_KEY
    )))
}

fn auth_cmd() -> Cmd {
    let login = Cmd::new("login [instance]", "Store an API key for an instance")
        .long("Store an API key for an instance.\n\nDefaults to app.interloom.com. To target another instance, pass it as an\nargument or via --config-name: a short name (dev), a host (dev.interloom.com),\nor a local address (localhost:8080, always http).\n\nEach config is identified by host and organization, so the same host can\nhold several organizations side by side (e.g. app-acme, app-beta).\n\nThe API key is never read from a flag: pipe it via stdin, set INTERLOOM_API_KEY,\nor paste it when prompted. When prompting, the instance's personal-tokens page\nis opened in your browser so you can create a key; pass --organization-slug to\nopen that organization's page (/<slug>/personal-tokens).")
        .args(Args::Max(1))
        .flag(Flag::new(Kind::Str, "organization-slug", "organization slug used to scope the token-creation page opened in the browser"))
        .run(|ctx| {
            let input = if let Some(a) = ctx.args.first() {
                a.clone()
            } else if !config_name(ctx).is_empty() {
                config_name(ctx)
            } else {
                "app.interloom.com".into()
            };
            let (host, base) = config::normalize(&input)?;
            let key = read_api_key(&base, &ctx.str("organization-slug"))?;
            let c = Client::new(&base, &key);
            let user = match c.get("users", "me") {
                Ok(u) => u,
                Err(e) if e.is_auth() => return Err(Error::msg(format!("authentication failed for {base}: invalid API key"))),
                Err(e @ Error::Api { .. }) => return Err(e),
                Err(e) => return Err(Error::msg(format!("could not reach {base}: {}", e.text()))),
            };
            let org = org_slug_from_user(&user)?;
            let name = config::name(&host, &org);
            config::save_config(&name, &config::Config { api_key: key, base_url: base.clone(), organization_slug: org.clone() })?;
            config::set_current_config_name(&name)?;
            eprintln!("Logged in to {base} as organization {} (config {}) and set as current.", go_quote(org.as_bytes()), go_quote(name.as_bytes()));
            print_result(
                format!(
                    "{{\"config_name\":{},\"base_url\":{},\"organization_slug\":{},\"status\":\"authenticated\"}}",
                    go_quote(name.as_bytes()),
                    go_quote(base.as_bytes()),
                    go_quote(org.as_bytes())
                )
                .as_bytes(),
            )
        });
    let status = Cmd::new("status", "Verify the current credentials and show the authenticated user").args(Args::None).run(|ctx| {
        let r = config::resolve(&config_name(ctx), &base_url_flag(ctx))?;
        let c = Client::new(&r.base_url, &r.api_key);
        let user = c.get("users", "me")?;
        if !r.config_name.is_empty()
            && let Ok(mut cfg) = config::load_config(&r.config_name)
                && cfg.organization_slug.is_empty()
                    && let Ok(slug) = org_slug_from_user(&user) {
                        cfg.organization_slug = slug;
                        let _ = config::save_config(&r.config_name, &cfg);
                    }
        if !user.trim_ascii().is_empty() && !json::valid(&user) {
            return Err(Error::msg("json: error calling MarshalJSON for type json.RawMessage: invalid character in JSON input"));
        }
        let out = Obj::new().str("config_name", &r.config_name).str("base_url", &r.base_url).str("status", "ok").raw("user", &user).finish();
        print_result(&out)
    });
    Cmd::new("auth", "Manage authentication")
        .pflag(config_flag())
        .sub(login)
        .sub(status)
}

fn config_cmd() -> Cmd {
    let list = Cmd::new("list", "List saved configs")
        .args(Args::None)
        .run(|_| {
            let names = config::list_configs()?;
            let current = config::current_config_name();
            let mut items = b"[".to_vec();
            for (i, n) in names.iter().enumerate() {
                if i > 0 {
                    items.push(b',');
                }
                let cfg = config::load_lenient(n);
                let mut o = Obj::new().str("name", n).str("base_url", &cfg.base_url);
                if !cfg.organization_slug.is_empty() {
                    o = o.str("organization_slug", &cfg.organization_slug);
                }
                items.extend(o.bool("current", *n == current).finish());
            }
            items.push(b']');
            print_result(
                &Obj::new()
                    .str("current", &current)
                    .raw("configs", &items)
                    .finish(),
            )
        });
    let use_ = Cmd::new("use <config>", "Set the current config (no API key needed)")
        .args(Args::Exact(1))
        .run(|ctx| {
            let name = &ctx.args[0];
            let cfg = config::load_config(name).map_err(|_| {
                Error::msg(format!(
                    "config {} not found: run `interloom auth login {name}`",
                    go_quote(name.as_bytes())
                ))
            })?;
            config::set_current_config_name(name)?;
            let mut o = Obj::new()
                .str("config", name)
                .str("base_url", &cfg.base_url);
            if !cfg.organization_slug.is_empty() {
                o = o.str("organization_slug", &cfg.organization_slug);
            }
            print_result(&o.str("status", "current").finish())
        });
    let current = Cmd::new("current", "Print the current config").args(Args::None).run(|_| {
        let name = config::current_config_name();
        if name.is_empty() {
            return Err(Error::msg("no current config: run `interloom auth login` or `interloom config use <config>`"));
        }
        let cfg = config::load_lenient(&name);
        let mut o = Obj::new().str("config", &name).str("base_url", &cfg.base_url);
        if !cfg.organization_slug.is_empty() {
            o = o.str("organization_slug", &cfg.organization_slug);
        }
        print_result(&o.finish())
    });
    let delete = Cmd::new(
        "delete <config>",
        "Remove a saved config (does not revoke the API key)",
    )
    .args(Args::Exact(1))
    .run(|ctx| {
        let name = &ctx.args[0];
        if let Err((not_found, e)) = config::delete_config(name) {
            return Err(if not_found {
                Error::msg(format!("config {} not found", go_quote(name.as_bytes())))
            } else {
                e
            });
        }
        print_result(
            format!(
                "{{\"config\":{},\"status\":\"deleted\"}}",
                go_quote(name.as_bytes())
            )
            .as_bytes(),
        )
    });
    Cmd::new("config", "Manage saved configs")
        .sub(list)
        .sub(use_)
        .sub(current)
        .sub(delete)
}

fn tui_cmd() -> Cmd {
    const NOTICE: &str = "The TUI was removed. To use it, install version 0.34.0 with this command: npm install -g @interloom/cli@0.34.0";
    let mut cmd = Cmd::new("tui", NOTICE)
        .flag(Flag::new(Kind::Str, "config-name", "name of the config to use").short(b'c'))
        .run(|_| Err(Error::msg(NOTICE)));
    cmd.hidden = true;
    cmd
}

fn version_cmd() -> Cmd {
    Cmd::new("version", "Print the CLI version")
        .args(Args::None)
        .run(|_| {
            print_result(format!("{{\"version\":{}}}", go_quote(version().as_bytes())).as_bytes())
        })
}

// ---------------------------------------------------------------- root

pub fn root(first: Option<&str>) -> Cmd {
    // A direct command needs only its own subtree. Help, completion, global
    // flags and unknown commands need the full tree for lookup and suggestions.
    type CommandBuilder = (&'static str, fn() -> Cmd);
    const COMMANDS: &[CommandBuilder] = &[
        ("auth", auth_cmd),
        ("config", config_cmd),
        ("case-ingestions", case_ingestions_cmd),
        ("databases", databases_cmd),
        ("spaces", spaces_cmd),
        ("cases", cases_cmd),
        ("notes", || resource_cmd(&api_resource("notes"))),
        ("procedures", || resource_cmd(&api_resource("procedures"))),
        ("stages", || stage_expectations_cmd("stages", "stage")),
        ("procedure-stages", || {
            stage_expectations_cmd("procedure-stages", "procedure-stage")
        }),
        ("expectations", expectations_write_cmd),
        ("skills", || resource_cmd(&api_resource("skills"))),
        ("agents", agents_cmd),
        ("agent-requests", agent_requests_cmd),
        ("assistant-chats", assistant_chats_cmd),
        ("models", || resource_cmd(&api_resource("models"))),
        ("outbound-networks", || {
            resource_cmd(&api_resource("outbound-networks"))
        }),
        ("tools", || resource_cmd(&api_resource("tools"))),
        ("secrets", || resource_cmd(&api_resource("secrets"))),
        ("files", files_cmd),
        ("dictation", dictation_cmd),
        ("users", users_cmd),
        ("threads", threads_cmd),
        ("invocations", invocations_cmd),
        ("mcp", crate::mcp::mcp_cmd),
        ("tui", tui_cmd),
        ("version", version_cmd),
    ];
    let mut root = Cmd::new("interloom", "Interloom CLI — manage spaces, cases, notes, files and more")
        .long("interloom is an agent-first command line interface for the Interloom REST API.\nOutput is JSON by default; errors are a JSON envelope on stderr with stable exit codes.")
        .pflag(Flag::new(Kind::Str, "base-url", "override the API base URL"))
        .pflag(Flag::new(Kind::Str, "output", "output format: json").short(b'o').def("json"));
    if let Some((_, build)) = COMMANDS.iter().find(|(name, _)| Some(*name) == first) {
        return root.sub(build());
    }
    root.subs.extend(COMMANDS.iter().map(|(_, build)| build()));
    root
}
