use crate::cli::{Ctx, Run, boolean, command, flag, integer, list_flag};
use crate::client::{Client, Query, path_escape};
use crate::config;
use crate::error::Error;
use clap::Command;
use serde_json::{Value, json};
use std::io::{IsTerminal, Write};

pub const IDEMPOTENCY_HELP: &str = "client key (1–255 characters); reuse with the same body for up to 7 days; different bodies return 409";
pub const HEADER_IDEMPOTENCY: &str = "Idempotency-Key";
const CURSOR_HELP: &str = "pagination cursor from a previous next_cursor";
const ALL_HELP: &str = "fetch all pages and aggregate into a single list";

pub fn version() -> &'static str {
    option_env!("INTERLOOM_VERSION")
        .filter(|v| !v.is_empty())
        .unwrap_or("dev")
}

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

pub fn api_resources() -> Vec<Resource> {
    let r = |name, singular| Resource {
        name,
        singular,
        ..Default::default()
    };
    vec![
        Resource { read_only: true, no_get: true, ..r("activity", "activity item") },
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

pub fn new_client(ctx: &Ctx) -> Result<Client, Error> {
    let out = ctx.str("output");
    if out != "json" {
        return Err(Error::msg(format!(
            "unsupported output format {out:?} (only json is supported)"
        )));
    }
    let r = config::resolve(&ctx.str("config-name"), &ctx.str("base-url"))?;
    Client::new(&r.base_url, &r.api_key)
}

fn print_json(value: &Value) -> Result<(), Error> {
    let mut out = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut out, value)?;
    Ok(writeln!(out)?)
}

fn print_result(raw: &[u8]) -> Result<(), Error> {
    if raw.trim_ascii().is_empty() {
        return Ok(());
    }
    if let Ok(value) = serde_json::from_slice(raw) {
        return print_json(&value);
    }
    let mut out = std::io::stdout().lock();
    out.write_all(raw)?;
    Ok(writeln!(out)?)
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

fn body_flags(c: Command) -> Command {
    c.arg(flag("file", "path to a JSON body file, or - for stdin").short('f'))
        .arg(flag("data", "inline JSON body").short('d'))
}

pub fn config_flag() -> clap::Arg {
    flag(
        "config-name",
        "name of the config to use (defaults to the current config)",
    )
    .short('c')
    .global(true)
}

fn paging_flags(c: Command, limit_help: &str) -> Command {
    c.arg(integer("limit", limit_help))
        .arg(flag("cursor", CURSOR_HELP))
        .arg(boolean("all", ALL_HELP))
}

fn read_body(ctx: &Ctx) -> Result<Vec<u8>, Error> {
    let data = ctx.str("data");
    if !data.is_empty() {
        return Ok(data.into_bytes());
    }
    let file = ctx.str("file");
    if file == "-" || (file.is_empty() && !std::io::stdin().is_terminal()) {
        return Ok(crate::sys::read_all_stdin()?);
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

fn resource_body(r: &Resource, ctx: &Ctx, create: bool) -> Result<Vec<u8>, Error> {
    let mut out = serde_json::Map::new();
    let mut missing = Vec::new();
    for f in r.fields_for(create) {
        let flag = f.flag_name();
        if ctx.changed(&flag) {
            let value = if f.multi {
                Value::from(ctx.slice(&flag))
            } else if f.boolean {
                Value::Bool(ctx.value(&flag))
            } else {
                Value::String(ctx.str(&flag))
            };
            out.insert(f.name.into(), value);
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
    Ok(serde_json::to_vec(&out)?)
}

pub fn deleted_body(id: &str) -> Vec<u8> {
    json!({"id": id, "deleted": true}).to_string().into_bytes()
}

fn list_query(r: &Resource, ctx: &Ctx) -> Query {
    let mut q = Query::default();
    if !r.no_paging && ctx.changed("limit") {
        q.set("limit", ctx.value::<i64>("limit").to_string());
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

fn list_cmd(r: &Resource) -> Command {
    let rr = r.clone();
    let mut c = command("list", format!("List {}", r.name)).run(move |ctx| {
        let c = new_client(ctx)?;
        let q = list_query(&rr, ctx);
        let all = !rr.no_paging && ctx.value::<bool>("all");
        print_result(&list_or_all(&c, rr.name, &q, all)?)
    });
    if !r.no_paging {
        c = paging_flags(c, "maximum number of items to return");
    }
    for f in &r.filters {
        let name = f.name.replace('_', "-");
        c = c.arg(if f.multi {
            list_flag(&name, f.usage)
        } else {
            flag(&name, f.usage)
        });
    }
    c
}

fn get_cmd(name: &'static str, singular: &str) -> Command {
    command("get <id>", format!("Get a single {singular} by ID")).run(move |ctx| {
        let c = new_client(ctx)?;
        print_result(&c.get(name, &ctx.args[0])?)
    })
}

fn field_flags(r: &Resource, mut c: Command, create: bool) -> Command {
    for f in r.fields_for(create) {
        let mut usage = f.usage.to_string();
        if create && f.required {
            usage.push_str(" (required)");
        }
        let name = f.flag_name();
        c = c.arg(if f.multi {
            list_flag(&name, usage)
        } else if f.boolean {
            boolean(&name, usage)
        } else {
            flag(&name, usage)
        });
    }
    c
}

fn create_cmd(r: &Resource) -> Command {
    let rr = r.clone();
    let mut c = command(
        "create",
        format!("Create a {} from a JSON body", r.singular),
    )
    .run(move |ctx| {
        let c = new_client(ctx)?;
        let body = resource_body(&rr, ctx, true)?;
        let h = idem_headers(ctx, rr.idempotent_create);
        print_result(&c.create(rr.name, &body, &hdrs(&h))?)
    });
    c = body_flags(field_flags(r, c, true));
    if r.idempotent_create {
        c = c.arg(flag("idempotency-key", IDEMPOTENCY_HELP));
    }
    c
}

fn update_cmd(r: &Resource) -> Command {
    let rr = r.clone();
    let mut c = command(
        "update <id>",
        format!("Update a {} from a JSON body", r.singular),
    )
    .run(move |ctx| {
        let c = new_client(ctx)?;
        let body = resource_body(&rr, ctx, false)?;
        let h = idem_headers(ctx, rr.idempotent_update);
        print_result(&c.update(rr.name, &ctx.args[0], &body, &hdrs(&h))?)
    });
    c = body_flags(field_flags(r, c, false));
    if r.idempotent_update {
        c = c.arg(flag("idempotency-key", IDEMPOTENCY_HELP));
    }
    c
}

fn delete_cmd(name: &'static str, singular: &str) -> Command {
    command("delete <id>", format!("Delete a {singular} by ID")).run(move |ctx| {
        let c = new_client(ctx)?;
        let mut raw = c.delete(name, &ctx.args[0], &[])?;
        if raw.is_empty() {
            raw = deleted_body(&ctx.args[0]);
        }
        print_result(&raw)
    })
}

fn relationships_cmd(r: &Resource) -> Command {
    let name = r.name;
    let c = command(
        "relationships <id>",
        format!("List a {}'s relationships", r.singular),
    )
    .run(move |ctx| {
        let c = new_client(ctx)?;
        let q = paged_query(ctx);
        let path = format!("{name}/{}/relationships", path_escape(&ctx.args[0]));
        print_result(&list_or_all(&c, &path, &q, ctx.value::<bool>("all"))?)
    });
    paging_flags(c, "maximum number of relationships to return")
}

fn resource_cmd(r: &Resource) -> Command {
    let mut c = command(r.name, format!("Manage {}", r.name))
        .arg(config_flag())
        .subcommand(list_cmd(r));
    if !r.no_get {
        c = c.subcommand(get_cmd(r.name, r.singular));
    }
    if r.has_relationships {
        c = c.subcommand(relationships_cmd(r));
    }
    if r.name == "cases" || r.name == "procedures" {
        c = c.subcommand(expectations_get_cmd(r.name, r.singular));
    }
    if r.read_only {
        return c;
    }
    if !r.no_create {
        c = c.subcommand(create_cmd(r));
    }
    if !r.no_update {
        c = c.subcommand(update_cmd(r));
    }
    if !r.no_delete {
        c = c.subcommand(delete_cmd(r.name, r.singular));
    }
    c
}

fn get_sub(
    use_: &str,
    short: &str,
    path: impl Fn(&str) -> String + Send + Sync + 'static,
) -> Command {
    command(use_, short).run(move |ctx| {
        let c = new_client(ctx)?;
        print_result(&c.list(&path(&path_escape(&ctx.args[0])), None)?)
    })
}

const EXPECTATIONS_FEATURE_HELP: &str = "Adding or changing an llm_judge (Model) check requires a model available to the organization, or null for its default model; saved identical checks are kept. A target allows up to 10 Model checks; a request that adds more is rejected, but a target already over the limit can still be edited and reduced.";
const EXPECTATIONS_GRADING_HELP: &str =
    "Returns 409 expectations_being_graded during grading; try again shortly.";

pub fn expectations_help() -> String {
    "Read the directly attached root suite and ordered checks; does not evaluate or combine stage expectations. Returns 404 when no accessible suite exists.".to_string()
}
pub fn set_expectations_help() -> String {
    format!(
        "Create or replace the complete definition for a STAGE, PROCEDURE_STAGE, CASE, or PROCEDURE target. Output assertions support only stages and procedure stages. Requires edit permission. Omitted mode and is_gating reset to all and false. Identical submissions leave the suite unchanged; changed check lists receive new IDs. {EXPECTATIONS_FEATURE_HELP} {EXPECTATIONS_GRADING_HELP}"
    )
}
pub fn delete_expectations_help() -> String {
    format!(
        "Delete a stage, procedure-stage, case, or procedure root suite and its owned checks by suite ID, not target ID. Requires target edit permission. Dismisses pending human reviews; a waiting stage or case can then continue. Recorded results remain in history. Missing or inaccessible suites, unsupported owner types, and repeated deletion return 404. {EXPECTATIONS_GRADING_HELP}"
    )
}

fn expectations_get_cmd(name: &'static str, singular: &str) -> Command {
    get_sub(
        &format!("expectations <{singular}-id>"),
        &format!("Get {singular} expectations"),
        move |id| format!("{name}/{id}/expectations"),
    )
    .long_about(expectations_help())
}

fn stage_expectations_cmd(name: &'static str, singular: &str) -> Command {
    command(name, format!("Read {singular} expectations"))
        .arg(config_flag())
        .subcommand(expectations_get_cmd(name, singular))
}

fn expectations_write_cmd() -> Command {
    let r = Resource {
        name: "expectations",
        singular: "expectation suite",
        ..Default::default()
    };
    let set = create_cmd(&r)
        .name("set")
        .about("Create or replace a target's complete expectation definition")
        .long_about(set_expectations_help());
    let del = delete_cmd("expectations", "expectation suite")
        .mut_arg("id", |a| a.value_name("suite-id"))
        .long_about(delete_expectations_help());
    command("expectations", "Manage expectations")
        .arg(config_flag())
        .subcommand(set)
        .subcommand(del)
}

pub const QUALITY_WATCHES_LIST_HELP: &str = "List the stage metrics watched in a Space and the ones available to watch, without values or dates. Each item has a procedure_stage target, a metric (pass_rate or average_elapsed_seconds), and a status (watched or available). Requires Space manager or owner access.";
pub const QUALITY_WATCHES_SET_HELP: &str = "Add or remove stage quality watches for everyone in the Space. The JSON body needs both watch and unwatch arrays of {\"target\":{\"type\":\"procedure_stage\",\"id\":\"...\"},\"metric\":\"pass_rate\"} items; metric is pass_rate or average_elapsed_seconds. Existing watches keep their order and new watches go last. Adding an existing watch or removing a missing one does nothing. Returns the updated list. Requires Space manager or owner access.";

fn spaces_cmd() -> Command {
    let members_list = paging_flags(
        command("list <space-id>", "List a Space's members").run(|ctx| {
            let c = new_client(ctx)?;
            let q = paged_query(ctx);
            let path = format!("spaces/{}/members", path_escape(&ctx.args[0]));
            print_result(&list_or_all(&c, &path, &q, ctx.value::<bool>("all"))?)
        }),
        "maximum number of members to return",
    );
    let members_add = body_flags(
        command(
            "add <space-id> <user-id>",
            "Add a Space member or update their role",
        )
        .run(|ctx| {
            let c = new_client(ctx)?;
            let body = if !ctx.changed("role") {
                read_body(ctx)?
            } else if raw_body_given(ctx) {
                return Err(Error::msg("pass either --role or a JSON body, not both"));
            } else {
                serde_json::to_vec(&json!({"role": ctx.str("role")}))?
            };
            let path = format!(
                "spaces/{}/members/{}",
                path_escape(&ctx.args[0]),
                path_escape(&ctx.args[1])
            );
            print_result(&c.replace(&path, &body, &[])?)
        })
        .arg(flag("role", "member role: member, manager, or viewer")),
    );
    let members_remove = command(
        "remove <space-id> <user-id>",
        "Remove a member from a Space",
    )
    .run(|ctx| {
        let c = new_client(ctx)?;
        let path = format!("spaces/{}/members", path_escape(&ctx.args[0]));
        print_result(&c.delete(&path, &ctx.args[1], &[])?)
    });
    let members = command("members", "Manage a Space's members")
        .subcommand(members_add)
        .subcommand(members_list)
        .subcommand(members_remove);

    let trigger_get = get_sub("get <space-id>", "Get a Space's triage trigger", |id| {
        format!("spaces/{id}/trigger")
    });
    let trigger_update = body_flags(
        command(
            "update <space-id>",
            "Update a Space's triage trigger from a JSON body",
        )
        .run(|ctx| {
            let c = new_client(ctx)?;
            let body = read_body(ctx)?;
            let res = format!("spaces/{}", path_escape(&ctx.args[0]));
            print_result(&c.update(&res, "trigger", &body, &[])?)
        }),
    );
    let trigger = command("trigger", "Manage a Space's triage trigger")
        .subcommand(trigger_get)
        .subcommand(trigger_update);

    let watches_list = get_sub(
        "list <space-id>",
        "List a Space's watched and available stage metrics",
        |id| format!("spaces/{id}/quality-watches"),
    )
    .long_about(QUALITY_WATCHES_LIST_HELP);
    let watches_set = body_flags(
        command("set <space-id>", "Add or remove a Space's quality watches")
            .long_about(QUALITY_WATCHES_SET_HELP)
            .run(|ctx| {
                let c = new_client(ctx)?;
                let body = read_body(ctx)?;
                let path = format!("spaces/{}/quality-watches", path_escape(&ctx.args[0]));
                print_result(&c.create(&path, &body, &[])?)
            }),
    );
    let watches = command("quality-watches", "Manage a Space's stage quality watches")
        .subcommand(watches_list)
        .subcommand(watches_set);

    resource_cmd(&api_resource("spaces"))
        .subcommand(members)
        .subcommand(trigger)
        .subcommand(watches)
        .subcommand(usage_cmd("spaces"))
        .subcommand(space_email_cmd())
}

fn space_email_cmd() -> Command {
    let mut cmd = command("email-addresses", "Manage a Space's email addresses");
    for action in ["get", "configure", "disable"] {
        let use_ = if action == "disable" {
            "disable <space-id> <local-part>".to_string()
        } else {
            format!("{action} <space-id>")
        };
        let mut child =
            command(use_, format!("{action} a Space's email addresses")).run(move |ctx| {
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
            child = child.arg(flag("idempotency-key", IDEMPOTENCY_HELP));
        }
        cmd = cmd.subcommand(child);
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

fn usage_cmd(resource: &'static str) -> Command {
    let mut c = get_sub("usage <id>", "Get all-time usage totals", move |id| format!("{resource}/{id}/usage")).long_about(
        "Get all-time usage totals. Metrics can arrive late, and costs in EUR can be incomplete or null.\nCase totals include descendants. Space usage requires owner or manager access.",
    );
    if resource == "spaces" {
        let b = command("breakdowns <space-id>", "Get all-time Space usage grouped by case, model, or agent")
            .long_about("Get all-time Space usage groups in group-key order. Requires owner or manager access.\nCase groups can have different totals from Space usage. Omit --limit for all groups.")
            .arg(flag("group-by", "group by case, model, or agent (required)"))
            .arg(integer("limit", "maximum groups to return (at least 1); omit for all groups"))
            .run(|ctx| {
                let group = ctx.str("group-by");
                if !matches!(group.as_str(), "case" | "model" | "agent") {
                    return Err(Error::msg("--group-by must be case, model, or agent"));
                }
                let mut q = Query::default();
                q.set("group_by", group);
                if ctx.changed("limit") {
                    let l = ctx.value::<i64>("limit");
                    if l < 1 {
                        return Err(Error::msg("--limit must be at least 1"));
                    }
                    q.set("limit", l.to_string());
                }
                let c = new_client(ctx)?;
                let path = format!("spaces/{}/usage/breakdowns", path_escape(&ctx.args[0]));
                print_result(&c.list(&path, Some(&q))?)
            });
        c = c.subcommand_negates_reqs(true).subcommand(b);
    }
    c
}

fn recommendations_cmd(name: &'static str, max: i64, default: i64) -> Command {
    command(format!("{name} <case-id>"), format!("Get ranked {name} for a case"))
        .long_about("Get ranked results without pagination. Scores are comparable only within this response,\nnot confidence estimates. Both commands use the containing root case.\nSimilar cases combine semantic and shared-object matches.")
        .arg(integer("limit", format!("maximum ranked results (1–{max}); does not change scores")).default_value(default.to_string()))
        .run(move |ctx| {
            let mut q = Query::default();
            if ctx.changed("limit") {
                let l = ctx.value::<i64>("limit");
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

fn cases_cmd() -> Command {
    resource_cmd(&api_resource("cases"))
        .subcommand(usage_cmd("cases"))
        .subcommand(get_sub(
            "stages <case-id>",
            "List all stages of a case in order, without pagination",
            |id| format!("cases/{id}/stages"),
        ))
        .subcommand(recommendations_cmd("similar-cases", 30, 10))
        .subcommand(recommendations_cmd("relevant-objects", 100, 20))
}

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
    Ok(serde_json::to_vec(
        &json!({"agent_id":agent, "equipped":equip, "skill_id":skill}),
    )?)
}

fn agents_cmd() -> Command {
    let tools_list = get_sub("list <agent-id>", "List an Agent's assigned tools", |id| {
        format!("agents/{id}/tools")
    });
    let tools_replace = body_flags(
        command("replace <agent-id>", "Replace an Agent's assigned tools")
            .long_about("Replace an Agent's assigned tools. For assistants, supply only custom tool IDs.\nExisting built-in tools remain assigned, including when tool_ids is empty.")
            .run(|ctx| {
                let c = new_client(ctx)?;
                let body = if !ctx.changed("tool-ids") {
                    read_body(ctx)?
                } else if raw_body_given(ctx) {
                    return Err(Error::msg("pass either --tool-ids or a JSON body, not both"));
                } else {
                    serde_json::to_vec(&json!({"tool_ids":ctx.slice("tool-ids")}))?
                };
                let path = format!("agents/{}/tools", path_escape(&ctx.args[0]));
                print_result(&c.replace(&path, &body, &[])?)
            })
            .arg(list_flag("tool-ids", "Tool IDs to assign (repeatable)")),
    );
    let tools = command("tools", "Manage an Agent's assigned tools")
        .subcommand(tools_list)
        .subcommand(tools_replace);
    let mut skills = command("skills", "Manage an agent's skill assignments");
    for action in ["equip", "remove"] {
        skills = skills.subcommand(
            command(
                format!("{action} <agent-id> <skill-id>"),
                format!("{action} an agent skill assignment"),
            )
            .long_about(SKILL_ASSIGNMENT_HELP)
            .arg(flag("idempotency-key", IDEMPOTENCY_HELP))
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
    resource_cmd(&api_resource("agents"))
        .subcommand(tools)
        .subcommand(skills)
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

fn agent_requests_cmd() -> Command {
    let mut cmd = resource_cmd(&api_resource("agent-requests")).long_about("Read and answer agent requests. List returns only pending requests in the API key owner's Inbox, newest first. Get can read requests in accessible cases and Odin chats.");
    for action in ["answer", "dismiss"] {
        let help = if action == "answer" {
            ANSWER_AGENT_REQUEST_HELP
        } else {
            DISMISS_AGENT_REQUEST_HELP
        };
        let mut child = command(
            format!("{action} <id>"),
            format!("{action} an agent request"),
        )
        .long_about(help)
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
        cmd = cmd.subcommand(child);
    }
    cmd
}

fn assistant_chats_cmd() -> Command {
    let r = Resource {
        name: "assistant-chats",
        singular: "assistant chat",
        ..Default::default()
    };
    let create = command("create", "Create an empty chat with your personal Odin assistant")
        .long_about("Create an empty chat without a request body. Use the returned thread ID\nwith threads events and threads messages create. Assistant replies arrive asynchronously.")
        .arg(flag("idempotency-key", IDEMPOTENCY_HELP))
        .run(|ctx| {
            let c = new_client(ctx)?;
            let h = idem_headers(ctx, true);
            print_result(&c.create("assistant-chats", &[], &hdrs(&h))?)
        });
    let remove = delete_cmd("assistant-chats", "assistant chat")
        .mut_arg("id", |a| a.value_name("chat-id"))
        .long_about("Permanently delete your Odin chat and its thread. Use the chat ID, not the thread ID. Stops runs in progress. Missing, other users', and already deleted chats return 404.");
    command(
        "assistant-chats",
        "List, create, or delete chats with your personal Odin assistant",
    )
    .arg(config_flag())
    .subcommand(list_cmd(&r))
    .subcommand(create)
    .subcommand(remove)
}

fn databases_cmd() -> Command {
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
    let list = list_cmd(&r).mut_arg("space-id", |arg| arg.required(true));
    let create = create_cmd(&r).long_about("Create a database or retrieve a compatible database with the same space-local key.\nUse --data, --file, or stdin to supply space_id, key, title, and the required\nnested initial schema (columns and row_key_column).");
    let del =
        delete_cmd("databases", "database").about("Permanently delete a database and all its rows");
    let action = |use_: &str, short: &str, long: &str, suffix: &'static str| {
        body_flags(
            command(use_, short)
                .long_about(long.to_owned())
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
    command("databases", "Create, list, inspect, write, and delete databases")
        .arg(config_flag())
        .subcommand(list)
        .subcommand(create)
        .subcommand(del)
        .subcommand(get_cmd("databases", "database").about("Describe a database by ID without loading rows"))
        .subcommand(action("query <id>", "Query a bounded page of database rows", "Query a bounded page of database rows. The JSON body must contain\nselected_columns and page_size, and may contain filters, sort, and cursor.", "query"))
        .subcommand(action("aggregate <id>", "Calculate aggregate values for database rows", "Calculate aggregate values for database rows. The JSON body must contain\nexpressions and may contain up to five equality filters.", "aggregate"))
        .subcommand(action("upsert <id>", "Add or fully replace database rows", "Add or fully replace database rows. The JSON body must contain\nexpected_revision and rows (up to 1,000 complete rows with their keys).\nFetch the schema and revision first. Omitted optional values become null.\nFor an exact retry, preserve the original expected_revision and rows.", "upsert"))
        .subcommand(action("add-columns <id>", "Append optional columns to a database", "Append optional columns using expected_revision and an ordered columns array\nof name, type, and optional description values. Existing rows read as null\nin new columns. Existing columns and the row key cannot change.\nFor an exact retry, preserve the original revision and columns.", "columns"))
}

pub fn download_url(raw: &[u8], id: &str) -> Result<String, Error> {
    let file: Value = serde_json::from_slice(raw)?;
    file["download_url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| Error::msg(format!("file {id} has no download_url")))
}

pub fn create_out_file(path: &str) -> Result<std::fs::File, Error> {
    std::fs::File::create(path).map_err(crate::sys::path_err("open", path))
}

fn files_cmd() -> Command {
    let upload = command(
        "upload <path>",
        "Upload a file (optionally attached to a Space or Case)",
    )
    .arg(flag("space-id", "attach the file to a Space"))
    .arg(flag("case-id", "attach the file to a Case"))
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
    let download = command(
        "download <id>",
        "Download a file's bytes (to stdout, or --out)",
    )
    .arg(flag("out", "write to this path instead of stdout"))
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
        print_json(&json!({"id":id, "path":out, "status":"downloaded"}))
    });
    resource_cmd(&api_resource("files"))
        .subcommand(upload)
        .subcommand(download)
}

pub const TRANSCRIBE_HELP: &str = "Transcribe one local audio clip (up to 25,000,000 bytes) with the organization's voice model and return {\"text\": ...}. The service does not store the audio or the transcript. Returns 403 dictation_unavailable when voice dictation is off or no voice model is set, 400 empty_audio, 413 audio_too_large, 415 unsupported_audio_type, 502 transcription_failed, and 504 transcription_timed_out.";
pub const CONTENT_TYPE_HELP: &str = "audio MIME type: audio/flac, audio/mp4, audio/mpeg, audio/ogg, audio/wav, audio/webm, or audio/x-wav; default from the file extension";
pub const LANGUAGES_HELP: &str =
    "up to five likely ISO 639-1 codes, most likely first; omit for automatic detection";
pub const RECORDED_SECONDS_HELP: &str = "clip duration measured by the client, 0 to 86400 seconds";
pub const DICTATION_THREAD_HELP: &str = "case conversation thread ID, used only for usage metrics";

pub fn transcribe(
    c: &Client,
    path: &str,
    content_type: &str,
    langs: &[String],
    seconds: &str,
    thread: &str,
) -> Result<Vec<u8>, Error> {
    let ct = if content_type.is_empty() {
        let ext = std::path::Path::new(path)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let t = match ext.to_ascii_lowercase().as_str() {
            "flac" => "audio/flac",
            "m4a" | "mp4" | "aac" => "audio/mp4",
            "mp3" => "audio/mpeg",
            "ogg" | "oga" | "opus" => "audio/ogg",
            "wav" => "audio/wav",
            "webm" => "audio/webm",
            _ => "",
        };
        if t.is_empty() {
            return Err(Error::msg(format!(
                "cannot infer the audio type from {path:?}; pass the content type"
            )));
        }
        t.to_string()
    } else {
        content_type.to_string()
    };
    let f = std::fs::File::open(path).map_err(crate::sys::path_err("open", path))?;
    let mut q = Query::default();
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
        Some(tokio::fs::File::from_std(f).into()),
        &ct,
        &[],
    )
}

fn dictation_cmd() -> Command {
    let t = command("transcribe <audio-path>", "Transcribe a local audio clip")
        .long_about(TRANSCRIBE_HELP)
        .arg(flag("content-type", CONTENT_TYPE_HELP))
        .arg(list_flag(
            "languages",
            format!("{LANGUAGES_HELP} (repeatable)"),
        ))
        .arg(
            flag("recorded-seconds", RECORDED_SECONDS_HELP).value_parser(|s: &str| {
                s.parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or("expected a finite number")
            }),
        )
        .arg(flag("thread-id", DICTATION_THREAD_HELP))
        .run(|ctx| {
            let c = new_client(ctx)?;
            let secs = if ctx.changed("recorded-seconds") {
                ctx.value::<f64>("recorded-seconds").to_string()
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
    command("dictation", "Transcribe voice dictation")
        .arg(config_flag())
        .subcommand(t)
}

fn case_ingestions_cmd() -> Command {
    let create = command(
        "create <manifest-path>",
        "Create a case ingestion from a JSONL manifest",
    )
    .arg(flag(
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
    let get = get_cmd("case-ingestions", "case ingestion").about("Get a case ingestion by ID");
    let errors = paging_flags(
        command("errors <id>", "List failed entries for a case ingestion").run(|ctx| {
            let c = new_client(ctx)?;
            let q = paged_query(ctx);
            let path = format!("case-ingestions/{}/errors", path_escape(&ctx.args[0]));
            print_result(&list_or_all(&c, &path, &q, ctx.value::<bool>("all"))?)
        }),
        "maximum number of failed entries to return",
    );
    command("case-ingestions", "Import cases from JSONL manifests")
        .arg(config_flag())
        .subcommand(create)
        .subcommand(get)
        .subcommand(errors)
}

pub const PIN_HELP: &str = "Pin an object for the API key user. Type is CASE, DATABASE, FILE, NOTE, PROCEDURE, SKILL, SPACE, TOOL, or USER (use USER for agents). New pins go last; pinning again returns the pin and keeps its position. Returns 404 when the user cannot read the object and 409 at the limit of 50 pins.";
pub const UNPIN_HELP: &str = "Unpin an object for the API key user by the object's ID. The object is not deleted. Removing a pin that does not exist also succeeds.";
pub const PINS_LIST_HELP: &str = "List the API key user's pinned items in their order, without pagination (at most 50). Omits deleted objects, objects the user can no longer read, and pins without a public resource, such as Surfaces and Odin chats.";
const PINS: &str = "users/me/pinned-items";

pub fn set_pin(c: &Client, kind: &str, id: &str, pin: bool) -> Result<Vec<u8>, Error> {
    if pin {
        let body = serde_json::to_vec(&json!({"type": kind.to_uppercase(), "id": id}))?;
        c.create(PINS, &body, &[])
    } else {
        c.delete(PINS, id, &[])?;
        Ok(serde_json::to_vec(&json!({"id": id, "pinned": false}))?)
    }
}

fn users_cmd() -> Command {
    let pins = command("pinned-items", "Manage the API key user's pinned items")
        .subcommand(
            command("list", "List your pinned items")
                .long_about(PINS_LIST_HELP)
                .run(|ctx| {
                    let c = new_client(ctx)?;
                    print_result(&c.list(PINS, None)?)
                }),
        )
        .subcommand(
            command("add <type> <id>", "Pin an object")
                .long_about(PIN_HELP)
                .run(|ctx| {
                    let c = new_client(ctx)?;
                    print_result(&set_pin(&c, &ctx.args[0], &ctx.args[1], true)?)
                }),
        )
        .subcommand(
            command("remove <object-id>", "Unpin an object")
                .long_about(UNPIN_HELP)
                .run(|ctx| {
                    let c = new_client(ctx)?;
                    print_result(&set_pin(&c, "", &ctx.args[0], false)?)
                }),
        );
    resource_cmd(&api_resource("users"))
        .subcommand(command("me", "Show the authenticated user").run(|ctx| {
            let c = new_client(ctx)?;
            print_result(&c.get("users", "me")?)
        }))
        .subcommand(pins)
}

pub const QUALITY_METRICS_HELP: &str = "Read stage quality for a scope. Scope type is space, procedure, or procedure_stage (source stages; space managers and owners only), or case or stage (runtime stages). Counts include completed pass/fail attempts and retries; pass_rate is a fraction, or null without evaluated attempts. Decimals are JSON strings. Bounds filter completion time, not start time; omitted bounds mean all time up to now. Returns 400 for an invalid range and 404 for an unknown or inaccessible scope.";
pub const QUALITY_BOUNDS: [(&str, &str); 3] = [
    (
        "completed_at_from",
        "inclusive completion time with timezone offset, such as 2026-12-01T00:00:00Z",
    ),
    (
        "completed_at_to",
        "exclusive completion time with timezone offset",
    ),
    (
        "as_of",
        "inclusive observation cutoff with timezone offset; defaults to now",
    ),
];

pub fn quality_metrics(
    c: &Client,
    scope_type: &str,
    scope_id: &str,
    q: &Query,
) -> Result<Vec<u8>, Error> {
    let path = format!(
        "quality-metrics/{}/{}",
        path_escape(scope_type),
        path_escape(scope_id)
    );
    c.list(&path, Some(q))
}

fn quality_metrics_cmd() -> Command {
    let mut get = command(
        "get <scope-type> <scope-id>",
        "Get quality metrics for a space, procedure, procedure stage, case, or stage",
    )
    .long_about(QUALITY_METRICS_HELP)
    .run(|ctx| {
        let mut q = Query::default();
        for (name, _) in QUALITY_BOUNDS {
            let v = ctx.str(&name.replace('_', "-"));
            if !v.is_empty() {
                q.set(name, v);
            }
        }
        let c = new_client(ctx)?;
        print_result(&quality_metrics(&c, &ctx.args[0], &ctx.args[1], &q)?)
    });
    for (name, help) in QUALITY_BOUNDS {
        get = get.arg(flag(&name.replace('_', "-"), help));
    }
    command("quality-metrics", "Read stage quality metrics")
        .arg(config_flag())
        .subcommand(get)
}

pub fn thread_message_body_json(text: &str, file_ids: &[String]) -> Vec<u8> {
    let mut body = json!({"text":text});
    if !file_ids.is_empty() {
        body["file_ids"] = json!(file_ids);
    }
    body.to_string().into_bytes()
}

fn threads_cmd() -> Command {
    let get = get_cmd("threads", "thread");
    let events = command("events <id>", "List a thread's events")
        .arg(integer("limit", "maximum number of events to return"))
        .arg(flag("cursor", CURSOR_HELP))
        .arg(flag("direction", "sort direction: asc or desc"))
        .arg(boolean("all", ALL_HELP))
        .run(|ctx| {
            let c = new_client(ctx)?;
            let mut q = paged_query(ctx);
            let d = ctx.str("direction");
            if !d.is_empty() {
                q.set("direction", d);
            }
            let path = format!("threads/{}/events", path_escape(&ctx.args[0]));
            print_result(&list_or_all(&c, &path, &q, ctx.value::<bool>("all"))?)
        });
    let create = body_flags(
        command("create <thread-id>", "Create a message in a thread")
            .arg(flag(
                "text",
                "message text (equivalent to --data '{\"text\":...}')",
            ))
            .arg(list_flag(
                "file-ids",
                "File IDs to attach to the created thread event (repeatable)",
            ))
            .arg(flag("idempotency-key", IDEMPOTENCY_HELP))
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
    command("threads", "Inspect threads")
        .arg(config_flag())
        .subcommand(get)
        .subcommand(events)
        .subcommand(command("messages", "Manage thread messages").subcommand(create))
}

fn invocations_cmd() -> Command {
    let steps = paging_flags(
        command("steps <id>", "List recorded steps for an invocation")
            .long_about("List recorded steps in creation-time and ID order. Raw tool inputs and\noutputs may contain sensitive data. Thinking and reasoning content is withheld.\nFinal responses remain in thread messages; steps are not individual LLM turns.\nToken counts can arrive late or be null. Cache counts are included in input tokens.\nStep counts are allocated shares and may not sum to invocation totals. Costs are not exposed.")
            .run(|ctx| {
                let c = new_client(ctx)?;
                let q = paged_query(ctx);
                let path = format!("invocations/{}/steps", path_escape(&ctx.args[0]));
                print_result(&list_or_all(&c, &path, &q, ctx.value::<bool>("all"))?)
            }),
        "maximum number of steps to return",
    );
    command(
        "invocations",
        "Inspect agent executions discovered through thread events",
    )
    .arg(config_flag())
    .subcommand(get_cmd("invocations", "invocation"))
    .subcommand(steps)
}

fn org_slug_from_user(user: &Value) -> Result<&str, Error> {
    user["organization"]["slug"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::msg("no organization in /users/me response"))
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
    let tty = std::io::stdin().is_terminal();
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

fn auth_cmd() -> Command {
    let login = command("login [instance]", "Store an API key for an instance")
        .long_about("Store an API key for an instance.\n\nDefaults to app.interloom.com. To target another instance, pass it as an\nargument or via --config-name: a short name (dev), a host (dev.interloom.com),\nor a local address (localhost:8080, always http).\n\nEach config is identified by host and organization, so the same host can\nhold several organizations side by side (e.g. app-acme, app-beta).\n\nThe API key is never read from a flag: pipe it via stdin, set INTERLOOM_API_KEY,\nor paste it when prompted. When prompting, the instance's personal-tokens page\nis opened in your browser so you can create a key; pass --organization-slug to\nopen that organization's page (/<slug>/personal-tokens).")
        .arg(flag("organization-slug", "organization slug used to scope the token-creation page opened in the browser"))
        .run(|ctx| {
            let input = if let Some(a) = ctx.args.first() {
                a.clone()
            } else if !ctx.str("config-name").is_empty() {
                ctx.str("config-name")
            } else {
                "app.interloom.com".into()
            };
            let (host, base) = config::normalize(&input)?;
            let key = read_api_key(&base, &ctx.str("organization-slug"))?;
            let c = Client::new(&base, &key)?;
            let user = match c.get("users", "me") {
                Ok(u) => u,
                Err(Error::Api {status:401 | 403, ..}) => return Err(Error::msg(format!("authentication failed for {base}: invalid API key"))),
                Err(e @ Error::Api { .. }) => return Err(e),
                Err(e) => return Err(Error::msg(format!("could not reach {base}: {e}"))),
            };
            let user = serde_json::from_slice(&user)?;
            let org = org_slug_from_user(&user)?;
            let name = config::name(&host, org);
            config::save_config(&name, &config::Config { api_key: key, base_url: base.clone(), organization_slug: org.into() })?;
            config::set_current_config_name(&name)?;
            eprintln!("Logged in to {base} as organization {org:?} (config {name:?}) and set as current.");
            print_json(&json!({"config_name":name,"base_url":base,"organization_slug":org,"status":"authenticated"}))
        });
    let status = command(
        "status",
        "Verify the current credentials and show the authenticated user",
    )
    .run(|ctx| {
        let r = config::resolve(&ctx.str("config-name"), &ctx.str("base-url"))?;
        let c = Client::new(&r.base_url, &r.api_key)?;
        let user: Value = serde_json::from_slice(&c.get("users", "me")?)?;
        if !r.config_name.is_empty()
            && let Ok(mut cfg) = config::load_config(&r.config_name)
            && cfg.organization_slug.is_empty()
            && let Ok(slug) = org_slug_from_user(&user)
        {
            cfg.organization_slug = slug.into();
            let _ = config::save_config(&r.config_name, &cfg);
        }
        print_json(
            &json!({"config_name":r.config_name,"base_url":r.base_url,"status":"ok","user":user}),
        )
    });
    command("auth", "Manage authentication")
        .arg(config_flag())
        .subcommand(login)
        .subcommand(status)
}

fn config_summary(key: &str, name: &str, cfg: &config::Config) -> Value {
    let mut item = json!({(key):name, "base_url":cfg.base_url});
    if !cfg.organization_slug.is_empty() {
        item["organization_slug"] = json!(cfg.organization_slug);
    }
    item
}

fn config_cmd() -> Command {
    let list = command("list", "List saved configs").run(|_| {
        let names = config::list_configs()?;
        let current = config::current_config_name();
        let configs: Vec<_> = names
            .iter()
            .map(|name| {
                let cfg = config::load_config(name).unwrap_or_default();
                let mut item = config_summary("name", name, &cfg);
                item["current"] = Value::Bool(name == &current);
                item
            })
            .collect();
        print_json(&json!({"current":current, "configs":configs}))
    });
    let use_ = command("use <config>", "Set the current config (no API key needed)").run(|ctx| {
        let name = &ctx.args[0];
        let cfg = config::load_config(name).map_err(|_| {
            Error::msg(format!(
                "config {name:?} not found: run `interloom auth login {name}`"
            ))
        })?;
        config::set_current_config_name(name)?;
        let mut item = config_summary("config", name, &cfg);
        item["status"] = json!("current");
        print_json(&item)
    });
    let current = command("current", "Print the current config").run(|_| {
        let name = config::current_config_name();
        if name.is_empty() {
            return Err(Error::msg(
                "no current config: run `interloom auth login` or `interloom config use <config>`",
            ));
        }
        print_json(&config_summary(
            "config",
            &name,
            &config::load_config(&name)?,
        ))
    });
    let delete = command(
        "delete <config>",
        "Remove a saved config (does not revoke the API key)",
    )
    .run(|ctx| {
        let name = &ctx.args[0];
        config::delete_config(name)?;
        print_json(&json!({"config":name,"status":"deleted"}))
    });
    command("config", "Manage saved configs")
        .subcommand(list)
        .subcommand(use_)
        .subcommand(current)
        .subcommand(delete)
}

pub fn tui_cmd() -> Command {
    const NOTICE: &str = "The TUI was removed. To use it, install version 0.34.0 with this command: npm install -g @interloom/cli@0.34.0";
    command("tui", NOTICE)
        .hide(true)
        .arg(flag("config-name", "name of the config to use").short('c'))
        .run(|_| Err(Error::msg(NOTICE)))
}

fn version_cmd() -> Command {
    command("version", "Print the CLI version").run(|_| print_json(&json!({"version":version()})))
}

pub fn root_for_first_arg(first: Option<&str>) -> Command {
    type CommandBuilder = (&'static str, fn() -> Command);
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
        ("quality-metrics", quality_metrics_cmd),
        ("skills", || resource_cmd(&api_resource("skills"))),
        ("agents", agents_cmd),
        ("activity", || {
            resource_cmd(&api_resource("activity")).long_about("List the conversations relevant to the API key owner, latest activity first: cases they follow, were mentioned in, or got an agent request in, and their Odin chats. Listing does not mark anything as viewed. New activity moves a conversation to the first page.")
        }),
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
        ("version", version_cmd),
    ];
    let root = command("interloom", "Interloom CLI — manage spaces, cases, notes, files and more")
        .bin_name("interloom")
        .args_override_self(true)
        .long_about("interloom is an agent-first command line interface for the Interloom REST API.\nOutput is JSON by default; errors are a JSON envelope on stderr with stable exit codes.")
        .arg(flag("base-url", "override the API base URL").global(true))
        .arg(flag("output", "output format: json").short('o').default_value("json").global(true));
    if let Some((_, build)) = COMMANDS.iter().find(|(name, _)| Some(*name) == first) {
        return root.subcommand(build());
    }
    root.subcommands(COMMANDS.iter().map(|(_, build)| build()))
        .subcommand(crate::cli::completion_cmd())
}
