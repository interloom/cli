//! The `interloom mcp` Model Context Protocol server (stdio and Streamable
//! HTTP), a port of the Go `cmd/mcp.go` tools on the go-sdk v1.9.1 wire format.

use crate::cli::{Args, Cmd, Ctx, Flag, Kind};
use crate::client::Client;
use crate::commands::{
    self as cmds, Resource, api_resources, apply_list_defaults, deleted_body, encode_sorted_map,
};
use crate::error::Error;
use crate::goutil::{Query, format_go_float, path_escape};
use crate::json::{self, Value, write_str};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

const INSTRUCTIONS: &str = "Use these tools to manage Interloom resources. Results are JSON returned from the Interloom API. The server uses the local CLI config for API authentication and never exposes the API token.";
const CURSOR_HELP: &str = "pagination cursor from a previous next_cursor";

// ---------------------------------------------------------------- schemas

/// A JSON schema value with Go map semantics (keys sorted on output).
#[derive(Clone)]
enum S {
    Str(String),
    Bool(bool),
    List(Vec<String>),
    Map(Vec<(String, S)>),
}

impl S {
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            S::Str(s) => write_str(out, s.as_bytes(), false),
            S::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
            S::List(v) => {
                out.push(b'[');
                for (i, s) in v.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    write_str(out, s.as_bytes(), false);
                }
                out.push(b']');
            }
            S::Map(m) => {
                let mut m: Vec<&(String, S)> = m.iter().collect();
                m.sort_by(|a, b| a.0.cmp(&b.0));
                out.push(b'{');
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    write_str(out, k.as_bytes(), false);
                    out.push(b':');
                    v.write(out);
                }
                out.push(b'}');
            }
        }
    }
}

fn typed(t: &str, d: &str) -> S {
    S::Map(vec![
        ("type".into(), S::Str(t.into())),
        ("description".into(), S::Str(d.into())),
    ])
}
fn string_s(d: &str) -> S {
    typed("string", d)
}
fn integer_s(d: &str) -> S {
    typed("integer", d)
}
fn all_s() -> S {
    typed(
        "boolean",
        "fetch all pages and aggregate into a single list",
    )
}
fn array_s(d: &str) -> S {
    S::Map(vec![
        ("type".into(), S::Str("array".into())),
        (
            "items".into(),
            S::Map(vec![("type".into(), S::Str("string".into()))]),
        ),
        ("description".into(), S::Str(d.into())),
    ])
}
fn data_s(d: &str) -> S {
    S::Map(vec![
        ("type".into(), S::Str("object".into())),
        ("description".into(), S::Str(d.into())),
        ("additionalProperties".into(), S::Bool(true)),
    ])
}

type Props = Vec<(String, S)>;

fn object_s(props: Props, required: &[&str]) -> Props {
    let mut m: Props = vec![
        ("type".into(), S::Str("object".into())),
        ("properties".into(), S::Map(props)),
    ];
    if !required.is_empty() {
        m.push((
            "required".into(),
            S::List(required.iter().map(|s| s.to_string()).collect()),
        ));
    }
    m
}

fn set_prop(schema: &mut Props, k: &str, v: S) {
    if let Some((_, S::Map(p))) = schema.iter_mut().find(|(n, _)| n == "properties") {
        p.retain(|(n, _)| n != k);
        p.push((k.into(), v));
    }
}

fn set_required(schema: &mut Props, req: &[&str]) {
    schema.retain(|(n, _)| n != "required");
    schema.push((
        "required".into(),
        S::List(req.iter().map(|s| s.to_string()).collect()),
    ));
}

fn p(k: &str, v: S) -> (String, S) {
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

/// Go's `toolArgs` (`map[string]json.RawMessage`).
pub struct ToolArgs(Vec<(String, Vec<u8>)>);

type R<T> = Result<T, Error>;

fn int_literal(raw: &[u8]) -> Option<i64> {
    let s = std::str::from_utf8(raw).ok()?;
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || (digits.len() > 1 && digits.starts_with('0'))
    {
        return None;
    }
    s.parse::<i64>().ok()
}

impl ToolArgs {
    fn parse(args: Option<&[u8]>) -> R<ToolArgs> {
        let Some(raw) = args.filter(|a| !a.trim_ascii().is_empty()) else {
            return Ok(ToolArgs(Vec::new()));
        };
        match json::raw_members(raw) {
            Some(m) => Ok(ToolArgs(
                m.into_iter().map(|(k, v)| (k, v.to_vec())).collect(),
            )),
            None => {
                let kind = json::parse(raw).map(|v| v.go_kind());
                match kind {
                    Some("null") => Ok(ToolArgs(Vec::new())),
                    Some(k) => Err(Error::msg(format!(
                        "arguments must be a JSON object: json: cannot unmarshal {k} into Go value of type cmd.toolArgs"
                    ))),
                    None => Err(Error::msg(
                        "arguments must be a JSON object: invalid character in JSON input",
                    )),
                }
            }
        }
    }
    fn lookup(&self, k: &str) -> Option<&[u8]> {
        self.0
            .iter()
            .rev()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_slice())
    }
    pub fn raw(&self, name: &str) -> Option<&[u8]> {
        self.lookup(name).or_else(|| {
            if name.contains('_') {
                self.lookup(&name.replace('_', "-"))
            } else {
                None
            }
        })
    }
    fn present(&self, name: &str) -> Option<&[u8]> {
        self.raw(name).filter(|r| r.trim_ascii() != b"null")
    }
    pub fn has(&self, name: &str) -> bool {
        self.present(name).is_some()
    }
    pub fn string(&self, name: &str) -> R<Option<String>> {
        match self.present(name) {
            None => Ok(None),
            Some(r) if r.first() == Some(&b'"') => Ok(Some(json::unquote(r))),
            Some(_) => Err(Error::msg(format!("{name} must be a string"))),
        }
    }
    pub fn required_string(&self, name: &str) -> R<String> {
        match self.string(name)? {
            Some(v) if !v.is_empty() => Ok(v),
            _ => Err(Error::msg(format!(
                "missing required argument {}",
                json::go_quote(name.as_bytes())
            ))),
        }
    }
    fn int(&self, name: &str) -> R<Option<i64>> {
        match self.present(name) {
            None => Ok(None),
            Some(r) => int_literal(r)
                .map(Some)
                .ok_or_else(|| Error::msg(format!("{name} must be an integer"))),
        }
    }
    fn bool_arg(&self, name: &str, what: &str) -> R<Option<bool>> {
        match self.present(name) {
            None => Ok(None),
            Some(b"true") => Ok(Some(true)),
            Some(b"false") => Ok(Some(false)),
            Some(_) => Err(Error::msg(format!("{what} must be a boolean"))),
        }
    }
    fn all(&self) -> R<bool> {
        Ok(self.bool_arg("all", "all")?.unwrap_or(false))
    }
    pub fn string_slice(&self, name: &str) -> R<Option<Vec<String>>> {
        let Some(r) = self.present(name) else {
            return Ok(None);
        };
        let err = || Error::msg(format!("{name} must be an array of strings"));
        if let Some(items) = json::raw_elements(r) {
            let mut out = Vec::new();
            for it in items {
                match it.first() {
                    Some(b'"') => out.push(json::unquote(it)),
                    _ if it == b"null" => out.push(String::new()),
                    _ => return Err(err()),
                }
            }
            return Ok(Some(out));
        }
        if r.first() == Some(&b'"') {
            let s = json::unquote(r);
            return Ok(Some(
                s.split(',')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(String::from)
                    .collect(),
            ));
        }
        Err(err())
    }
    /// The raw `data` object, as given.
    pub fn object(&self) -> R<Option<Vec<u8>>> {
        let Some(r) = self.present("data") else {
            return Ok(None);
        };
        if r.trim_ascii().first() != Some(&b'{') {
            return Err(Error::msg("data must be a JSON object"));
        }
        Ok(Some(r.to_vec()))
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

pub struct Tool {
    name: String,
    description: String,
    schema: Props,
    handler: Handler,
}

fn tool(
    name: impl Into<String>,
    desc: impl Into<String>,
    schema: Props,
    h: impl Fn(&Client, &ToolArgs) -> R<Vec<u8>> + Send + Sync + 'static,
) -> Tool {
    Tool {
        name: name.into(),
        description: desc.into(),
        schema,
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

pub fn tools() -> Vec<Tool> {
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
                let v = json::parse(r)
                    .and_then(|v| {
                        if let Value::Num(n) = v {
                            n.parse::<f64>().ok().filter(|f| f.is_finite())
                        } else {
                            None
                        }
                    })
                    .ok_or_else(|| Error::msg("recorded_seconds must be a number"))?;
                secs = format_go_float(v);
            }
            cmds::transcribe(c, &path, &ct, &langs, &secs, &thread)
        },
    ));
    // The Go server keeps tools in a name-sorted set; later registrations win.
    t.reverse();
    let mut seen = std::collections::HashSet::new();
    t.retain(|x| seen.insert(x.name.clone()));
    t.sort_by(|a, b| a.name.cmp(&b.name));
    t
}

// ---------------------------------------------------------------- results

fn text_content(text: &[u8]) -> Vec<u8> {
    let mut out = b"{\"type\":\"text\",\"text\":".to_vec();
    write_str(&mut out, text, true);
    out.push(b'}');
    out
}

fn json_text(raw: &[u8]) -> Vec<u8> {
    if raw.trim_ascii().is_empty() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if json::indent_into(raw, &mut buf) {
        buf
    } else {
        raw.to_vec()
    }
}

fn tool_result(raw: &[u8]) -> Vec<u8> {
    let mut out = b"{\"content\":[".to_vec();
    out.extend(text_content(&json_text(raw)));
    out.push(b']');
    if raw.trim_ascii().first() == Some(&b'{')
        && let Some(v @ Value::Obj(_)) = json::parse(raw)
    {
        let mut sc = Vec::new();
        if json::write_go_any(&mut sc, &v, true).is_some() {
            out.extend_from_slice(b",\"structuredContent\":");
            out.extend(sc);
        }
    }
    out.push(b'}');
    out
}

fn tool_error(e: &Error) -> Vec<u8> {
    let text = match e {
        Error::Api { body, .. } if !body.trim_ascii().is_empty() && json::valid(body) => {
            json_text(body)
        }
        _ => e.text().into_bytes(),
    };
    let mut out = b"{\"content\":[".to_vec();
    out.extend(text_content(&text));
    out.extend_from_slice(b"],\"isError\":true}");
    out
}

// ---------------------------------------------------------------- JSON-RPC session

pub struct Server {
    client: Client,
    tools: Vec<Tool>,
    index: HashMap<String, usize>,
}

impl Server {
    pub fn new(client: Client) -> Server {
        let tools = tools();
        let index = tools
            .iter()
            .enumerate()
            .map(|(i, t)| (t.name.clone(), i))
            .collect();
        Server {
            client,
            tools,
            index,
        }
    }

    fn tools_list(&self) -> Vec<u8> {
        let mut out = b"{\"ttlMs\":0,\"cacheScope\":\"public\",\"tools\":[".to_vec();
        for (i, t) in self.tools.iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            out.extend_from_slice(b"{\"description\":");
            write_str(&mut out, t.description.as_bytes(), false);
            out.extend_from_slice(b",\"inputSchema\":");
            S::Map(t.schema.clone()).write(&mut out);
            out.extend_from_slice(b",\"name\":");
            write_str(&mut out, t.name.as_bytes(), false);
            out.push(b'}');
        }
        out.extend_from_slice(b"]}");
        out
    }

    fn call_tool(&self, params: &Value, raw_args: Option<&[u8]>) -> Result<Vec<u8>, (i64, String)> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let Some(&i) = self.index.get(name) else {
            return Err((
                -32602,
                format!("unknown tool {}", json::go_quote(name.as_bytes())),
            ));
        };
        let res = ToolArgs::parse(raw_args).and_then(|a| (self.tools[i].handler)(&self.client, &a));
        Ok(match res {
            Ok(raw) => tool_result(&raw),
            Err(e) => tool_error(&e),
        })
    }
}

/// Per-connection protocol state.
#[derive(Default)]
pub struct Session {
    pub initialized: bool,
    pub protocol: String,
}

const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

fn negotiate(v: &str) -> &'static str {
    VERSIONS
        .iter()
        .find(|x| **x == v)
        .copied()
        .unwrap_or(VERSIONS[0])
}

fn response(id: &[u8], result: Result<Vec<u8>, (i64, String)>) -> Vec<u8> {
    let mut out = b"{\"jsonrpc\":\"2.0\",\"id\":".to_vec();
    out.extend_from_slice(id);
    match result {
        Ok(r) => {
            out.extend_from_slice(b",\"result\":");
            out.extend(r);
        }
        Err((code, msg)) => {
            out.extend_from_slice(format!(",\"error\":{{\"code\":{code},\"message\":").as_bytes());
            write_str(&mut out, msg.as_bytes(), false);
            out.push(b'}');
        }
    }
    out.push(b'}');
    out
}

enum Method {
    Call,
    Notification,
}

fn method_info(m: &str) -> Option<(Method, bool)> {
    // (kind, params may be missing)
    Some(match m {
        "initialize" => (Method::Call, false),
        "ping"
        | "prompts/list"
        | "tools/list"
        | "resources/list"
        | "resources/templates/list"
        | "server/discover" => (Method::Call, true),
        "completion/complete"
        | "prompts/get"
        | "tools/call"
        | "resources/read"
        | "logging/setLevel"
        | "resources/subscribe"
        | "subscriptions/listen"
        | "resources/unsubscribe" => (Method::Call, false),
        "notifications/cancelled"
        | "notifications/initialized"
        | "notifications/roots/list_changed" => (Method::Notification, true),
        "notifications/progress" => (Method::Notification, false),
        _ => return None,
    })
}

/// A decoded inbound message: its compact id (when a call), method and params.
/// go-sdk rejects batches once the protocol version is 2025-06-18 or later.
pub fn batch_error(version: &str) -> Option<String> {
    (version >= "2025-06-18").then(|| {
        format!(
            "JSON-RPC batching is not supported in 2025-06-18 and later (request version: {version})"
        )
    })
}

/// go-sdk's `checkRequest`, which the HTTP transport runs on every request
/// before dispatch so that it can fail the HTTP request.
pub fn check_request(m: &Msg) -> Result<(), String> {
    let Some(method) = &m.method else {
        return Ok(());
    };
    let q = json::go_quote(method.as_bytes());
    let Some((kind, missing_ok)) = method_info(method) else {
        return Err(format!("JSON RPC not handled: {q} unsupported"));
    };
    match (kind, m.id.is_some()) {
        (Method::Notification, true) => Err(format!("invalid request: unexpected id for {q}")),
        (Method::Call, false) => Err(format!("invalid request: missing id for {q}")),
        _ if !missing_ok && m.params.is_none() => {
            Err("invalid request: missing required \"params\"".into())
        }
        _ => Ok(()),
    }
}

pub struct Msg<'a> {
    id: Option<Vec<u8>>,
    method: Option<String>,
    params: Option<&'a [u8]>,
}

pub fn decode(raw: &[u8]) -> Result<Msg<'_>, String> {
    let m = json::raw_members(raw)
        .ok_or_else(|| "unmarshaling jsonrpc message: invalid JSON-RPC message".to_string())?;
    let get = |k: &str| m.iter().rev().find(|(n, _)| n == k).map(|(_, v)| *v);
    let ver = get("jsonrpc")
        .filter(|v| v.first() == Some(&b'"'))
        .map(json::unquote)
        .unwrap_or_default();
    if ver != "2.0" {
        return Err(format!(
            "invalid message version tag {}; expected \"2.0\"",
            json::go_quote(ver.as_bytes())
        ));
    }
    let id = match get("id") {
        None | Some(b"null") => None,
        Some(v) if v.first() == Some(&b'"') || int_literal(v).is_some() => {
            let mut c = Vec::new();
            json::compact_into(v, &mut c, false);
            Some(c)
        }
        // jsonrpc2.MakeID truncates other numbers to int64, as Go converts.
        Some(v) if matches!(v.first(), Some(b'-' | b'0'..=b'9')) => {
            let f: f64 = std::str::from_utf8(v)
                .ok()
                .and_then(|t| t.parse().ok())
                .ok_or("parse error: invalid ID type float64")?;
            // amd64 turns an out-of-range conversion into MinInt64.
            let n = if cfg!(target_arch = "x86_64")
                && !(-9.223372036854776e18..9.223372036854776e18).contains(&f)
            {
                i64::MIN
            } else {
                f as i64
            };
            Some(n.to_string().into_bytes())
        }
        Some(v) => {
            let t = match v.first() {
                Some(b't' | b'f') => "bool",
                Some(b'[') => "[]interface {}",
                _ => "map[string]interface {}",
            };
            return Err(format!("parse error: invalid ID type {t}"));
        }
    };
    let method = match get("method") {
        Some(v) if v.first() == Some(&b'"') => Some(json::unquote(v)),
        Some(_) => return Err("unmarshaling jsonrpc message: method must be a string".into()),
        None => None,
    };
    let params = get("params").filter(|p| *p != b"null");
    Ok(Msg { id, method, params })
}

impl Server {
    /// Handles one decoded message; returns the response for calls.
    pub fn handle(&self, sess: &Mutex<Session>, msg: &Msg) -> Option<Vec<u8>> {
        let Some(method) = &msg.method else {
            return None;
        };
        let id = msg.id.as_deref();
        let err = |code: i64, m: String| id.map(|id| response(id, Err((code, m))));
        let Some((kind, missing_ok)) = method_info(method) else {
            return err(
                -32601,
                format!("method not found: {}", json::go_quote(method.as_bytes())),
            );
        };
        match (kind, id) {
            (Method::Notification, Some(_)) => {
                return err(
                    -32600,
                    format!(
                        "invalid request: unexpected id for {}",
                        json::go_quote(method.as_bytes())
                    ),
                );
            }
            (Method::Call, None) => return None,
            (Method::Notification, None) => return None,
            _ => {}
        }
        let id = id.unwrap();
        if !missing_ok && msg.params.is_none() {
            return err(
                -32600,
                "invalid request: missing required \"params\"".into(),
            );
        }
        let params = msg.params.and_then(json::parse).unwrap_or(Value::Null);
        {
            let s = sess.lock().unwrap();
            if !s.initialized && method != "initialize" && method != "ping" {
                return err(
                    -32600,
                    format!(
                        "method {} is invalid during session initialization",
                        json::go_quote(method.as_bytes())
                    ),
                );
            }
        }
        let result: Result<Vec<u8>, (i64, String)> = match method.as_str() {
            "initialize" => {
                let mut s = sess.lock().unwrap();
                if s.initialized {
                    Err((-32603, "duplicate \"initialize\" received".into()))
                } else {
                    s.initialized = true;
                    s.protocol = negotiate(
                        params
                            .get("protocolVersion")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                    )
                    .into();
                    let mut o = b"{\"capabilities\":{\"logging\":{},\"tools\":{\"listChanged\":true}},\"instructions\":".to_vec();
                    write_str(&mut o, INSTRUCTIONS.as_bytes(), false);
                    o.extend_from_slice(b",\"protocolVersion\":");
                    write_str(&mut o, s.protocol.as_bytes(), false);
                    o.extend_from_slice(b",\"serverInfo\":{\"name\":\"interloom\",\"title\":\"Interloom CLI\",\"version\":");
                    write_str(&mut o, cmds::version().as_bytes(), false);
                    o.extend_from_slice(b"}}");
                    Ok(o)
                }
            }
            "ping" | "logging/setLevel" => Ok(b"{}".to_vec()),
            "tools/list"
                if params
                    .get("cursor")
                    .and_then(Value::as_str)
                    .is_some_and(|c| !c.is_empty()) =>
            {
                Err((-32602, "invalid params".into()))
            }
            "tools/list" => Ok(self.tools_list()),
            "prompts/list" => {
                Ok(b"{\"ttlMs\":0,\"cacheScope\":\"public\",\"prompts\":[]}".to_vec())
            }
            "resources/list" => {
                Ok(b"{\"ttlMs\":0,\"cacheScope\":\"public\",\"resources\":[]}".to_vec())
            }
            "resources/templates/list" => {
                Ok(b"{\"ttlMs\":0,\"cacheScope\":\"public\",\"resourceTemplates\":[]}".to_vec())
            }
            "server/discover" => Err((
                -32601,
                "\"server/discover\" is only supported in protocol version >= 2026-07-28".into(),
            )),
            "tools/call" => {
                let raw_args = msg.params.and_then(json::raw_members).and_then(|m| {
                    m.into_iter()
                        .rev()
                        .find(|(k, _)| k == "arguments")
                        .map(|(_, v)| v)
                });
                self.call_tool(&params, raw_args)
            }
            "completion/complete" => {
                let has_ref = params.get("ref").is_some_and(|r| !matches!(r, Value::Null));
                let arg_name = params
                    .get("argument")
                    .and_then(|a| a.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !has_ref {
                    Err((
                        -32602,
                        "invalid params: missing required 'ref' field".into(),
                    ))
                } else if arg_name.is_empty() {
                    Err((
                        -32602,
                        "invalid params: missing required 'argument.name' field".into(),
                    ))
                } else {
                    Err((
                        -32601,
                        format!("method not found: {}", json::go_quote(method.as_bytes())),
                    ))
                }
            }
            "prompts/get" => {
                let n = params.get("name").and_then(Value::as_str).unwrap_or("");
                Err((
                    -32602,
                    format!("unknown prompt {}", json::go_quote(n.as_bytes())),
                ))
            }
            "resources/read" => {
                let u = params.get("uri").and_then(Value::as_str).unwrap_or("");
                Err((
                    -32002,
                    format!("Resource not found: {}", json::go_quote(u.as_bytes())),
                ))
            }
            _ => Err((
                -32601,
                format!("method not found: {}", json::go_quote(method.as_bytes())),
            )),
        };
        Some(response(id, result))
    }

    /// Handles a frame that may be a batch; returns the bytes to send.
    pub fn handle_frame(
        self: &Arc<Self>,
        sess: &Arc<Mutex<Session>>,
        raw: &[u8],
        stdio: bool,
    ) -> Result<Option<Vec<u8>>, String> {
        if raw.trim_ascii().first() == Some(&b'[') {
            let items = json::raw_elements(raw).ok_or("invalid batch")?;
            if items.is_empty() {
                return Err("empty batch".into());
            }
            // The HTTP transport checks the header version before this.
            let v = sess.lock().unwrap().protocol.clone();
            if let Some(e) = batch_error(&v).filter(|_| stdio) {
                return Err(e);
            }
            let mut outs = Vec::new();
            for it in items {
                let m = decode(it)?;
                if let Some(r) = self.handle(sess, &m) {
                    outs.push(r);
                }
            }
            if outs.is_empty() {
                return Ok(None);
            }
            let mut o = b"[".to_vec();
            o.extend(outs.join(&b","[..]));
            o.push(b']');
            return Ok(Some(o));
        }
        let m = decode(raw)?;
        Ok(self.handle(sess, &m))
    }
}

// ---------------------------------------------------------------- stdio

/// Finds the end of the JSON value starting at the first non-space byte.
/// Returns `Ok(None)` when more input is needed.
fn value_end(buf: &[u8]) -> Result<Option<(usize, usize)>, String> {
    let start = match buf
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
    {
        Some(s) => s,
        None => return Ok(None),
    };
    let c = buf[start];
    if c != b'{' && c != b'[' {
        if !matches!(c, b'"' | b'-' | b'0'..=b'9' | b't' | b'f' | b'n') {
            return Err(format!(
                "invalid character {} looking for beginning of value",
                go_char(c)
            ));
        }
        // Scalars are not valid messages; read to the next delimiter.
        let end = buf[start..]
            .iter()
            .position(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
            .map(|e| start + e);
        return Ok(end.map(|e| (start, e)));
    }
    let mut depth = 0i32;
    let mut in_str = false;
    let mut i = start;
    while i < buf.len() {
        let b = buf[i];
        if in_str {
            if b == b'\\' {
                i += 1;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'{' | b'[' => depth += 1,
                b'}' | b']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(Some((start, i + 1)));
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    Ok(None)
}

fn go_char(c: u8) -> String {
    match c {
        b'\'' => "'\\''".into(),
        b'"' => "'\"'".into(),
        0x20..=0x7e => format!("'{}'", c as char),
        _ => format!("'\\x{c:02x}'"),
    }
}

fn run_stdio(server: Arc<Server>) -> Result<(), Error> {
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let sess = Arc::new(Mutex::new(Session::default()));
    let mut stdin = std::io::stdin().lock();
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    let mut eof = false;
    let send = |out: &Mutex<std::io::Stdout>, mut r: Vec<u8>| {
        r.push(b'\n');
        let mut o = out.lock().unwrap();
        let _ = o.write_all(&r);
        let _ = o.flush();
    };
    // Bound both queued requests and threads during long MCP sessions.
    const WORKERS: usize = 8;
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(WORKERS);
    let rx = Arc::new(Mutex::new(rx));
    let mut workers = Vec::with_capacity(WORKERS);
    for _ in 0..WORKERS {
        let (srv, se, o, rx) = (server.clone(), sess.clone(), out.clone(), rx.clone());
        workers.push(std::thread::spawn(move || {
            loop {
                let next = rx.lock().unwrap().recv();
                let Ok(frame) = next else { break };
                if let Ok(Some(r)) = srv.handle_frame(&se, &frame, true) {
                    send(&o, r);
                }
            }
        }));
    }
    drop(rx);
    let result = loop {
        match value_end(&buf) {
            Err(e) => break Err(Error::msg(e)),
            Ok(Some((s, e))) => {
                let frame = buf[s..e].to_vec();
                if let Some(&next) = buf.get(e)
                    && next != b'\n'
                    && next != b'\r'
                    && !matches!(next, b' ' | b'\t')
                {
                    break Err(Error::msg("invalid trailing data at the end of stream"));
                }
                buf.drain(..e);
                if !json::valid(&frame) {
                    break Err(Error::msg("invalid character in JSON input"));
                }
                // Tool calls run concurrently, as in the Go server.
                let is_call = frame.trim_ascii().first() == Some(&b'{')
                    && decode(&frame)
                        .is_ok_and(|m| m.id.is_some() && m.method.as_deref() == Some("tools/call"));
                if is_call {
                    if tx.send(frame).is_err() {
                        break Err(Error::msg("MCP workers stopped"));
                    }
                    continue;
                }
                match server.handle_frame(&sess, &frame, true) {
                    Ok(Some(r)) => send(&out, r),
                    Ok(None) => {}
                    Err(e) => break Err(Error::msg(e)),
                }
            }
            Ok(None) if eof => {
                if buf.iter().any(|b| !b.is_ascii_whitespace()) {
                    break Err(Error::msg("unexpected EOF"));
                }
                break Ok(());
            }
            Ok(None) => match stdin.read(&mut chunk) {
                Ok(0) => eof = true,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => break Err(e.into()),
            },
        }
    };
    drop(tx);
    for w in workers {
        let _ = w.join();
    }
    result
}

// ---------------------------------------------------------------- command

fn validate_loopback(addr: &str) -> Result<(), Error> {
    let (host, port) = crate::http_server::split_host_port(addr).map_err(|e| {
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
    Ok(e)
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
    let server = Arc::new(Server::new(Client::new(&r.base_url, &r.api_key)));
    crate::sys::exit_on_interrupt();
    if !http {
        return run_stdio(server);
    }
    crate::http_server::serve(server, &ctx.str("addr"), &endpoint, &r.config_name)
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
