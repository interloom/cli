//! Interloom tools for the official MCP SDK's stdio and Streamable HTTP servers.

use crate::cli::{Args, Cmd, Ctx, Flag, Kind};
use crate::client::Client;
use crate::commands::{
    self as cmds, Resource, api_resources, apply_list_defaults, deleted_body, encode_sorted_map,
};
use crate::error::Error;
use crate::goutil::{Query, format_go_float, path_escape};
use crate::json::{self, write_str};
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
        Tool as ToolDefinition,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::{Value, json};
use std::sync::Arc;

const INSTRUCTIONS: &str = "Use these tools to manage Interloom resources. Results are JSON returned from the Interloom API. The server uses the local CLI config for API authentication and never exposes the API token.";
const CURSOR_HELP: &str = "pagination cursor from a previous next_cursor";

// ---------------------------------------------------------------- schemas
type Props = JsonObject;

fn typed(t: &str, d: &str) -> Value {
    json!({"type": t, "description": d})
}
fn string_s(d: &str) -> Value {
    typed("string", d)
}
fn integer_s(d: &str) -> Value {
    typed("integer", d)
}
fn all_s() -> Value {
    typed(
        "boolean",
        "fetch all pages and aggregate into a single list",
    )
}
fn array_s(d: &str) -> Value {
    json!({"type":"array", "items":{"type":"string"}, "description":d})
}
fn data_s(d: &str) -> Value {
    json!({"type":"object", "description":d, "additionalProperties":true})
}
fn object_s(props: Vec<(String, Value)>, required: &[&str]) -> Props {
    let mut schema = JsonObject::new();
    schema.insert("type".into(), "object".into());
    schema.insert(
        "properties".into(),
        Value::Object(props.into_iter().collect()),
    );
    if !required.is_empty() {
        set_required(&mut schema, required);
    }
    schema
}
fn set_prop(schema: &mut Props, k: &str, v: Value) {
    schema["properties"][k] = v;
}
fn set_required(schema: &mut Props, req: &[&str]) {
    schema.insert("required".into(), json!(req));
}
fn p(k: &str, v: Value) -> (String, Value) {
    (k.into(), v)
}

fn list_schema(r: &Resource) -> Props {
    let mut props = Vec::new();
    if !r.no_paging {
        props.push(p("limit", integer_s("maximum number of items to return")));
        props.push(p("cursor", string_s(CURSOR_HELP)));
        props.push(p("all", all_s()));
    }
    for f in &r.filters {
        props.push(p(
            f.name,
            if f.multi {
                array_s(f.usage)
            } else {
                string_s(f.usage)
            },
        ));
    }
    object_s(props, &[])
}

fn body_schema(r: &Resource, create: bool) -> Props {
    let mut props = vec![p(
        "data",
        data_s("raw JSON request body; use this instead of typed field arguments"),
    )];
    if (create && r.idempotent_create) || (!create && r.idempotent_update) {
        props.push(p("idempotency_key", string_s(cmds::IDEMPOTENCY_HELP)));
    }
    for f in r.fields_for(create) {
        let mut d = f.usage.to_string();
        if create && f.required {
            d.push_str(" (required unless data is provided)");
        }
        let s = if f.multi {
            array_s(&d)
        } else if f.boolean {
            typed("boolean", &d)
        } else {
            string_s(&d)
        };
        props.push(p(f.name, s));
    }
    object_s(props, &[])
}

// ---------------------------------------------------------------- tool arguments

type R<T> = Result<T, Error>;
struct ToolArgs(JsonObject);

impl ToolArgs {
    fn present(&self, name: &str) -> Option<&Value> {
        self.0
            .get(name)
            .or_else(|| self.0.get(&name.replace('_', "-")))
            .filter(|v| !v.is_null())
    }
    fn has(&self, name: &str) -> bool {
        self.present(name).is_some()
    }
    fn string(&self, name: &str) -> R<Option<String>> {
        self.present(name)
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .ok_or_else(|| Error::msg(format!("{name} must be a string")))
            })
            .transpose()
    }
    fn required_string(&self, name: &str) -> R<String> {
        self.string(name)?.filter(|v| !v.is_empty()).ok_or_else(|| {
            Error::msg(format!(
                "missing required argument {}",
                json::go_quote(name.as_bytes())
            ))
        })
    }
    fn int(&self, name: &str) -> R<Option<i64>> {
        self.present(name)
            .map(|v| {
                v.as_i64()
                    .ok_or_else(|| Error::msg(format!("{name} must be an integer")))
            })
            .transpose()
    }
    fn bool_arg(&self, name: &str, what: &str) -> R<Option<bool>> {
        self.present(name)
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| Error::msg(format!("{what} must be a boolean")))
            })
            .transpose()
    }
    fn all(&self) -> R<bool> {
        Ok(self.bool_arg("all", "all")?.unwrap_or(false))
    }
    fn string_slice(&self, name: &str) -> R<Option<Vec<String>>> {
        let err = || Error::msg(format!("{name} must be an array of strings"));
        match self.present(name) {
            None => Ok(None),
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| match v {
                    Value::Null => Ok(String::new()),
                    Value::String(s) => Ok(s.clone()),
                    _ => Err(err()),
                })
                .collect::<R<Vec<_>>>()
                .map(Some),
            Some(Value::String(s)) => Ok(Some(
                s.split(',')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(String::from)
                    .collect(),
            )),
            _ => Err(err()),
        }
    }
    fn object(&self) -> R<Option<Vec<u8>>> {
        match self.present("data") {
            None => Ok(None),
            Some(v @ Value::Object(_)) => Ok(Some(v.to_string().into_bytes())),
            _ => Err(Error::msg("data must be a JSON object")),
        }
    }
}

fn body_from_args(args: &ToolArgs, r: &Resource, create: bool) -> R<Vec<u8>> {
    let data = args.object()?;
    let fields = r.fields_for(create);
    let has_fields = fields.iter().any(|f| args.has(f.name));
    if data.is_some() && has_fields {
        return Err(Error::msg("pass either data or typed fields, not both"));
    }
    if let Some(d) = data {
        return Ok(d);
    }
    if !has_fields {
        return Err(Error::msg(
            "no request body: pass data or one or more field arguments",
        ));
    }
    if create {
        let missing: Vec<&str> = fields
            .iter()
            .filter(|f| f.required && !args.has(f.name))
            .map(|f| f.name)
            .collect();
        if !missing.is_empty() {
            return Err(Error::msg(format!(
                "missing required argument(s): {}",
                missing.join(", ")
            )));
        }
    }
    let mut out = Vec::new();
    for f in fields {
        if !args.has(f.name) {
            continue;
        }
        let mut v = Vec::new();
        if f.boolean {
            let b = args.bool_arg(f.name, f.name)?.unwrap_or(false);
            v.extend_from_slice(if b { b"true" } else { b"false" });
        } else if f.multi {
            let vals = args.string_slice(f.name)?.unwrap_or_default();
            let o = json::Obj::new().strs("x", Some(&vals)).finish();
            v = o[5..o.len() - 1].to_vec();
        } else {
            write_str(
                &mut v,
                args.string(f.name)?.unwrap_or_default().as_bytes(),
                true,
            );
        }
        out.push((f.name.to_string(), v));
    }
    Ok(encode_sorted_map(out))
}

fn list_query_from_args(args: &ToolArgs, r: &Resource) -> R<Query> {
    let mut q = Query::new();
    if !r.no_paging {
        add_int(&mut q, args, "limit")?;
        add_str(&mut q, args, "cursor")?;
    }
    for f in &r.filters {
        if !f.multi {
            add_str(&mut q, args, f.name)?;
        } else if let Some(vals) = args.string_slice(f.name)? {
            for v in vals.into_iter().filter(|v| !v.is_empty()) {
                q.add(f.name, v);
            }
        }
    }
    apply_list_defaults(r.name, &mut q);
    Ok(q)
}

fn add_int(q: &mut Query, args: &ToolArgs, name: &str) -> R<()> {
    if let Some(v) = args.int(name)? {
        q.set(name, v.to_string());
    }
    Ok(())
}

fn add_str(q: &mut Query, args: &ToolArgs, name: &str) -> R<()> {
    if let Some(v) = args.string(name)?.filter(|v| !v.is_empty()) {
        q.set(name, v);
    }
    Ok(())
}

fn idem(args: &ToolArgs, enabled: bool) -> R<Vec<(&'static str, String)>> {
    if !enabled {
        return Ok(Vec::new());
    }
    Ok(args
        .string("idempotency_key")?
        .map(|k| vec![(cmds::HEADER_IDEMPOTENCY, k)])
        .unwrap_or_default())
}

fn hv<'a>(h: &'a [(&'static str, String)]) -> Vec<(&'a str, &'a str)> {
    h.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

fn list_or_all(c: &Client, path: &str, q: &Query, all: bool) -> R<Vec<u8>> {
    if all {
        c.list_all(path, Some(q))
    } else {
        c.list(path, Some(q))
    }
}

// ---------------------------------------------------------------- tools

type Handler = Box<dyn Fn(&Client, &ToolArgs) -> R<Vec<u8>> + Send + Sync>;

struct Tool {
    definition: ToolDefinition,
    handler: Handler,
}

fn tool(
    name: impl Into<String>,
    desc: impl Into<String>,
    schema: Props,
    h: impl Fn(&Client, &ToolArgs) -> R<Vec<u8>> + Send + Sync + 'static,
) -> Tool {
    Tool {
        definition: ToolDefinition::new(name.into(), desc.into(), schema),
        handler: Box::new(h),
    }
}

fn id_schema(desc: &str) -> Props {
    object_s(vec![p("id", string_s(desc))], &["id"])
}

fn create_handler(r: Resource) -> impl Fn(&Client, &ToolArgs) -> R<Vec<u8>> {
    move |c, a| {
        let body = body_from_args(a, &r, true)?;
        let h = idem(a, r.idempotent_create)?;
        c.create(r.name, &body, &hv(&h))
    }
}

fn delete_handler(name: &'static str) -> impl Fn(&Client, &ToolArgs) -> R<Vec<u8>> {
    move |c, a| {
        let id = a.required_string("id")?;
        let raw = c.delete(name, &id, &[])?;
        Ok(if raw.trim_ascii().is_empty() {
            deleted_body(&id)
        } else {
            raw
        })
    }
}

fn paged_tool(
    name: &str,
    desc: &str,
    id_key: &'static str,
    id_desc: &str,
    limit_desc: &str,
    path: impl Fn(&str) -> String + Send + Sync + 'static,
) -> Tool {
    let schema = object_s(
        vec![
            p(id_key, string_s(id_desc)),
            p("limit", integer_s(limit_desc)),
            p("cursor", string_s(CURSOR_HELP)),
            p("all", all_s()),
        ],
        &[id_key],
    );
    tool(name, desc, schema, move |c, a| {
        let id = a.required_string(id_key)?;
        let q = list_query_from_args(a, &Resource::default())?;
        let all = a.all()?;
        list_or_all(c, &path(&path_escape(&id)), &q, all)
    })
}

fn get_sub_tool(
    name: &str,
    desc: &str,
    id_key: &'static str,
    id_desc: &str,
    path: impl Fn(&str) -> String + Send + Sync + 'static,
) -> Tool {
    tool(
        name,
        desc,
        object_s(vec![p(id_key, string_s(id_desc))], &[id_key]),
        move |c, a| {
            let id = a.required_string(id_key)?;
            c.list(&path(&path_escape(&id)), None)
        },
    )
}

fn tools() -> Vec<Tool> {
    let mut t: Vec<Tool> = Vec::new();
    for r in api_resources() {
        let rr = r.clone();
        t.push(tool(
            format!("{}_list", r.name),
            format!("List {}", r.name),
            list_schema(&r),
            move |c, a| {
                let q = list_query_from_args(a, &rr)?;
                let all = if rr.no_paging { false } else { a.all()? };
                list_or_all(c, rr.name, &q, all)
            },
        ));
        let name = r.name;
        if !r.no_get {
            t.push(tool(
                format!("{name}_get"),
                format!("Get a single {} by ID", r.singular),
                id_schema("resource ID"),
                move |c, a| c.get(name, &a.required_string("id")?),
            ));
        }
        if r.has_relationships {
            t.push(paged_tool(
                &format!("{name}_relationships"),
                &format!("List a {}'s relationships", r.singular),
                "id",
                &format!("{} ID", r.singular),
                "maximum number of relationships to return",
                move |id| format!("{name}/{id}/relationships"),
            ));
        }
        if r.read_only {
            continue;
        }
        if !r.no_create {
            t.push(tool(
                format!("{name}_create"),
                format!("Create a {}", r.singular),
                body_schema(&r, true),
                create_handler(r.clone()),
            ));
        }
        if !r.no_update {
            let mut schema = body_schema(&r, false);
            set_prop(&mut schema, "id", string_s("resource ID"));
            set_required(&mut schema, &["id"]);
            let rr = r.clone();
            t.push(tool(
                format!("{name}_update"),
                format!("Update a {} by ID", r.singular),
                schema,
                move |c, a| {
                    let id = a.required_string("id")?;
                    let body = body_from_args(a, &rr, false)?;
                    let h = idem(a, rr.idempotent_update)?;
                    c.update(rr.name, &id, &body, &hv(&h))
                },
            ));
        }
        if !r.no_delete {
            t.push(tool(
                format!("{name}_delete"),
                format!("Delete a {} by ID", r.singular),
                id_schema("resource ID"),
                delete_handler(name),
            ));
        }
    }

    t.push(get_sub_tool(
        "agents_tools_list",
        "List an Agent's assigned tools",
        "agent_id",
        "agent ID",
        |id| format!("agents/{id}/tools"),
    ));
    t.push(tool(
        "agents_tools_replace",
        "Replace an Agent's assigned tools",
        object_s(
            vec![
                p("agent_id", string_s("agent ID")),
                p("tool_ids", array_s("Tool IDs to assign")),
            ],
            &["agent_id", "tool_ids"],
        ),
        |c, a| {
            let id = a.required_string("agent_id")?;
            let ids = a.string_slice("tool_ids")?;
            let body = json::Obj::new().strs("tool_ids", ids.as_deref()).finish();
            c.replace(&format!("agents/{}/tools", path_escape(&id)), &body, &[])
        },
    ));
    t.push(tool(
        "users_me",
        "Show the authenticated user",
        object_s(Vec::new(), &[]),
        |c, _| c.get("users", "me"),
    ));
    t.push(tool(
        "threads_get",
        "Get a single thread by ID",
        id_schema("thread ID"),
        |c, a| c.get("threads", &a.required_string("id")?),
    ));
    t.push(tool(
        "threads_events",
        "List a thread's events",
        object_s(
            vec![
                p("id", string_s("thread ID")),
                p("limit", integer_s("maximum number of events to return")),
                p("cursor", string_s(CURSOR_HELP)),
                p("direction", string_s("sort direction: asc or desc")),
                p("all", all_s()),
            ],
            &["id"],
        ),
        |c, a| {
            let id = a.required_string("id")?;
            let mut q = Query::new();
            add_int(&mut q, a, "limit")?;
            add_str(&mut q, a, "cursor")?;
            add_str(&mut q, a, "direction")?;
            let all = a.all()?;
            list_or_all(c, &format!("threads/{}/events", path_escape(&id)), &q, all)
        },
    ));
    t.push(tool(
        "threads_messages_create",
        "Create a message in a thread",
        object_s(
            vec![
                p("thread_id", string_s("thread ID")),
                p("text", string_s("message text")),
                p(
                    "file_ids",
                    array_s("File IDs to attach to the created thread event"),
                ),
                p("data", data_s("raw JSON request body")),
                p("idempotency_key", string_s(cmds::IDEMPOTENCY_HELP)),
            ],
            &["thread_id"],
        ),
        |c, a| {
            let id = a.required_string("thread_id")?;
            let text = a.string("text")?;
            let files = a.string_slice("file_ids")?;
            let data = a.object()?;
            let body = match (data, &text, &files) {
                (Some(_), t, f) if t.is_some() || f.is_some() => {
                    return Err(Error::msg("pass either typed fields or data, not both"));
                }
                (Some(d), _, _) => d,
                (None, None, Some(_)) => {
                    return Err(Error::msg("missing required argument \"text\""));
                }
                (None, Some(t), f) => {
                    cmds::thread_message_body_json(t, f.as_deref().unwrap_or(&[]))
                }
                (None, None, None) => {
                    return Err(Error::msg("missing message body: pass text or data"));
                }
            };
            let h = idem(a, true)?;
            c.create(
                &format!("threads/{}/messages", path_escape(&id)),
                &body,
                &hv(&h),
            )
        },
    ));
    t.push(tool(
        "files_upload",
        "Upload a file, optionally attached to a Space or Case",
        object_s(
            vec![
                p("path", string_s("path to the local file to upload")),
                p("space_id", string_s("attach the file to a Space")),
                p("case_id", string_s("attach the file to a Case")),
            ],
            &["path"],
        ),
        |c, a| {
            let path = a.required_string("path")?;
            let s = a.string("space_id")?.unwrap_or_default();
            let k = a.string("case_id")?.unwrap_or_default();
            c.upload_file("files", "file", &path, &[("space_id", &s), ("case_id", &k)])
        },
    ));
    t.push(tool(
        "files_download",
        "Download a file's bytes to a local output path",
        object_s(
            vec![
                p("id", string_s("file ID")),
                p("out", string_s("local path to write the downloaded bytes")),
            ],
            &["id", "out"],
        ),
        |c, a| {
            let id = a.required_string("id")?;
            let out = a.required_string("out")?;
            let raw = c.get("files", &id)?;
            let url = cmds::download_url(&raw, &id)?;
            let mut f = cmds::create_out_file(&out)?;
            c.fetch_to(&url, &mut f)?;
            Ok(json::Obj::new()
                .str("id", &id)
                .str("path", &out)
                .str("status", "downloaded")
                .finish())
        },
    ));
    t.push(tool(
        "case_ingestions_create",
        "Create a case ingestion from a local JSONL manifest path",
        object_s(
            vec![
                p(
                    "space_id",
                    string_s("target Space ID for imported root cases"),
                ),
                p(
                    "manifest",
                    string_s("path to the local JSONL manifest file"),
                ),
            ],
            &["space_id", "manifest"],
        ),
        |c, a| {
            let s = a.required_string("space_id")?;
            let m = a.required_string("manifest")?;
            c.upload_file("case-ingestions", "manifest", &m, &[("space_id", &s)])
        },
    ));
    t.push(tool(
        "case_ingestions_get",
        "Get a case ingestion by ID",
        id_schema("case ingestion ID"),
        |c, a| c.get("case-ingestions", &a.required_string("id")?),
    ));
    t.push(paged_tool(
        "case_ingestions_errors",
        "List failed entries for a case ingestion",
        "id",
        "case ingestion ID",
        "maximum number of failed entries to return",
        |id| format!("case-ingestions/{id}/errors"),
    ));
    t.push(tool(
        "databases_get",
        "Describe a database by ID without loading rows",
        object_s(
            vec![p("database_id", string_s("database ID"))],
            &["database_id"],
        ),
        |c, a| c.get("databases", &a.required_string("database_id")?),
    ));
    for (name, desc, schema, action) in [
        (
            "databases_query",
            "Query a bounded page of database rows",
            "QueryDatabaseRequest",
            "query",
        ),
        (
            "databases_aggregate",
            "Calculate aggregate values for database rows",
            "AggregateDatabaseRequest",
            "aggregate",
        ),
    ] {
        t.push(tool(
            name,
            desc,
            object_s(
                vec![
                    p("database_id", string_s("database ID")),
                    p("data", data_s(&format!("{schema} JSON body"))),
                ],
                &["database_id", "data"],
            ),
            move |c, a| {
                let id = a.required_string("database_id")?;
                let body = a
                    .object()?
                    .ok_or_else(|| Error::msg("missing required argument \"data\""))?;
                c.create(
                    &format!("databases/{}/{action}", path_escape(&id)),
                    &body,
                    &[],
                )
            },
        ));
    }
    let exp = Resource {
        name: "expectations",
        ..Default::default()
    };
    t.push(tool(
        "expectations_set",
        cmds::set_expectations_help(),
        object_s(
            vec![p(
                "data",
                data_s("complete definition: target, checks, optional mode and is_gating"),
            )],
            &["data"],
        ),
        create_handler(exp),
    ));
    t.push(tool(
        "expectations_delete",
        cmds::delete_expectations_help(),
        id_schema("root suite ID, not the target ID"),
        delete_handler("expectations"),
    ));
    for name in ["cases", "procedures", "stages", "procedure-stages"] {
        t.push(tool(
            format!("{}_expectations", name.replace('-', "_")),
            cmds::expectations_help(),
            id_schema("target resource ID"),
            move |c, a| {
                let id = a.required_string("id")?;
                c.list(&format!("{name}/{}/expectations", path_escape(&id)), None)
            },
        ));
    }
    for action in ["equip", "remove"] {
        t.push(tool(
            format!("agents_skills_{action}"),
            cmds::SKILL_ASSIGNMENT_HELP,
            object_s(
                vec![
                    p("agent_id", string_s("agent ID")),
                    p("skill_id", string_s("skill ID")),
                    p("idempotency_key", string_s(cmds::IDEMPOTENCY_HELP)),
                ],
                &["agent_id", "skill_id"],
            ),
            move |c, a| {
                let agent = a.required_string("agent_id")?;
                let skill = a.required_string("skill_id")?;
                let h = idem(a, true)?;
                cmds::set_agent_skill(c, &agent, &skill, action == "equip", &hv(&h))
            },
        ));
    }
    for action in ["get", "configure", "disable"] {
        let mut props = vec![p("space_id", string_s("space ID"))];
        let mut req = vec!["space_id"];
        if action == "configure" {
            props.push(p("data", data_s("JSON body with required local_part (string or null) and previous_alias_inbound (retain or disable)")));
            req.push("data");
        }
        if action == "disable" {
            props.push(p(
                "local_part",
                string_s("alias to disable; its name remains reserved"),
            ));
            req.push("local_part");
        }
        if action != "get" {
            props.push(p("idempotency_key", string_s(cmds::IDEMPOTENCY_HELP)));
        }
        t.push(tool(
            format!("spaces_email_addresses_{action}"),
            format!("{action} a Space's email addresses; configure explicitly retains or disables the previous alias's inbound routing"),
            object_s(props, &req),
            move |c, a| {
                let space = a.required_string("space_id")?;
                let mut body = Vec::new();
                let mut local = String::new();
                match action {
                    "configure" => body = body_from_args(a, &Resource::default(), false)?,
                    "disable" => local = a.required_string("local_part")?,
                    _ => {}
                }
                let key = a.string("idempotency_key")?;
                let h: Vec<(&'static str, String)> = key.map(|k| vec![(cmds::HEADER_IDEMPOTENCY, k)]).unwrap_or_default();
                cmds::space_email_request(c, action, &space, &local, &body, &hv(&h))
            },
        ));
    }
    t.push(get_sub_tool(
        "cases_stages",
        "List all stages of a case in order, without pagination",
        "case_id",
        "case ID",
        |id| format!("cases/{id}/stages"),
    ));
    for action in ["answer", "dismiss"] {
        let (help, schema) = if action == "answer" {
            let mut s = body_schema(&cmds::agent_request_answer_body(), true);
            set_prop(&mut s, "id", string_s("agent request ID"));
            set_required(&mut s, &["id"]);
            (cmds::ANSWER_AGENT_REQUEST_HELP, s)
        } else {
            (
                cmds::DISMISS_AGENT_REQUEST_HELP,
                id_schema("agent request ID"),
            )
        };
        t.push(tool(
            format!("agent-requests_{action}"),
            help,
            schema,
            move |c, a| {
                let id = a.required_string("id")?;
                let body = if action == "answer" {
                    body_from_args(a, &cmds::agent_request_answer_body(), true)?
                } else {
                    Vec::new()
                };
                c.create(
                    &format!("agent-requests/{}/{action}", path_escape(&id)),
                    &body,
                    &[],
                )
            },
        ));
    }
    t.push(tool(
        "dictation_transcribe",
        cmds::TRANSCRIBE_HELP,
        object_s(
            vec![
                p(
                    "audio",
                    string_s("path to the local audio file, such as /tmp/clip.m4a"),
                ),
                p("content_type", string_s(cmds::CONTENT_TYPE_HELP)),
                p("languages", array_s(cmds::LANGUAGES_HELP)),
                p(
                    "recorded_seconds",
                    typed("number", cmds::RECORDED_SECONDS_HELP),
                ),
                p("thread_id", string_s(cmds::DICTATION_THREAD_HELP)),
            ],
            &["audio"],
        ),
        |c, a| {
            let path = a.required_string("audio")?;
            let ct = a.string("content_type")?.unwrap_or_default();
            let langs = a.string_slice("languages")?.unwrap_or_default();
            let thread = a.string("thread_id")?.unwrap_or_default();
            let mut secs = String::new();
            if let Some(r) = a.present("recorded_seconds") {
                let v = r
                    .as_f64()
                    .ok_or_else(|| Error::msg("recorded_seconds must be a number"))?;
                secs = format_go_float(v);
            }
            cmds::transcribe(c, &path, &ct, &langs, &secs, &thread)
        },
    ));
    // The Go server keeps tools in a name-sorted set; later registrations win.
    t.reverse();
    t.sort_by(|a, b| a.definition.name.cmp(&b.definition.name));
    t.dedup_by(|a, b| a.definition.name == b.definition.name);
    t
}

fn json_text(raw: &[u8]) -> String {
    if raw.trim_ascii().is_empty() {
        return String::new();
    }
    let mut buf = Vec::new();
    let text = if json::indent_into(raw, &mut buf) {
        &buf
    } else {
        raw
    };
    String::from_utf8_lossy(text).into_owned()
}

fn tool_result(result: R<Vec<u8>>) -> CallToolResult {
    match result {
        Ok(raw) => {
            let mut result = CallToolResult::success(vec![ContentBlock::text(json_text(&raw))]);
            if raw.trim_ascii().starts_with(b"{") {
                result.structured_content = serde_json::from_slice(&raw).ok();
            }
            result
        }
        Err(err) => {
            let text = match &err {
                Error::Api { body, .. } if json::valid(body) => json_text(body),
                _ => err.text(),
            };
            CallToolResult::error(vec![ContentBlock::text(text)])
        }
    }
}

#[derive(Clone)]
struct Server {
    client: Arc<Client>,
    tools: Arc<[Tool]>,
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("interloom", cmds::version()).with_title("Interloom CLI"),
            )
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            self.tools.iter().map(|t| t.definition.clone()).collect(),
        ))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let i = self
            .tools
            .binary_search_by(|t| t.definition.name.cmp(&request.name))
            .map_err(|_| {
                ErrorData::invalid_params(
                    format!("unknown tool {}", json::go_quote(request.name.as_bytes())),
                    None,
                )
            })?;
        let server = self.clone();
        tokio::task::spawn_blocking(move || {
            if context.ct.is_cancelled() {
                return Err(ErrorData::internal_error("request cancelled", None));
            }
            let args = ToolArgs(request.arguments.unwrap_or_default());
            Ok(tool_result((server.tools[i].handler)(&server.client, &args)).into())
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?
    }
}

/// Go's `net.SplitHostPort`.
fn split_host_port(hp: &str) -> Result<(String, String), String> {
    let err = |why: &str| Err(format!("address {hp}: {why}"));
    let Some(i) = hp.rfind(':') else {
        return err("missing port in address");
    };
    let (host, port);
    if hp.starts_with('[') {
        let Some(end) = hp.find(']') else {
            return err("missing ']' in address");
        };
        if end + 1 == hp.len() {
            return err("missing port in address");
        }
        if end + 1 != i {
            return if hp.as_bytes()[end + 1] == b':' {
                err("too many colons in address")
            } else {
                err("missing port in address")
            };
        }
        host = &hp[1..end];
        if hp[1..].contains('[') {
            return err("unexpected '[' in address");
        }
        if hp[end + 1..].contains(']') {
            return err("unexpected ']' in address");
        }
    } else {
        host = &hp[..i];
        if host.contains(':') {
            return err("too many colons in address");
        }
        if hp.contains('[') {
            return err("unexpected '[' in address");
        }
        if hp.contains(']') {
            return err("unexpected ']' in address");
        }
    }
    port = &hp[i + 1..];
    Ok((host.to_string(), port.to_string()))
}
fn validate_loopback(addr: &str) -> Result<(), Error> {
    let (host, port) = split_host_port(addr).map_err(|e| {
        Error::msg(format!(
            "invalid --addr {}: {e}",
            json::go_quote(addr.as_bytes())
        ))
    })?;
    if port.is_empty() {
        return Err(Error::msg(format!(
            "invalid --addr {}: missing port",
            json::go_quote(addr.as_bytes())
        )));
    }
    if host.eq_ignore_ascii_case("localhost") {
        return Ok(());
    }
    let ok = match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_loopback(),
        Ok(std::net::IpAddr::V6(v6)) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v| v.is_loopback())
        }
        Err(_) => false,
    };
    if !ok {
        return Err(Error::msg(format!(
            "--addr must bind to localhost or a loopback IP, got {}",
            json::go_quote(addr.as_bytes())
        )));
    }
    Ok(())
}

fn normalize_endpoint(e: &str) -> Result<String, Error> {
    let e = e.trim();
    if e.is_empty() {
        return Err(Error::msg("--endpoint cannot be empty"));
    }
    let e = if e.starts_with('/') {
        e.to_string()
    } else {
        format!("/{e}")
    };
    if e.contains(['?', '#']) {
        return Err(Error::msg(
            "--endpoint must be a path without query or fragment",
        ));
    }
    if e.contains(['{', '}']) {
        return Err(Error::msg("--endpoint must be a literal path"));
    }
    Ok(e)
}

async fn serve_http(server: Server, addr: &str, endpoint: &str, config_name: &str) -> R<()> {
    let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| {
        let reason = crate::sys::io_error_text(&e, None);
        Error::msg(format!("listen tcp {addr}: bind: {reason}"))
    })?;
    let local = listener.local_addr()?;
    let mut config = StreamableHttpServerConfig::default().with_json_response(true);
    config.allowed_hosts.push(local.ip().to_string());
    let service: StreamableHttpService<Server, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(server.clone()), Default::default(), config);
    let router = axum::Router::new()
        .without_v07_checks()
        .route_service(endpoint, service);
    eprintln!(
        "Interloom MCP server listening at http://{local}{endpoint} using config {}. Press Ctrl-C to stop.",
        json::go_quote(config_name.as_bytes())
    );
    axum::serve(listener, router).await?;
    Ok(())
}

fn run_mcp(ctx: &mut Ctx) -> Result<(), Error> {
    let http = ctx.bool("http");
    let mut endpoint = String::new();
    if !http {
        let mut only = Vec::new();
        if ctx.changed("addr") {
            only.push("--addr");
        }
        if ctx.changed("endpoint") {
            only.push("--endpoint");
        }
        if !only.is_empty() {
            return Err(Error::msg(format!("{} require --http", only.join(" and "))));
        }
    } else {
        validate_loopback(&ctx.str("addr"))?;
        endpoint = normalize_endpoint(&ctx.str("endpoint"))?;
    }
    let r = crate::config::resolve(&ctx.str("config-name"), &ctx.str("base-url"))?;
    let server = Server {
        client: Arc::new(Client::new(&r.base_url, &r.api_key)?),
        tools: tools().into(),
    };
    crate::sys::exit_on_interrupt();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(8)
        .build()?
        .block_on(async {
            if http {
                return serve_http(server, &ctx.str("addr"), &endpoint, &r.config_name).await;
            }
            let running = server
                .serve(rmcp::transport::stdio())
                .await
                .map_err(|e| Error::msg(e.to_string()))?;
            running
                .waiting()
                .await
                .map_err(|e| Error::msg(e.to_string()))?;
            Ok(())
        })
}

pub fn mcp_cmd() -> Cmd {
    Cmd::new("mcp", "Run an MCP server exposing Interloom tools")
        .long("Run a Model Context Protocol server over stdio.\n\nThis default mode lets MCP clients launch `interloom mcp` directly. Pass\n--http to instead serve Streamable HTTP on a loopback address. HTTP mode\nhas no MCP-level auth because it is restricted to localhost; API calls use\nthe same saved config token as the rest of the CLI.")
        .args(Args::None)
        .pflag(Flag::new(Kind::Str, "config-name", "name of the config to use (defaults to the current config)").short(b'c'))
        .flag(Flag::new(Kind::Bool, "http", "serve MCP over local Streamable HTTP instead of stdio"))
        .flag(Flag::new(Kind::Str, "addr", "loopback address for --http mode to listen on").def("127.0.0.1:8765"))
        .flag(Flag::new(Kind::Str, "endpoint", "HTTP endpoint path for --http mode").def("/mcp"))
        .run(run_mcp)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_matches_go() {
        assert_eq!(
            split_host_port("127.0.0.1:80"),
            Ok(("127.0.0.1".into(), "80".into()))
        );
        assert_eq!(split_host_port("[::1]:9"), Ok(("::1".into(), "9".into())));
        assert_eq!(
            split_host_port("localhost").unwrap_err(),
            "address localhost: missing port in address"
        );
        assert_eq!(
            split_host_port("::1:9").unwrap_err(),
            "address ::1:9: too many colons in address"
        );
    }
}
