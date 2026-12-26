//! Hand-written command line parser and help text.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

/// Global options accepted before or after the command.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct GlobalOptions {
    /// Explicit workspace start directory.
    pub workspace: Option<PathBuf>,
    /// Single JSON envelope output.
    pub json: bool,
    /// Disable colors in human-readable output.
    pub no_color: bool,
    /// Suppress progress and non-error hints.
    pub quiet: bool,
    /// Write diagnostics to stderr.
    pub verbose: bool,
}

/// Command names of the MVP1 CLI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CommandName {
    /// Initialize or complete a workspace.
    Init,
    /// Open a document in the terminal interface.
    Open,
    /// Search indexed document text.
    Search,
    /// Find documents by file name or path.
    Find,
    /// Report workspace and index status.
    Status,
}

impl CommandName {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "init" => Some(Self::Init),
            "open" => Some(Self::Open),
            "search" => Some(Self::Search),
            "find" => Some(Self::Find),
            "status" => Some(Self::Status),
            _ => None,
        }
    }

    /// Stable command name used in the JSON envelope.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Init => "init",
            Self::Open => "open",
            Self::Search => "search",
            Self::Find => "find",
            Self::Status => "status",
        }
    }
}

impl fmt::Display for CommandName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Command {
    /// Envelope command name, or `None` for help and version.
    pub(crate) fn name(&self) -> Option<&'static str> {
        match self {
            Self::Init => Some("init"),
            Self::Open(_) => Some("open"),
            Self::Search(_) => Some("search"),
            Self::Find(_) => Some("find"),
            Self::Status => Some("status"),
            Self::Help(_) | Self::Version => None,
        }
    }
}

/// Pane selector accepted by `open --pane`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PaneArg {
    /// Navigation pane.
    Nav,
    /// Document pane (default).
    Document,
    /// Context pane.
    Context,
}

impl PaneArg {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "nav" => Some(Self::Nav),
            "document" => Some(Self::Document),
            "context" => Some(Self::Context),
            _ => None,
        }
    }
}

/// Arguments of `open`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct OpenArgs {
    /// Document path relative to the workspace.
    pub path: String,
    /// Initial focus pane.
    pub pane: PaneArg,
}

/// Arguments of `search`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SearchArgs {
    /// Full-text query.
    pub query: String,
    /// Page size before the welcome limit check.
    pub limit: u32,
    /// Normalized path prefix, or `None` for the whole workspace.
    pub path: Option<String>,
}

/// Arguments of `find`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FindArgs {
    /// File name or path pattern.
    pub pattern: String,
    /// Page size before the welcome limit check.
    pub limit: u32,
    /// Normalized path prefix, or `None` for the whole workspace.
    pub path: Option<String>,
}

/// Parsed command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Command {
    /// Initialize or complete a workspace.
    Init,
    /// Open a document in the terminal interface.
    Open(OpenArgs),
    /// Search indexed document text.
    Search(SearchArgs),
    /// Find documents by file name or path.
    Find(FindArgs),
    /// Report workspace and index status.
    Status,
    /// Show general or command help.
    Help(Option<CommandName>),
    /// Print the program version.
    Version,
}

/// Parsed arguments and global options.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Parsed {
    pub global: GlobalOptions,
    pub command: Command,
}

/// Failure while parsing the command line.
#[derive(Clone, Debug, Default, Eq, PartialEq, thiserror::Error)]
#[error("{message}")]
pub(crate) struct UsageError {
    message: String,
}

impl UsageError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Parses arguments without the program name.
pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Parsed, UsageError> {
    let tokens = args
        .into_iter()
        .map(|arg| {
            arg.into_string()
                .map_err(|_| UsageError::new("arguments must be valid UTF-8"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let saw_any = !tokens.is_empty();
    let mut tokens = tokens.into_iter().peekable();

    let mut global = GlobalOptions::default();
    let mut command_name = None;
    let mut help = false;
    let mut version = false;
    let mut json_stream = false;
    let mut options_done = false;
    let mut pane = None;
    let mut limit = None;
    let mut path = None;
    let mut positionals = Vec::new();

    while let Some(text) = tokens.next() {
        if options_done {
            if command_name.is_none() {
                command_name = Some(parse_command(&text)?);
            } else {
                positionals.push(text);
            }
            continue;
        }
        if text == "--" {
            options_done = true;
            continue;
        }
        if let Some(rest) = text.strip_prefix("--") {
            let (name, inline) = rest
                .split_once('=')
                .map_or((rest, None), |(name, value)| (name, Some(value)));
            match name {
                "help" => {
                    reject_inline("--help", inline)?;
                    help = true;
                }
                "version" => {
                    reject_inline("--version", inline)?;
                    version = true;
                }
                "json" => {
                    reject_inline("--json", inline)?;
                    global.json = true;
                }
                "no-color" => {
                    reject_inline("--no-color", inline)?;
                    global.no_color = true;
                }
                "quiet" => {
                    reject_inline("--quiet", inline)?;
                    global.quiet = true;
                }
                "verbose" => {
                    reject_inline("--verbose", inline)?;
                    global.verbose = true;
                }
                "json-stream" => {
                    reject_inline("--json-stream", inline)?;
                    json_stream = true;
                }
                "workspace" => {
                    let value = take_value(&mut tokens, inline, "--workspace")?;
                    global.workspace = Some(PathBuf::from(value));
                }
                "pane" => {
                    require_command(command_name, "--pane", &[CommandName::Open])?;
                    let value = take_value(&mut tokens, inline, "--pane")?;
                    pane = Some(PaneArg::parse(&value).ok_or_else(|| {
                        UsageError::new(format!(
                            "invalid --pane '{value}': expected nav, document, or context"
                        ))
                    })?);
                }
                "limit" => {
                    require_command(
                        command_name,
                        "--limit",
                        &[CommandName::Search, CommandName::Find],
                    )?;
                    let value = take_value(&mut tokens, inline, "--limit")?;
                    limit = Some(parse_limit(&value)?);
                }
                "path" => {
                    require_command(
                        command_name,
                        "--path",
                        &[CommandName::Search, CommandName::Find],
                    )?;
                    path = Some(take_value(&mut tokens, inline, "--path")?);
                }
                _ => return Err(UsageError::new(format!("unknown option: --{name}"))),
            }
        } else if text.starts_with('-') && text.len() > 1 {
            match text.as_str() {
                "-h" => help = true,
                "-V" => version = true,
                _ => return Err(UsageError::new(format!("unknown option: {text}"))),
            }
        } else if command_name.is_none() {
            command_name = Some(parse_command(&text)?);
        } else {
            positionals.push(text);
        }
    }

    if help {
        return Ok(Parsed {
            global,
            command: Command::Help(command_name),
        });
    }
    if version {
        return Ok(Parsed {
            global,
            command: Command::Version,
        });
    }
    if json_stream {
        if global.json {
            return Err(UsageError::new(
                "--json and --json-stream cannot be combined",
            ));
        }
        return Err(UsageError::new("--json-stream is not supported in MVP1"));
    }

    let Some(name) = command_name else {
        if !saw_any {
            return Ok(Parsed {
                global,
                command: Command::Help(None),
            });
        }
        return Err(UsageError::new("missing command"));
    };

    let command = match name {
        CommandName::Init => {
            ensure_no_positionals(name, &positionals)?;
            Command::Init
        }
        CommandName::Status => {
            ensure_no_positionals(name, &positionals)?;
            Command::Status
        }
        CommandName::Open => {
            if global.json {
                return Err(UsageError::new("--json cannot be used with open"));
            }
            let path = single_positional(name, "path", positionals)?;
            Command::Open(OpenArgs {
                path,
                pane: pane.unwrap_or(PaneArg::Document),
            })
        }
        CommandName::Search => {
            let query = single_positional(name, "query", positionals)?;
            Command::Search(SearchArgs {
                query,
                limit: limit.unwrap_or(20),
                path,
            })
        }
        CommandName::Find => {
            let pattern = single_positional(name, "pattern", positionals)?;
            Command::Find(FindArgs {
                pattern,
                limit: limit.unwrap_or(50),
                path,
            })
        }
    };
    Ok(Parsed { global, command })
}

fn parse_command(value: &str) -> Result<CommandName, UsageError> {
    CommandName::parse(value).ok_or_else(|| UsageError::new(format!("unknown command: {value}")))
}

fn reject_inline(option: &str, inline: Option<&str>) -> Result<(), UsageError> {
    if inline.is_some() {
        Err(UsageError::new(format!(
            "option {option} does not take a value"
        )))
    } else {
        Ok(())
    }
}

fn take_value(
    tokens: &mut std::iter::Peekable<impl Iterator<Item = String>>,
    inline: Option<&str>,
    option: &str,
) -> Result<String, UsageError> {
    if let Some(value) = inline {
        return Ok(value.to_owned());
    }
    tokens
        .next()
        .ok_or_else(|| UsageError::new(format!("missing value for {option}")))
}

fn require_command(
    command: Option<CommandName>,
    option: &str,
    allowed: &[CommandName],
) -> Result<(), UsageError> {
    match command {
        Some(name) if allowed.contains(&name) => Ok(()),
        Some(name) => Err(UsageError::new(format!(
            "option {option} is not valid for {name}"
        ))),
        None => Err(UsageError::new(format!(
            "option {option} must follow a command"
        ))),
    }
}

fn parse_limit(value: &str) -> Result<u32, UsageError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid_limit(value));
    }
    value
        .parse::<u32>()
        .ok()
        .filter(|limit| *limit > 0)
        .ok_or_else(|| invalid_limit(value))
}

fn invalid_limit(value: &str) -> UsageError {
    UsageError::new(format!(
        "invalid --limit '{value}': expected a positive integer"
    ))
}

fn ensure_no_positionals(name: CommandName, positionals: &[String]) -> Result<(), UsageError> {
    if let Some(extra) = positionals.first() {
        Err(UsageError::new(format!(
            "unexpected argument '{extra}' for {name}"
        )))
    } else {
        Ok(())
    }
}

fn single_positional(
    name: CommandName,
    what: &str,
    mut positionals: Vec<String>,
) -> Result<String, UsageError> {
    if positionals.is_empty() {
        return Err(UsageError::new(format!("missing <{what}> for {name}")));
    }
    if positionals.len() > 1 {
        let extra = &positionals[1];
        return Err(UsageError::new(format!(
            "unexpected argument '{extra}' for {name}"
        )));
    }
    Ok(positionals.remove(0))
}

/// Returns the general or command help text.
pub(crate) fn help_text(command: Option<CommandName>) -> String {
    match command {
        None => general_help(),
        Some(name) => command_help(name),
    }
}

fn general_help() -> String {
    format!(
        r#"mdctrl {}
MVP1 commands for the reading and search workflow (target branch: mvp/1-reading-search)

Usage: mdctrl [global options] <command> [command options] [arguments]

Commands:
  init      Initialize or complete a workspace
  open      Open a document in the terminal interface
  search    Search indexed document text
  find      Find documents by file name or path
  status    Report workspace and index status

Global options:
  --workspace <dir>  Workspace start directory (default: current directory)
  --json             Print one JSON envelope (not allowed with open)
  --no-color         Disable colors in human-readable output
  --quiet            Suppress progress and non-error hints
  --verbose          Write diagnostics to stderr
  --help, -h         Show help; use `mdctrl <command> --help` for command help
  --version, -V      Print the version

Run `mdctrl <command> --help` for command-specific usage.
"#,
        env!("CARGO_PKG_VERSION")
    )
}

fn command_help(name: CommandName) -> String {
    let body = match name {
        CommandName::Init => {
            r#"Usage: mdctrl init [--workspace <dir>] [--json]

Initialize or complete a workspace at --workspace or the current directory.
Existing files are kept byte for byte; missing items are created.

Command options:
  --workspace <dir>  Workspace root to initialize
  --json             Print one JSON envelope
"#
        }
        CommandName::Open => {
            r#"Usage: mdctrl open <path> [--pane <pane>] [global options]

Open a document in the terminal interface. --json is not allowed.

Arguments:
  <path>             Document path relative to the workspace

Command options:
  --pane <pane>      nav | document | context (default: document)
"#
        }
        CommandName::Search => {
            r#"Usage: mdctrl search <query> [--limit <n>] [--path <prefix>] [--json]

Search indexed document text; the server controls tokenization and order.
`--path docs` matches `docs/a.md` and `docs-old/b.md`; `--path docs/` matches only
documents under `docs/`.

Command options:
  --limit <n>        Positive result count (default: 20)
  --path <prefix>    Workspace-relative path prefix
"#
        }
        CommandName::Find => {
            r#"Usage: mdctrl find <pattern> [--limit <n>] [--path <prefix>] [--json]

Find documents by file name or path using the search index.
`--path docs` and `--path docs/` follow the same prefix rules as search.

Command options:
  --limit <n>        Positive result count (default: 50)
  --path <prefix>    Workspace-relative path prefix
"#
        }
        CommandName::Status => {
            r#"Usage: mdctrl status [--workspace <dir>] [--json]

Report workspace and index status without changing workspace files.
"#
        }
    };
    let globals = r#"Global options:
  --workspace <dir>  Workspace start directory (default: current directory)
  --json             Print one JSON envelope (not allowed with open)
  --no-color         Disable colors in human-readable output
  --quiet            Suppress progress and non-error hints
  --verbose          Write diagnostics to stderr
  --help, -h         Show this help
  --version, -V      Print the version
"#;
    format!(
        "mdctrl {}\nMVP1 command (target branch: mvp/1-reading-search)\n\n{body}\n{globals}",
        env!("CARGO_PKG_VERSION")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(args: &[&str]) -> Result<Parsed, UsageError> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn no_arguments_and_help_show_help() {
        assert_eq!(parse_args(&[]).unwrap().command, Command::Help(None));
        assert_eq!(
            parse_args(&["--help"]).unwrap().command,
            Command::Help(None)
        );
        assert_eq!(parse_args(&["-h"]).unwrap().command, Command::Help(None));
        assert_eq!(
            parse_args(&["search", "--help"]).unwrap().command,
            Command::Help(Some(CommandName::Search))
        );
        assert!(general_help().contains("mvp/1-reading-search"));
        assert!(command_help(CommandName::Search).contains("--path docs/"));
    }

    #[test]
    fn version_is_global_and_does_not_need_a_command() {
        assert_eq!(
            parse_args(&["--version"]).unwrap().command,
            Command::Version
        );
        assert_eq!(parse_args(&["-V"]).unwrap().command, Command::Version);
    }

    #[test]
    fn global_options_work_before_and_after_the_command() {
        let parsed = parse_args(&[
            "--workspace",
            "docs",
            "search",
            "rust",
            "--json",
            "--quiet",
            "--path",
            "docs/",
        ])
        .unwrap();
        assert_eq!(parsed.global.workspace, Some(PathBuf::from("docs")));
        assert!(parsed.global.json);
        assert!(parsed.global.quiet);
        assert_eq!(
            parsed.command,
            Command::Search(SearchArgs {
                query: "rust".to_owned(),
                limit: 20,
                path: Some("docs/".to_owned()),
            })
        );
    }

    #[test]
    fn inline_values_are_accepted_for_value_options() {
        let parsed =
            parse_args(&["find", "readme", "--limit=5", "--path=docs/MVP1", "--json"]).unwrap();
        assert_eq!(
            parsed.command,
            Command::Find(FindArgs {
                pattern: "readme".to_owned(),
                limit: 5,
                path: Some("docs/MVP1".to_owned()),
            })
        );
    }

    #[test]
    fn double_dash_stops_option_parsing() {
        let parsed = parse_args(&["search", "--", "--json"]).unwrap();
        assert_eq!(
            parsed.command,
            Command::Search(SearchArgs {
                query: "--json".to_owned(),
                limit: 20,
                path: None,
            })
        );
        assert!(!parsed.global.json);
    }

    #[test]
    fn command_specific_defaults_and_values_are_checked() {
        assert_eq!(
            parse_args(&["open", "a.md"]).unwrap().command,
            Command::Open(OpenArgs {
                path: "a.md".to_owned(),
                pane: PaneArg::Document,
            })
        );
        assert_eq!(
            parse_args(&["find", "a"]).unwrap().command,
            Command::Find(FindArgs {
                pattern: "a".to_owned(),
                limit: 50,
                path: None,
            })
        );
        assert_eq!(parse_args(&["status"]).unwrap().command, Command::Status);
        assert_eq!(parse_args(&["init"]).unwrap().command, Command::Init);
    }

    #[test]
    fn invalid_commands_and_options_are_usage_errors() {
        for (args, needle) in [
            (&["bogus"][..], "unknown command"),
            (&["--bogus"][..], "unknown option"),
            (&["--workspace"][..], "missing value"),
            (&["init", "extra"][..], "unexpected argument"),
            (&["open"][..], "missing <path>"),
            (&["search", "a", "b"][..], "unexpected argument"),
            (&["search", "a", "--limit", "0"][..], "positive integer"),
            (&["search", "a", "--limit", "x"][..], "positive integer"),
            (&["search", "a", "--limit", "+1"][..], "positive integer"),
            (
                &["open", "a.md", "--json"][..],
                "--json cannot be used with open",
            ),
            (&["search", "a", "--json-stream"][..], "--json-stream"),
            (&["open", "a.md", "--pane", "side"][..], "invalid --pane"),
            (&["init", "--pane", "nav"][..], "not valid"),
        ] {
            let error = parse_args(args).unwrap_err().to_string();
            assert!(error.contains(needle), "{args:?}: {error}");
        }
    }

    #[test]
    fn help_and_version_flags_override_missing_arguments() {
        assert_eq!(
            parse_args(&["search", "--help"]).unwrap().command,
            Command::Help(Some(CommandName::Search))
        );
        assert_eq!(
            parse_args(&["--version", "--json"]).unwrap().command,
            Command::Version
        );
    }
}
