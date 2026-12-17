//! A port of the parts of spf13/cobra and spf13/pflag the Go CLI used:
//! command lookup, flag parsing, help and usage text, argument checks,
//! suggestions, the `help` command and shell completion (`__complete`).
//! Error texts and help layout match cobra v1.10.2 and pflag v1.0.10.

use crate::error::Error;
use crate::goutil::{parse_go_bool, parse_go_float, parse_go_int, read_csv_record};
use crate::json::go_quote;
use std::io::Write;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Str,
    Int,
    Bool,
    Float,
    Slice,
}

#[derive(Clone, Debug)]
pub struct Flag {
    pub name: String,
    pub short: Option<u8>,
    pub usage: String,
    pub kind: Kind,
    /// pflag's DefValue text.
    pub def: String,
    /// cobra's MarkFlagRequired.
    pub required: bool,
}

impl Flag {
    pub fn new(kind: Kind, name: &str, usage: impl Into<String>) -> Flag {
        let def = match kind {
            Kind::Str => "",
            Kind::Int | Kind::Float => "0",
            Kind::Bool => "false",
            Kind::Slice => "[]",
        };
        Flag {
            name: name.into(),
            short: None,
            usage: usage.into(),
            kind,
            def: def.into(),
            required: false,
        }
    }
    pub fn short(mut self, c: u8) -> Flag {
        self.short = Some(c);
        self
    }
    pub fn def(mut self, d: &str) -> Flag {
        self.def = d.into();
        self
    }
    fn no_opt(&self) -> bool {
        self.kind == Kind::Bool
    }
    fn type_name(&self) -> &'static str {
        match self.kind {
            Kind::Str => "string",
            Kind::Int => "int",
            Kind::Bool => "",
            Kind::Float => "float",
            Kind::Slice => "strings",
        }
    }
    fn default_is_zero(&self) -> bool {
        match self.kind {
            Kind::Bool => self.def == "false" || self.def.is_empty(),
            Kind::Int | Kind::Float => self.def == "0",
            Kind::Str => self.def.is_empty(),
            Kind::Slice => self.def == "[]",
        }
    }
}

#[derive(Clone, Debug)]
pub enum Val {
    Str(String),
    Int(i64),
    Bool(bool),
    Float(f64),
    Slice(Vec<String>),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Args {
    /// cobra's nil Args (legacy behavior).
    Legacy,
    None,
    Exact(usize),
    Max(usize),
    Min(usize),
}

#[derive(Clone, Copy, PartialEq)]
pub enum ValidArgsFn {
    None,
    NoFile,
    Help,
}

pub type Run = Box<dyn Fn(&mut Ctx) -> Result<(), Error>>;

pub struct Cmd {
    pub use_: String,
    pub short: String,
    pub long: String,
    pub args: Args,
    pub run: Option<Run>,
    pub flags: Vec<Flag>,
    pub pflags: Vec<Flag>,
    pub subs: Vec<Cmd>,
    pub hidden: bool,
    pub aliases: Vec<String>,
    pub no_flags_in_use_line: bool,
    pub disable_flag_parsing: bool,
    pub valid_args_fn: ValidArgsFn,
    pub is_help_cmd: bool,
}

impl Cmd {
    pub fn new(use_: impl Into<String>, short: impl Into<String>) -> Cmd {
        Cmd {
            use_: use_.into(),
            short: short.into(),
            long: String::new(),
            args: Args::Legacy,
            run: None,
            flags: Vec::new(),
            pflags: Vec::new(),
            subs: Vec::new(),
            hidden: false,
            aliases: Vec::new(),
            no_flags_in_use_line: false,
            disable_flag_parsing: false,
            valid_args_fn: ValidArgsFn::None,
            is_help_cmd: false,
        }
    }
    pub fn long(mut self, l: impl Into<String>) -> Cmd {
        self.long = l.into();
        self
    }
    pub fn args(mut self, a: Args) -> Cmd {
        self.args = a;
        self
    }
    pub fn run(mut self, f: impl Fn(&mut Ctx) -> Result<(), Error> + 'static) -> Cmd {
        self.run = Some(Box::new(f));
        self
    }
    pub fn flag(mut self, f: Flag) -> Cmd {
        self.flags.push(f);
        self
    }
    pub fn pflag(mut self, f: Flag) -> Cmd {
        self.pflags.push(f);
        self
    }
    pub fn sub(mut self, c: Cmd) -> Cmd {
        self.subs.push(c);
        self
    }
    pub fn name(&self) -> &str {
        self.use_.split(' ').next().unwrap_or("")
    }
    fn runnable(&self) -> bool {
        self.run.is_some()
    }
    fn is_available(&self, is_parent_help: bool) -> bool {
        if self.hidden || is_parent_help {
            return false;
        }
        self.runnable() || self.has_available_subs()
    }
    fn has_available_subs(&self) -> bool {
        self.subs.iter().any(|s| s.is_available(s.is_help_cmd))
    }
    fn is_help_topic(&self) -> bool {
        !self.runnable() && !self.hidden && self.subs.iter().all(Cmd::is_help_topic)
    }
    fn sorted_subs(&self) -> Vec<&Cmd> {
        let mut v: Vec<&Cmd> = self.subs.iter().collect();
        v.sort_by(|a, b| a.name().cmp(b.name()));
        v
    }
    fn find_next(&self, next: &str) -> Option<usize> {
        self.subs
            .iter()
            .position(|c| c.name() == next || c.aliases.iter().any(|a| a == next))
    }
}

/// The resolved command: the chain of commands from the root.
pub struct Chain<'a> {
    pub cmds: Vec<&'a Cmd>,
}

impl<'a> Chain<'a> {
    fn cmd(&self) -> &'a Cmd {
        self.cmds[self.cmds.len() - 1]
    }
    pub fn path(&self) -> String {
        self.cmds
            .iter()
            .map(|c| c.name())
            .collect::<Vec<_>>()
            .join(" ")
    }
    fn has_parent(&self) -> bool {
        self.cmds.len() > 1
    }
    fn parent_path(&self) -> String {
        self.cmds[..self.cmds.len() - 1]
            .iter()
            .map(|c| c.name())
            .collect::<Vec<_>>()
            .join(" ")
    }
    /// The merged flag set: local flags, own persistent flags, then parents'
    /// persistent flags (nearest first). `inherited` marks parent flags.
    fn merged(&self, with_help: bool) -> Vec<(Flag, bool)> {
        let c = self.cmd();
        let mut out: Vec<(Flag, bool)> = Vec::new();
        let add = |f: &Flag, inh: bool, out: &mut Vec<(Flag, bool)>| {
            if !out.iter().any(|(g, _)| g.name == f.name) {
                out.push((f.clone(), inh));
            }
        };
        for f in &c.flags {
            add(f, false, &mut out);
        }
        for f in &c.pflags {
            add(f, false, &mut out);
        }
        for p in self.cmds[..self.cmds.len() - 1].iter().rev() {
            for f in &p.pflags {
                add(f, true, &mut out);
            }
        }
        if with_help && !out.iter().any(|(f, _)| f.name == "help") {
            out.push((
                Flag::new(Kind::Bool, "help", format!("help for {}", c.name())).short(b'h'),
                false,
            ));
        }
        out
    }
}

/// Parsed flag values for one command invocation.
pub struct FlagSet {
    pub flags: Vec<FlagState>,
    pub args: Vec<String>,
    pub dash_at: Option<usize>,
}

pub struct FlagState {
    pub flag: Flag,
    pub inherited: bool,
    pub val: Val,
    pub changed: bool,
}

impl FlagSet {
    fn new(merged: Vec<(Flag, bool)>) -> FlagSet {
        let flags = merged
            .into_iter()
            .map(|(flag, inherited)| {
                let val = initial_value(&flag);
                FlagState {
                    flag,
                    inherited,
                    val,
                    changed: false,
                }
            })
            .collect();
        FlagSet {
            flags,
            args: Vec::new(),
            dash_at: None,
        }
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        self.flags.iter().position(|f| f.flag.name == name)
    }

    fn lookup_short(&self, c: u8) -> Option<usize> {
        self.flags.iter().position(|f| f.flag.short == Some(c))
    }

    fn set(&mut self, idx: usize, value: &str) -> Result<(), String> {
        let st = &mut self.flags[idx];
        let res = match st.flag.kind {
            Kind::Str => Ok(Val::Str(value.to_string())),
            Kind::Int => parse_go_int(value).map(Val::Int),
            Kind::Bool => parse_go_bool(value).map(Val::Bool),
            Kind::Float => parse_go_float(value).map(Val::Float),
            Kind::Slice => read_csv_record(value).map(|v| {
                if st.changed {
                    let Val::Slice(mut old) =
                        std::mem::replace(&mut st.val, Val::Slice(Vec::new()))
                    else {
                        unreachable!()
                    };
                    old.extend(v);
                    Val::Slice(old)
                } else {
                    Val::Slice(v)
                }
            }),
        };
        match res {
            Ok(v) => {
                st.val = v;
                st.changed = true;
                Ok(())
            }
            Err(cause) => {
                let f = &st.flag;
                let name = match f.short {
                    Some(c) => format!("-{}, --{}", c as char, f.name),
                    None => format!("--{}", f.name),
                };
                Err(format!(
                    "invalid argument {} for {} flag: {cause}",
                    go_quote(value.as_bytes()),
                    go_quote(name.as_bytes())
                ))
            }
        }
    }

    /// pflag's FlagSet.Parse.
    fn parse(&mut self, args: &[String]) -> Result<(), String> {
        let mut i = 0;
        while i < args.len() {
            let s = &args[i];
            i += 1;
            if s.len() < 2 || !s.starts_with('-') {
                self.args.push(s.clone());
                continue;
            }
            if s.as_bytes()[1] == b'-' {
                if s.len() == 2 {
                    self.dash_at = Some(self.args.len());
                    self.args.extend(args[i..].iter().cloned());
                    return Ok(());
                }
                let name = &s[2..];
                if name.starts_with('-') || name.starts_with('=') {
                    return Err(format!("bad flag syntax: {s}"));
                }
                let (name, value) = match name.split_once('=') {
                    Some((n, v)) => (n, Some(v)),
                    None => (name, None),
                };
                let Some(idx) = self.lookup(name) else {
                    return Err(format!("unknown flag: --{name}"));
                };
                let v = match value {
                    Some(v) => v.to_string(),
                    None if self.flags[idx].flag.no_opt() => "true".to_string(),
                    None if i < args.len() => {
                        i += 1;
                        args[i - 1].clone()
                    }
                    None => return Err(format!("flag needs an argument: --{name}")),
                };
                self.set(idx, &v)?;
            } else {
                let mut shorts = &s[1..];
                while !shorts.is_empty() {
                    if shorts.starts_with("test.") {
                        break;
                    }
                    let c = shorts.as_bytes()[0];
                    let Some(idx) = self.lookup_short(c) else {
                        let ch = crate::json::decode_rune(shorts.as_bytes())
                            .map_or('\u{FFFD}', |(c, _)| c);
                        return Err(format!(
                            "unknown shorthand flag: {} in -{shorts}",
                            go_quote_rune(ch)
                        ));
                    };
                    let rest = &shorts[1..];
                    let v;
                    if rest.len() > 1 && rest.starts_with('=') {
                        v = rest[1..].to_string();
                        shorts = "";
                    } else if self.flags[idx].flag.no_opt() {
                        v = "true".to_string();
                        shorts = rest;
                    } else if !rest.is_empty() {
                        v = rest.to_string();
                        shorts = "";
                    } else if i < args.len() {
                        v = args[i].clone();
                        i += 1;
                        shorts = "";
                    } else {
                        return Err(format!(
                            "flag needs an argument: {} in -{shorts}",
                            go_quote_rune(c as char)
                        ));
                    }
                    self.set(idx, &v)?;
                }
            }
        }
        Ok(())
    }
}

fn initial_value(f: &Flag) -> Val {
    match f.kind {
        Kind::Str => Val::Str(f.def.clone()),
        Kind::Int => Val::Int(f.def.parse().unwrap_or(0)),
        Kind::Bool => Val::Bool(f.def == "true"),
        Kind::Float => Val::Float(f.def.parse().unwrap_or(0.0)),
        Kind::Slice => Val::Slice(Vec::new()),
    }
}

/// Go's `%q` for a rune.
fn go_quote_rune(c: char) -> String {
    let mut buf = [0u8; 4];
    let q = go_quote(c.encode_utf8(&mut buf).as_bytes());
    let inner = &q[1..q.len() - 1];
    let inner = if inner == "\\\"" {
        "\"".to_string()
    } else if inner == "'" {
        "\\'".to_string()
    } else {
        inner.to_string()
    };
    format!("'{inner}'")
}

/// What a command handler sees.
pub struct Ctx {
    pub args: Vec<String>,
    pub fs: FlagSet,
}

impl Ctx {
    fn state(&self, name: &str) -> &FlagState {
        let i = self
            .fs
            .lookup(name)
            .unwrap_or_else(|| panic!("flag {name} not defined"));
        &self.fs.flags[i]
    }
    pub fn has_flag(&self, name: &str) -> bool {
        self.fs.lookup(name).is_some()
    }
    pub fn changed(&self, name: &str) -> bool {
        self.fs
            .lookup(name)
            .is_some_and(|i| self.fs.flags[i].changed)
    }
    pub fn str(&self, name: &str) -> String {
        match &self.state(name).val {
            Val::Str(s) => s.clone(),
            _ => String::new(),
        }
    }
    pub fn int(&self, name: &str) -> i64 {
        match self.state(name).val {
            Val::Int(i) => i,
            _ => 0,
        }
    }
    pub fn bool(&self, name: &str) -> bool {
        matches!(self.state(name).val, Val::Bool(true))
    }
    pub fn float(&self, name: &str) -> f64 {
        match self.state(name).val {
            Val::Float(f) => f,
            _ => 0.0,
        }
    }
    pub fn slice(&self, name: &str) -> Vec<String> {
        match &self.state(name).val {
            Val::Slice(v) => v.clone(),
            _ => Vec::new(),
        }
    }
}

// ---------------------------------------------------------------- lookup

fn has_no_opt(merged: &[(Flag, bool)], name: &str) -> bool {
    merged.iter().any(|(f, _)| f.name == name && f.no_opt())
}

fn short_has_no_opt(merged: &[(Flag, bool)], name: &str) -> bool {
    let Some(&c) = name.as_bytes().first() else {
        return false;
    };
    merged.iter().any(|(f, _)| f.short == Some(c) && f.no_opt())
}

/// cobra's stripFlags (help flags are not yet defined at lookup time).
fn strip_flags(args: &[String], merged: &[(Flag, bool)]) -> Vec<String> {
    let mut commands = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let s = &args[i];
        i += 1;
        if s == "--" {
            break;
        }
        let long_val = s.starts_with("--") && !s.contains('=') && !has_no_opt(merged, &s[2..]);
        let short_val = s.starts_with('-')
            && !s.contains('=')
            && s.len() == 2
            && !short_has_no_opt(merged, &s[1..]);
        if long_val || short_val {
            if args.len() - i <= 1 {
                break;
            }
            i += 1;
            continue;
        }
        if !s.is_empty() && !s.starts_with('-') {
            commands.push(s.clone());
        }
    }
    commands
}

fn args_minus_first(args: &[String], x: &str, merged: &[(Flag, bool)]) -> Vec<String> {
    let mut pos = 0;
    while pos < args.len() {
        let s = &args[pos];
        if s == "--" {
            break;
        }
        let long_val = s.starts_with("--") && !s.contains('=') && !has_no_opt(merged, &s[2..]);
        let short_val = s.starts_with('-')
            && !s.contains('=')
            && s.len() == 2
            && !short_has_no_opt(merged, &s[1..]);
        if long_val || short_val {
            pos += 2;
            continue;
        }
        if !s.starts_with('-') && s == x {
            let mut out = args[..pos].to_vec();
            out.extend_from_slice(&args[pos + 1..]);
            return out;
        }
        pos += 1;
    }
    args.to_vec()
}

/// Levenshtein distance, case-insensitive, as cobra's `ld`.
fn ld(s: &str, t: &str) -> usize {
    let s: Vec<u8> = s.to_lowercase().into_bytes();
    let t: Vec<u8> = t.to_lowercase().into_bytes();
    let mut d = vec![vec![0usize; t.len() + 1]; s.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=t.len() {
        d[0][j] = j;
    }
    for j in 1..=t.len() {
        for i in 1..=s.len() {
            d[i][j] = if s[i - 1] == t[j - 1] {
                d[i - 1][j - 1]
            } else {
                d[i - 1][j].min(d[i][j - 1]).min(d[i - 1][j - 1]) + 1
            };
        }
    }
    d[s.len()][t.len()]
}

fn suggestions(c: &Cmd, typed: &str) -> String {
    let mut out = String::new();
    let lower = typed.to_lowercase();
    let names: Vec<&str> = c
        .subs
        .iter()
        .filter(|s| s.is_available(s.is_help_cmd))
        .filter(|s| ld(typed, s.name()) <= 2 || s.name().to_lowercase().starts_with(&lower))
        .map(Cmd::name)
        .collect();
    if !names.is_empty() {
        out.push_str("\n\nDid you mean this?\n");
        for n in names {
            out.push('\t');
            out.push_str(n);
            out.push('\n');
        }
    }
    out
}

/// cobra's Command.Find.
pub fn find<'a>(root: &'a Cmd, args: &[String]) -> (Chain<'a>, Vec<String>, Option<String>) {
    let mut chain = Chain { cmds: vec![root] };
    let mut cur_args = args.to_vec();
    loop {
        let merged = chain.merged(false);
        let stripped = strip_flags(&cur_args, &merged);
        let Some(next) = stripped.first() else { break };
        let Some(idx) = chain.cmd().find_next(next) else {
            break;
        };
        cur_args = args_minus_first(&cur_args, next, &merged);
        let sub = &chain.cmd().subs[idx];
        chain.cmds.push(sub);
    }
    let c = chain.cmd();
    let mut err = None;
    if c.args == Args::Legacy && !c.subs.is_empty() && !chain.has_parent() {
        let stripped = strip_flags(&cur_args, &chain.merged(false));
        if let Some(a) = stripped.first() {
            err = Some(format!(
                "unknown command {} for {}{}",
                go_quote(a.as_bytes()),
                go_quote(chain.path().as_bytes()),
                suggestions(c, a)
            ));
        }
    }
    (chain, cur_args, err)
}

fn validate_args(chain: &Chain, args: &[String]) -> Result<(), String> {
    match chain.cmd().args {
        Args::Legacy => Ok(()),
        Args::None => match args.first() {
            Some(a) => Err(format!(
                "unknown command {} for {}",
                go_quote(a.as_bytes()),
                go_quote(chain.path().as_bytes())
            )),
            None => Ok(()),
        },
        Args::Exact(n) if args.len() != n => {
            Err(format!("accepts {n} arg(s), received {}", args.len()))
        }
        Args::Max(n) if args.len() > n => Err(format!(
            "accepts at most {n} arg(s), received {}",
            args.len()
        )),
        Args::Min(n) if args.len() < n => Err(format!(
            "requires at least {n} arg(s), only received {}",
            args.len()
        )),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------- help

fn rpad(s: &str, n: usize) -> String {
    format!("{s:<n$}")
}

fn flag_usages(flags: &[&Flag]) -> String {
    let mut lines = Vec::new();
    let mut maxlen = 0;
    let mut sorted: Vec<&&Flag> = flags.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    for f in sorted {
        let mut line = match f.short {
            Some(c) => format!("  -{}, --{}", c as char, f.name),
            None => format!("      --{}", f.name),
        };
        let (varname, usage) = unquote_usage(f);
        if !varname.is_empty() {
            line.push(' ');
            line.push_str(&varname);
        }
        line.push('\0');
        maxlen = maxlen.max(line.len());
        line.push_str(&usage);
        if !f.default_is_zero() {
            if f.kind == Kind::Str {
                line.push_str(&format!(" (default {})", go_quote(f.def.as_bytes())));
            } else {
                line.push_str(&format!(" (default {})", f.def));
            }
        }
        lines.push(line);
    }
    let mut out = String::new();
    for line in lines {
        let sidx = line.find('\0').unwrap();
        out.push_str(&line[..sidx]);
        out.push(' ');
        out.push_str(&" ".repeat(maxlen - sidx));
        out.push(' ');
        out.push_str(&line[sidx + 1..].replace('\n', &format!("\n{}", " ".repeat(maxlen + 2))));
        out.push('\n');
    }
    out
}

fn unquote_usage(f: &Flag) -> (String, String) {
    let u = &f.usage;
    if let Some(i) = u.find('`')
        && let Some(j) = u[i + 1..].find('`')
    {
        let name = &u[i + 1..i + 1 + j];
        return (
            name.to_string(),
            format!("{}{}{}", &u[..i], name, &u[i + 2 + j..]),
        );
    }
    (f.type_name().to_string(), u.clone())
}

fn use_line(chain: &Chain) -> String {
    let c = chain.cmd();
    let mut s = if chain.has_parent() {
        format!("{} {}", chain.parent_path(), c.use_)
    } else {
        c.use_.clone()
    };
    if !c.no_flags_in_use_line && !s.contains("[flags]") {
        s.push_str(" [flags]");
    }
    s
}

fn name_padding(parent: &Cmd) -> usize {
    parent
        .subs
        .iter()
        .map(|s| s.name().len())
        .max()
        .unwrap_or(0)
        .max(11)
}

pub fn usage_string(chain: &Chain) -> String {
    let c = chain.cmd();
    let mut w = String::from("Usage:");
    if c.runnable() {
        w.push_str(&format!("\n  {}", use_line(chain)));
    }
    let avail = c.has_available_subs();
    if avail {
        w.push_str(&format!("\n  {} [command]", chain.path()));
    }
    if !c.aliases.is_empty() {
        w.push_str(&format!(
            "\n\nAliases:\n  {}",
            std::iter::once(c.name())
                .chain(c.aliases.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if avail {
        w.push_str("\n\nAvailable Commands:");
        let pad = name_padding(c);
        for s in c.sorted_subs() {
            if s.is_available(s.is_help_cmd) || s.name() == "help" {
                w.push_str(&format!("\n  {} {}", rpad(s.name(), pad), s.short));
            }
        }
    }
    let merged = chain.merged(true);
    let local: Vec<&Flag> = merged
        .iter()
        .filter(|(_, inh)| !inh)
        .map(|(f, _)| f)
        .collect();
    let inherited: Vec<&Flag> = merged
        .iter()
        .filter(|(_, inh)| *inh)
        .map(|(f, _)| f)
        .collect();
    if !local.is_empty() {
        w.push_str("\n\nFlags:\n");
        w.push_str(flag_usages(&local).trim_end());
    }
    if !inherited.is_empty() {
        w.push_str("\n\nGlobal Flags:\n");
        w.push_str(flag_usages(&inherited).trim_end());
    }
    if c.subs.iter().any(Cmd::is_help_topic) {
        w.push_str("\n\nAdditional help topics:");
        let path = chain.path();
        let pad = c
            .subs
            .iter()
            .map(|s| path.len() + 1 + s.name().len())
            .max()
            .unwrap_or(0)
            .max(11);
        for s in c.sorted_subs() {
            if s.is_help_topic() {
                w.push_str(&format!(
                    "\n  {} {}",
                    rpad(&format!("{path} {}", s.name()), pad),
                    s.short
                ));
            }
        }
    }
    if avail {
        w.push_str(&format!(
            "\n\nUse \"{} [command] --help\" for more information about a command.",
            chain.path()
        ));
    }
    w.push('\n');
    w
}

pub fn help_string(chain: &Chain) -> String {
    let c = chain.cmd();
    let text = if c.long.is_empty() { &c.short } else { &c.long };
    let text = text.trim_end();
    let mut out = String::new();
    if !text.is_empty() {
        out.push_str(text);
        out.push_str("\n\n");
    }
    if c.runnable() || !c.subs.is_empty() {
        out.push_str(&usage_string(chain));
    }
    out
}

fn print_out(s: &str) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(s.as_bytes());
    let _ = o.flush();
}

fn print_err(s: &str) {
    let _ = std::io::stderr().lock().write_all(s.as_bytes());
}

/// Go's `%#q` of a []string.
fn sharp_q_slice(args: &[String]) -> String {
    let parts: Vec<String> = args
        .iter()
        .map(|a| {
            let can_backquote = !a.contains('`')
                && !a.contains('\u{FEFF}')
                && a.chars().all(|c| c == '\t' || !(c < ' ' || c == '\u{7f}'));
            if can_backquote {
                format!("`{a}`")
            } else {
                go_quote(a.as_bytes())
            }
        })
        .collect();
    format!("[{}]", parts.join(" "))
}

// ---------------------------------------------------------------- execute

/// cobra's ExecuteC for the given root. Adds `help`, `completion` and, when
/// invoked, `__complete`.
pub fn execute(
    mut root: Cmd,
    args: Vec<String>,
    completion_scripts: &dyn Fn(&str, bool) -> String,
) -> Result<(), Error> {
    let root_name = root.name().to_string();
    let mut help = Cmd::new("help [command]", "Help about any command")
        .long(format!(
            "Help provides help for any command in the application.\nSimply type {root_name} help [path to command] for full details."
        ))
        .run(|_| Ok(()));
    help.valid_args_fn = ValidArgsFn::Help;
    help.is_help_cmd = true;
    root.subs.push(help);

    let mut complete = Cmd::new("__complete [command-line]", "Request shell completion choices for the specified command-line")
        .long("__complete is a special command that is used by the shell completion logic\nto request completion choices for the specified command-line.")
        .args(Args::Min(1))
        .run(|_| Ok(()));
    complete.aliases = vec!["__completeNoDesc".into()];
    complete.hidden = true;
    complete.disable_flag_parsing = true;
    complete.no_flags_in_use_line = true;
    root.subs.push(complete);
    let is_complete = {
        let (chain, _, err) = find(&root, &args);
        err.is_none() && chain.cmd().name() == "__complete"
    };
    if !is_complete {
        root.subs.pop();
    }
    root.subs.push(completion_cmd(&root_name));

    let (chain, flags, err) = find(&root, &args);
    if let Some(e) = err {
        return Err(Error::msg(e));
    }
    let c = chain.cmd();
    if c.name() == "__complete" && chain.cmds.len() == 2 {
        let called_nodesc = args.iter().any(|a| a == "__completeNoDesc")
            && strip_flags(
                &args,
                &chain.cmds[..1]
                    .iter()
                    .map(|c| {
                        c.flags
                            .iter()
                            .chain(&c.pflags)
                            .map(|f| (f.clone(), false))
                            .collect::<Vec<_>>()
                    })
                    .next()
                    .unwrap(),
            )
            .first()
            .map(String::as_str)
                == Some("__completeNoDesc");
        validate_args(&chain, &flags).map_err(Error::msg)?;
        run_complete(&root, &flags, called_nodesc);
        return Ok(());
    }

    let mut fs = FlagSet::new(chain.merged(true));
    if c.disable_flag_parsing {
        fs.args = flags.clone();
    } else {
        fs.parse(&flags).map_err(Error::msg)?;
    }
    let help_requested = !c.disable_flag_parsing
        && fs
            .flags
            .iter()
            .any(|f| f.flag.name == "help" && matches!(f.val, Val::Bool(true)));
    if help_requested || !c.runnable() {
        print_out(&help_string(&chain));
        return Ok(());
    }
    validate_args(&chain, &fs.args).map_err(Error::msg)?;
    let missing: Vec<&str> = fs
        .flags
        .iter()
        .filter(|f| f.flag.required && !f.changed)
        .map(|f| f.flag.name.as_str())
        .collect();
    if !missing.is_empty() {
        return Err(Error::msg(format!(
            "required flag(s) \"{}\" not set",
            missing.join("\", \"")
        )));
    }

    if c.is_help_cmd {
        let (target, _, e) = find(&root, &fs.args);
        if e.is_some() {
            print_err(&format!("Unknown help topic {}\n", sharp_q_slice(&fs.args)));
            print_err(&usage_string(&Chain { cmds: vec![&root] }));
        } else {
            print_out(&help_string(&target));
        }
        return Ok(());
    }
    if chain.cmds.len() == 3 && chain.cmds[1].name() == "completion" {
        let nodesc = fs
            .flags
            .iter()
            .any(|f| f.flag.name == "no-descriptions" && matches!(f.val, Val::Bool(true)));
        print_out(&completion_scripts(c.name(), !nodesc));
        return Ok(());
    }
    let mut ctx = Ctx {
        args: fs.args.clone(),
        fs,
    };
    (c.run.as_ref().unwrap())(&mut ctx)
}

fn completion_cmd(root: &str) -> Cmd {
    let no_desc = || {
        Flag::new(
            Kind::Bool,
            "no-descriptions",
            "disable completion descriptions",
        )
    };
    let leaf = |shell: &str, long: String| {
        let mut c = Cmd::new(
            shell,
            format!("Generate the autocompletion script for {shell}"),
        )
        .long(long)
        .args(Args::None)
        .flag(no_desc())
        .run(|_| Ok(()));
        c.valid_args_fn = ValidArgsFn::NoFile;
        c
    };
    let mut bash = leaf(
        "bash",
        format!(
            "Generate the autocompletion script for the bash shell.\n\nThis script depends on the 'bash-completion' package.\nIf it is not installed already, you can install it via your OS's package manager.\n\nTo load completions in your current shell session:\n\n\tsource <({root} completion bash)\n\nTo load completions for every new session, execute once:\n\n#### Linux:\n\n\t{root} completion bash > /etc/bash_completion.d/{root}\n\n#### macOS:\n\n\t{root} completion bash > $(brew --prefix)/etc/bash_completion.d/{root}\n\nYou will need to start a new shell for this setup to take effect.\n"
        ),
    );
    bash.no_flags_in_use_line = true;
    let zsh = leaf(
        "zsh",
        format!(
            "Generate the autocompletion script for the zsh shell.\n\nIf shell completion is not already enabled in your environment you will need\nto enable it.  You can execute the following once:\n\n\techo \"autoload -U compinit; compinit\" >> ~/.zshrc\n\nTo load completions in your current shell session:\n\n\tsource <({root} completion zsh)\n\nTo load completions for every new session, execute once:\n\n#### Linux:\n\n\t{root} completion zsh > \"${{fpath[1]}}/_{root}\"\n\n#### macOS:\n\n\t{root} completion zsh > $(brew --prefix)/share/zsh/site-functions/_{root}\n\nYou will need to start a new shell for this setup to take effect.\n"
        ),
    );
    let fish = leaf(
        "fish",
        format!(
            "Generate the autocompletion script for the fish shell.\n\nTo load completions in your current shell session:\n\n\t{root} completion fish | source\n\nTo load completions for every new session, execute once:\n\n\t{root} completion fish > ~/.config/fish/completions/{root}.fish\n\nYou will need to start a new shell for this setup to take effect.\n"
        ),
    );
    let ps = leaf(
        "powershell",
        format!(
            "Generate the autocompletion script for powershell.\n\nTo load completions in your current shell session:\n\n\t{root} completion powershell | Out-String | Invoke-Expression\n\nTo load completions for every new session, add the output of the above command\nto your powershell profile.\n"
        ),
    );
    let mut c = Cmd::new("completion", "Generate the autocompletion script for the specified shell")
        .long(format!("Generate the autocompletion script for {root} for the specified shell.\nSee each sub-command's help for details on how to use the generated script.\n"))
        .args(Args::None)
        .sub(bash)
        .sub(zsh)
        .sub(fish)
        .sub(ps);
    c.valid_args_fn = ValidArgsFn::NoFile;
    c
}

// ---------------------------------------------------------------- completion

const DIR_NO_SPACE: u32 = 2;
const DIR_NO_FILE: u32 = 4;

fn directive_string(d: u32) -> String {
    let names = [
        (1, "ShellCompDirectiveError"),
        (2, "ShellCompDirectiveNoSpace"),
        (4, "ShellCompDirectiveNoFileComp"),
        (8, "ShellCompDirectiveFilterFileExt"),
        (16, "ShellCompDirectiveFilterDirs"),
        (32, "ShellCompDirectiveKeepOrder"),
    ];
    let v: Vec<&str> = names
        .iter()
        .filter(|(b, _)| d & b != 0)
        .map(|(_, n)| *n)
        .collect();
    if v.is_empty() {
        "ShellCompDirectiveDefault".into()
    } else {
        v.join(", ")
    }
}

fn comp_error(msg: &str) {
    let msg = format!("[Debug] [Error] {msg}\n");
    if let Some(path) = std::env::var_os("BASH_COMP_DEBUG_FILE").filter(|p| !p.is_empty())
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
    {
        let _ = f.write_all(msg.as_bytes());
    }
    print_err(&msg);
}

fn go_fmt_slice(v: &[String]) -> String {
    format!("[{}]", v.join(" "))
}

fn run_complete(root: &Cmd, args: &[String], called_nodesc: bool) {
    let (comps, directive, err) = get_completions(root, args);
    if let Some(e) = err {
        comp_error(&e);
    }
    let mut no_desc = called_nodesc;
    if !no_desc {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let name = root
            .name()
            .to_uppercase()
            .chars()
            .map(|c| {
                if c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let v = env(&format!("{name}_COMPLETION_DESCRIPTIONS"))
            .or_else(|| env("COBRA_COMPLETION_DESCRIPTIONS"));
        if let Some(Ok(b)) = v.map(|v| parse_go_bool(&v)) {
            no_desc = !b;
        }
    }
    let mut out = String::new();
    for comp in comps {
        let mut c = comp.as_str();
        if no_desc {
            c = c.split('\t').next().unwrap();
        }
        c = c.split('\n').next().unwrap();
        out.push_str(c.trim());
        out.push('\n');
    }
    out.push_str(&format!(":{directive}\n"));
    print_out(&out);
    print_err(&format!(
        "Completion ended with directive: {}\n",
        directive_string(directive)
    ));
}

fn flag_name_completions(f: &Flag, to_complete: &str) -> Vec<String> {
    let mut out = Vec::new();
    let long = format!("--{}", f.name);
    if long.starts_with(to_complete) {
        out.push(format!("{long}\t{}", f.usage));
    }
    if let Some(c) = f.short {
        let s = format!("-{}", c as char);
        if s.starts_with(to_complete) {
            out.push(format!("{s}\t{}", f.usage));
        }
    }
    out
}

fn sorted_states(fs: &FlagSet, inherited: bool) -> Vec<&FlagState> {
    let mut v: Vec<&FlagState> = fs
        .flags
        .iter()
        .filter(|f| f.inherited == inherited)
        .collect();
    v.sort_by(|a, b| a.flag.name.cmp(&b.flag.name));
    v
}

fn complete_required(fs: &FlagSet, to_complete: &str) -> Vec<String> {
    let mut out = Vec::new();
    for inh in [true, false] {
        for st in sorted_states(fs, inh) {
            if st.flag.required && !st.changed {
                out.extend(flag_name_completions(&st.flag, to_complete));
            }
        }
    }
    out
}

fn is_flag_arg(a: &str) -> bool {
    (a.len() >= 3 && a.starts_with("--"))
        || (a.len() >= 2 && a.starts_with('-') && !a.starts_with("--"))
}

fn get_completions(root: &Cmd, args: &[String]) -> (Vec<String>, u32, Option<String>) {
    let to_complete = args[args.len() - 1].clone();
    let trimmed = &args[..args.len() - 1];
    let (chain, final_args, err) = find(root, trimmed);
    if err.is_some() {
        return (
            Vec::new(),
            0,
            Some(format!(
                "unable to find a command for arguments: {}",
                go_fmt_slice(trimmed)
            )),
        );
    }
    let c = chain.cmd();
    let merged = chain.merged(true);
    let mut final_args = final_args;
    let mut to_complete = to_complete;

    // checkIfFlagCompletion
    let mut flag: Option<Flag> = None;
    let mut flag_err: Option<(bool, String)> = None; // (is flagCompError, message)
    if !c.disable_flag_parsing {
        let orig_args = final_args.clone();
        let orig_last = to_complete.clone();
        let mut flag_name = String::new();
        let mut with_equal = false;
        let mut trimmed_args = final_args.clone();
        let mut normal_flag = false;
        if to_complete.starts_with('-') {
            if let Some(idx) = to_complete.find('=') {
                flag_name = if to_complete[..idx].starts_with("--") {
                    to_complete[2..idx].to_string()
                } else {
                    to_complete[idx - 1..idx].to_string()
                };
                to_complete = to_complete[idx + 1..].to_string();
                with_equal = true;
            } else {
                normal_flag = true;
            }
        }
        if !normal_flag {
            if flag_name.is_empty()
                && let Some(prev) = final_args.last()
                && is_flag_arg(prev)
                && !prev.contains('=')
            {
                flag_name = if prev.starts_with("--") {
                    prev[2..].to_string()
                } else {
                    prev[prev.len() - 1..].to_string()
                };
                trimmed_args.pop();
            }
            if !flag_name.is_empty() {
                let found = if flag_name.len() == 1 {
                    merged
                        .iter()
                        .find(|(f, _)| f.short == Some(flag_name.as_bytes()[0]))
                        .map(|(f, _)| f.clone())
                } else {
                    merged
                        .iter()
                        .find(|(f, _)| f.name == flag_name)
                        .map(|(f, _)| f.clone())
                };
                match found {
                    None => {
                        trimmed_args = orig_args;
                        to_complete = orig_last;
                        flag_err = Some((
                            true,
                            format!(
                                "subcommand '{}' does not support flag '{}'",
                                c.name(),
                                flag_name
                            ),
                        ));
                    }
                    Some(f) => {
                        if !with_equal && f.no_opt() {
                            trimmed_args = orig_args;
                        } else {
                            flag = Some(f);
                        }
                    }
                }
            }
            final_args = trimmed_args;
        }
    }

    let mut flag_completion = true;
    let mut fs = FlagSet::new(merged.clone());
    if !c.disable_flag_parsing {
        let mut probe = FlagSet::new(merged.clone());
        let mut with_dash = final_args.clone();
        with_dash.push("--".into());
        let _ = probe.parse(&with_dash);
        let new_count = probe.args.len();
        if let Err(e) = fs.parse(&final_args) {
            return (
                Vec::new(),
                0,
                Some(format!(
                    "Error while parsing flags from args {}: {e}",
                    go_fmt_slice(&final_args)
                )),
            );
        }
        if new_count > fs.args.len() {
            flag_completion = false;
        }
    } else {
        fs.args = final_args.clone();
    }
    if let Some((is_comp_err, msg)) = flag_err
        && (!is_comp_err || flag_completion)
    {
        return (Vec::new(), 0, Some(msg));
    }
    if !c.disable_flag_parsing && fs.flags.iter().any(|f| f.flag.name == "help" && f.changed) {
        return (Vec::new(), DIR_NO_FILE, None);
    }
    let final_args = if c.disable_flag_parsing {
        final_args
    } else {
        fs.args.clone()
    };

    let mut comps = Vec::new();
    let mut directive;
    if flag.is_none()
        && to_complete.starts_with('-')
        && !to_complete.contains('=')
        && flag_completion
    {
        comps = complete_required(&fs, &to_complete);
        if comps.is_empty() {
            for inh in [true, false] {
                for st in sorted_states(&fs, inh) {
                    if !st.changed || st.flag.kind == Kind::Slice {
                        comps.extend(flag_name_completions(&st.flag, &to_complete));
                    }
                }
            }
        }
        directive = DIR_NO_FILE;
        if comps.len() == 1 && comps[0].ends_with('=') {
            directive = DIR_NO_SPACE;
        }
        if !c.disable_flag_parsing {
            return (comps, directive, None);
        }
    } else {
        directive = 0;
        if flag.is_none() {
            let local_changed = fs.flags.iter().any(|f| {
                !f.inherited && f.changed && !c.pflags.iter().any(|p| p.name == f.flag.name)
            });
            if final_args.is_empty() && !local_changed {
                for s in c.sorted_subs() {
                    if s.is_available(s.is_help_cmd) || s.is_help_cmd {
                        if s.name().starts_with(to_complete.as_str()) {
                            comps.push(format!("{}\t{}", s.name(), s.short));
                        }
                        directive = DIR_NO_FILE;
                    }
                }
            }
            comps.extend(complete_required(&fs, &to_complete));
        }
    }
    let use_fn = if flag.is_some() && flag_completion {
        ValidArgsFn::None
    } else {
        c.valid_args_fn
    };
    match use_fn {
        ValidArgsFn::None => {}
        ValidArgsFn::NoFile => directive = DIR_NO_FILE,
        ValidArgsFn::Help => {
            let (target, _, e) = find(root, &final_args);
            if e.is_none() {
                let t = target.cmd();
                for s in t.sorted_subs() {
                    if (s.is_available(s.is_help_cmd) || s.is_help_cmd)
                        && s.name().starts_with(to_complete.as_str())
                    {
                        comps.push(format!("{}\t{}", s.name(), s.short));
                    }
                }
            }
            directive = DIR_NO_FILE;
        }
    }
    (comps, directive, None)
}
