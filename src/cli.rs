use crate::{commands, error::Error};
use clap::{Arg, ArgAction, ArgMatches, Command, builder::BoolishValueParser, parser::ValueSource};
use clap_complete::{Generator, Shell};
use std::sync::Arc;

pub fn command(usage: impl AsRef<str>, about: impl Into<String>) -> Command {
    let mut words = usage.as_ref().split_whitespace();
    let mut cmd = Command::new(words.next().unwrap().to_owned()).about(about.into());
    for word in words {
        let name = word.trim_matches(['<', '>', '[', ']']);
        cmd = cmd.arg(Arg::new(name.to_owned()).required(word.starts_with('<')));
    }
    cmd
}

pub fn flag(name: &str, help: impl Into<String>) -> Arg {
    Arg::new(name.to_owned())
        .long(name.to_owned())
        .help(help.into())
}

pub fn integer(name: &str, help: impl Into<String>) -> Arg {
    flag(name, help)
        .allow_negative_numbers(true)
        .value_parser(clap::value_parser!(i64))
}

pub fn boolean(name: &str, help: impl Into<String>) -> Arg {
    flag(name, help)
        .num_args(0..=1)
        .require_equals(true)
        .default_missing_value("true")
        .value_parser(BoolishValueParser::new())
}

pub fn list_flag(name: &str, help: impl Into<String>) -> Arg {
    flag(name, help)
        .action(ArgAction::Append)
        .value_parser(|s: &str| {
            let mut record = csv::StringRecord::new();
            csv::ReaderBuilder::new()
                .has_headers(false)
                .from_reader(s.as_bytes())
                .read_record(&mut record)?;
            Ok::<_, csv::Error>(record)
        })
}

pub struct Ctx<'a> {
    pub args: Vec<String>,
    matches: &'a ArgMatches,
}

impl Ctx<'_> {
    pub fn changed(&self, name: &str) -> bool {
        self.matches.value_source(name) == Some(ValueSource::CommandLine)
    }
    pub fn value<T: Clone + Send + Sync + Default + 'static>(&self, name: &str) -> T {
        self.matches.get_one::<T>(name).cloned().unwrap_or_default()
    }
    pub fn str(&self, name: &str) -> String {
        self.value(name)
    }
    pub fn slice(&self, name: &str) -> Vec<String> {
        self.matches
            .get_many::<csv::StringRecord>(name)
            .into_iter()
            .flatten()
            .flatten()
            .map(str::to_owned)
            .collect()
    }
}

type Action = dyn Fn(&Ctx) -> Result<(), Error> + Send + Sync;
#[derive(Clone)]
struct Handler(Arc<Action>);
impl std::fmt::Debug for Handler {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Handler")
    }
}
impl clap::builder::CommandExt for Handler {}

pub trait Run {
    fn run(self, action: impl Fn(&Ctx) -> Result<(), Error> + Send + Sync + 'static) -> Command;
}
impl Run for Command {
    fn run(self, action: impl Fn(&Ctx) -> Result<(), Error> + Send + Sync + 'static) -> Command {
        self.add(Handler(Arc::new(action)))
    }
}

pub fn execute() -> Result<(), Error> {
    let first = std::env::args_os().nth(1);
    let mut root = commands::root_for_first_arg(first.as_deref().and_then(|s| s.to_str()))
        .subcommand(commands::tui_cmd());
    let matches = match root.try_get_matches_from_mut(std::env::args_os()) {
        Ok(matches) => matches,
        Err(e) if !e.use_stderr() => return Ok(e.print()?),
        Err(e) => return Err(Error::msg(e.to_string().trim_end())),
    };
    let mut cmd = &mut root;
    let mut matches = &matches;
    while let Some((name, child)) = matches.subcommand() {
        cmd = cmd.find_subcommand_mut(name).unwrap();
        matches = child;
    }
    let Some(handler) = cmd.get::<Handler>() else {
        return Ok(cmd.print_long_help()?);
    };
    let args = cmd
        .get_positionals()
        .filter_map(|arg| matches.get_one::<String>(arg.get_id().as_str()).cloned())
        .collect();
    (handler.0)(&Ctx { args, matches })
}

fn without_descriptions(cmd: Command) -> Command {
    cmd.about(None)
        .long_about(None)
        .mut_args(|a| a.help(None))
        .mut_subcommands(without_descriptions)
}

fn generate(shell: Shell, no_descriptions: bool) -> Result<(), Error> {
    let mut root = commands::root_for_first_arg(None);
    if no_descriptions {
        root = without_descriptions(root);
    }
    root.build();
    Ok(shell.try_generate(&root, &mut std::io::stdout().lock())?)
}

pub fn completion_cmd() -> Command {
    let root = "interloom";
    let leaf = |shell: Shell, long: String| {
        command(
            shell.to_string(),
            format!("Generate the autocompletion script for {shell}"),
        )
        .long_about(long)
        .arg(boolean(
            "no-descriptions",
            "disable completion descriptions",
        ))
        .run(move |ctx| generate(shell, ctx.value("no-descriptions")))
    };
    let bash = leaf(
        Shell::Bash,
        format!(
            "Generate the autocompletion script for the bash shell.\n\nThis script depends on the 'bash-completion' package.\nIf it is not installed already, you can install it via your OS's package manager.\n\nTo load completions in your current shell session:\n\n\tsource <({root} completion bash)\n\nTo load completions for every new session, execute once:\n\n#### Linux:\n\n\t{root} completion bash > /etc/bash_completion.d/{root}\n\n#### macOS:\n\n\t{root} completion bash > $(brew --prefix)/etc/bash_completion.d/{root}\n\nYou will need to start a new shell for this setup to take effect.\n"
        ),
    );
    let zsh = leaf(
        Shell::Zsh,
        format!(
            "Generate the autocompletion script for the zsh shell.\n\nIf shell completion is not already enabled in your environment you will need\nto enable it.  You can execute the following once:\n\n\techo \"autoload -U compinit; compinit\" >> ~/.zshrc\n\nTo load completions in your current shell session:\n\n\tsource <({root} completion zsh)\n\nTo load completions for every new session, execute once:\n\n#### Linux:\n\n\t{root} completion zsh > \"${{fpath[1]}}/_{root}\"\n\n#### macOS:\n\n\t{root} completion zsh > $(brew --prefix)/share/zsh/site-functions/_{root}\n\nYou will need to start a new shell for this setup to take effect.\n"
        ),
    );
    let fish = leaf(
        Shell::Fish,
        format!(
            "Generate the autocompletion script for the fish shell.\n\nTo load completions in your current shell session:\n\n\t{root} completion fish | source\n\nTo load completions for every new session, execute once:\n\n\t{root} completion fish > ~/.config/fish/completions/{root}.fish\n\nYou will need to start a new shell for this setup to take effect.\n"
        ),
    );
    let ps = leaf(
        Shell::PowerShell,
        format!(
            "Generate the autocompletion script for powershell.\n\nTo load completions in your current shell session:\n\n\t{root} completion powershell | Out-String | Invoke-Expression\n\nTo load completions for every new session, add the output of the above command\nto your powershell profile.\n"
        ),
    );
    command("completion", "Generate the autocompletion script for the specified shell")
        .long_about(format!("Generate the autocompletion script for {root} for the specified shell.\nSee each sub-command's help for details on how to use the generated script.\n"))
        .subcommand(bash)
        .subcommand(zsh)
        .subcommand(fish)
        .subcommand(ps)
}

#[test]
fn command_tree_is_valid() {
    commands::root_for_first_arg(None)
        .subcommand(commands::tui_cmd())
        .debug_assert();
}
