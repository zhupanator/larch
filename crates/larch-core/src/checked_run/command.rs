//! The closed list of checks and the argument forms each takes, and beside it
//! what the repository's own instructions demand.

use super::demanded::{holds, startable};
use std::path::Path;

/// A program `checks run` may start.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CheckProgram {
    Cargo,
    PreCommit,
    AgentLint,
    Make,
    /// Another one, for a command that the accepted instructions of the
    /// repository hold (#10535).
    Demanded(DemandedProgram),
}

/// The program of a demanded check. Only [`CheckCommand::demanded`] makes one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DemandedProgram(String);

impl CheckProgram {
    /// Those whose arguments larch knows.
    const KNOWN: [Self; 4] = [Self::Cargo, Self::PreCommit, Self::AgentLint, Self::Make];

    /// Whether `program` names one of them, as a file system that ignores case
    /// takes it.
    #[must_use]
    pub fn is_known(program: &str) -> bool {
        (Self::KNOWN.iter()).any(|known| known.executable().eq_ignore_ascii_case(program))
    }

    /// The executable's fixed name, or the demanded one's name or absolute path.
    #[must_use]
    pub fn executable(&self) -> &str {
        match self {
            Self::Cargo => "cargo",
            Self::PreCommit => "pre-commit",
            Self::AgentLint => "agent-lint",
            Self::Make => "make",
            Self::Demanded(DemandedProgram(program)) => program,
        }
    }
}

/// One supported kind of check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckKind {
    CargoTest,
    CargoClippy,
    CargoCheck,
    CargoBuild,
    CargoFmt,
    PreCommit,
    AgentLint,
    Make,
    /// A command that larch doesn't know and the repository demands.
    Demanded,
}

/// What an option's value may be.
#[derive(Clone, Copy)]
enum Takes {
    Nothing,
    Name,
    Features,
    Number,
    Lint,
    Revision,
    /// One or more paths inside the repository.
    Paths,
}

type Options = &'static [(&'static str, Takes)];

const SELECTION: Options = &[
    ("-p", Takes::Name),
    ("--package", Takes::Name),
    ("--exclude", Takes::Name),
    ("--workspace", Takes::Nothing),
    ("--all", Takes::Nothing),
    ("--all-targets", Takes::Nothing),
    ("--lib", Takes::Nothing),
    ("--bins", Takes::Nothing),
    ("--bin", Takes::Name),
    ("--tests", Takes::Nothing),
    ("--test", Takes::Name),
    ("--examples", Takes::Nothing),
    ("--example", Takes::Name),
    ("--benches", Takes::Nothing),
    ("--bench", Takes::Name),
    ("-F", Takes::Features),
    ("--features", Takes::Features),
    ("--all-features", Takes::Nothing),
    ("--no-default-features", Takes::Nothing),
    ("--locked", Takes::Nothing),
    ("--offline", Takes::Nothing),
    ("--frozen", Takes::Nothing),
    ("--release", Takes::Nothing),
    ("--keep-going", Takes::Nothing),
    ("-j", Takes::Number),
    ("--jobs", Takes::Number),
];
const TEST: Options = &[
    ("--doc", Takes::Nothing),
    ("--no-fail-fast", Takes::Nothing),
];
const TEST_BINARY: Options = &[
    ("--exact", Takes::Nothing),
    ("--skip", Takes::Name),
    ("--ignored", Takes::Nothing),
    ("--include-ignored", Takes::Nothing),
    ("--test-threads", Takes::Number),
];
const LINTS: Options = &[
    ("-D", Takes::Lint),
    ("-W", Takes::Lint),
    ("-F", Takes::Lint),
];
const FMT: Options = &[
    ("--all", Takes::Nothing),
    ("-p", Takes::Name),
    ("--package", Takes::Name),
    ("--check", Takes::Nothing),
];
const FMT_BINARY: Options = &[("--check", Takes::Nothing)];
const HOOKS: Options = &[
    ("--all-files", Takes::Nothing),
    ("-a", Takes::Nothing),
    ("--files", Takes::Paths),
    ("--from-ref", Takes::Revision),
    ("--to-ref", Takes::Revision),
    ("--hook-stage", Takes::Name),
    ("--show-diff-on-failure", Takes::Nothing),
];
const AGENT_LINT: Options = &[
    ("--pedantic", Takes::Nothing),
    ("--all", Takes::Nothing),
    ("--only", Takes::Features),
];

impl CheckKind {
    const fn options(self) -> (Options, Options, Options) {
        match self {
            Self::CargoTest => (SELECTION, TEST, TEST_BINARY),
            Self::CargoClippy => (SELECTION, &[], LINTS),
            Self::CargoCheck | Self::CargoBuild => (SELECTION, &[], &[]),
            Self::CargoFmt => (FMT, &[], FMT_BINARY),
            Self::PreCommit => (HOOKS, &[], &[]),
            Self::AgentLint => (AGENT_LINT, &[], &[]),
            Self::Make | Self::Demanded => (&[], &[], &[]),
        }
    }
}

/// One check: its kind and arguments, each inside the kind's forms.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckCommand {
    kind: CheckKind,
    program: CheckProgram,
    words: Vec<String>,
}

fn plain(value: &str, more: &str) -> bool {
    value
        .bytes()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric() || first == b'_')
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || b"_-.".contains(&byte)
                || more.as_bytes().contains(&byte)
        })
}

pub(super) fn inside(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with(['-', '/', '~'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| part != "..")
}

fn fits(takes: Takes, value: &str) -> bool {
    match takes {
        Takes::Nothing => false,
        Takes::Name => plain(value, ":@"),
        Takes::Features => plain(value, ",/"),
        Takes::Number => !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()),
        Takes::Lint => plain(value, ":"),
        Takes::Revision => plain(value, "/~^"),
        Takes::Paths => inside(value),
    }
}

/// Read `words` by `options`. A word that is no option goes to `other`.
fn read_options(
    words: &[String],
    options: &[(&'static str, Takes)],
    mut other: impl FnMut(&str) -> bool,
) -> Result<(), String> {
    let mut words = words.iter().peekable();
    while let Some(arg) = words.next() {
        let (name, given) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (arg.as_str(), None),
        };
        let Some((_, takes)) = options.iter().find(|(option, _)| *option == name) else {
            // `-Dwarnings` is `-D warnings`.
            let joined = options.iter().any(|(option, takes)| {
                matches!(takes, Takes::Lint)
                    && arg
                        .strip_prefix(option)
                        .is_some_and(|lint| fits(*takes, lint))
            });
            if joined || (!arg.starts_with('-') && other(arg)) {
                continue;
            }
            return Err(format!("`{arg}` is not among the arguments it takes"));
        };
        match (takes, given) {
            (Takes::Nothing, None) => {}
            (Takes::Nothing, Some(_)) => return Err(format!("`{name}` takes no value")),
            (_, Some(value)) => {
                if !fits(*takes, value) {
                    return Err(format!("`{value}` is no value of `{name}`"));
                }
            }
            (Takes::Paths, None) => {
                let mut paths = 0;
                while let Some(path) = words.next_if(|next| !next.starts_with('-')) {
                    if !inside(path) {
                        return Err(format!("`{path}` is no path inside the repository"));
                    }
                    paths += 1;
                }
                if paths == 0 {
                    return Err(format!("`{name}` needs a path"));
                }
            }
            (_, None) => {
                let value = words.next().map_or("", String::as_str);
                if !fits(*takes, value) {
                    return Err(format!("`{value}` is no value of `{name}`"));
                }
            }
        }
    }
    Ok(())
}

impl CheckCommand {
    /// [`Self::parse`], for a check in the checkout's top directory or below it.
    ///
    /// # Errors
    /// Why the check isn't supported there.
    pub fn parse_in(words: &[String], at_top: bool) -> Result<Self, String> {
        let command = Self::parse(words)?;
        if command.kind == CheckKind::Make && !at_top {
            return Err(
                "make: it runs in the checkout's top directory alone; another one has another makefile"
                    .to_owned(),
            );
        }
        Ok(command)
    }

    /// Read a check from its words.
    ///
    /// # Errors
    /// The reason the words are no supported check.
    pub fn parse(words: &[String]) -> Result<Self, String> {
        let word = |index: usize| words.get(index).map(String::as_str);
        let (kind, name, skip) = match (word(0), word(1)) {
            (Some("cargo"), Some("test")) => (CheckKind::CargoTest, "cargo test", 2),
            (Some("cargo"), Some("clippy")) => (CheckKind::CargoClippy, "cargo clippy", 2),
            (Some("cargo"), Some("check")) => (CheckKind::CargoCheck, "cargo check", 2),
            (Some("cargo"), Some("build")) => (CheckKind::CargoBuild, "cargo build", 2),
            (Some("cargo"), Some("fmt")) => (CheckKind::CargoFmt, "cargo fmt", 2),
            (Some("pre-commit"), Some("run")) => (CheckKind::PreCommit, "pre-commit run", 2),
            (Some("agent-lint"), _) => (CheckKind::AgentLint, "agent-lint", 1),
            (Some("make"), _) => (CheckKind::Make, "make", 1),
            (Some(first), _) if first.contains(char::is_whitespace) => {
                return Err(format!(
                    "`{first}` is a shell string; give the check's words one by one"
                ));
            }
            _ => {
                return Err(format!(
                    "`{}` is no supported check (cargo test, cargo clippy, cargo check, cargo build, cargo fmt --check, pre-commit run, agent-lint, make <target>)",
                    words.iter().take(2).cloned().collect::<Vec<_>>().join(" ")
                ));
            }
        };
        let refuse = |why: String| format!("{name}: {why}");
        read_arguments(kind, &words[skip..]).map_err(refuse)?;
        Ok(Self {
            kind,
            program: match kind {
                CheckKind::PreCommit => CheckProgram::PreCommit,
                CheckKind::AgentLint => CheckProgram::AgentLint,
                CheckKind::Make => CheckProgram::Make,
                _ => CheckProgram::Cargo,
            },
            words: words.to_vec(),
        })
    }

    /// The check of another program, demanded by `line` of the repository's
    /// accepted instructions, to run in `directory` of the checkout at `root`. The caller
    /// answers for where it read the line.
    ///
    /// # Errors
    /// Why larch never starts these words, or that the line doesn't hold them.
    pub fn demanded(
        words: &[String],
        line: &str,
        root: &Path,
        directory: &str,
    ) -> Result<Self, String> {
        startable(words, directory.is_empty())?;
        holds(line, words, directory)?;
        // A path goes from the check's directory, never from larch's own.
        let program = if words[0].contains('/') {
            let path = root.join(directory).join(&words[0]);
            (path.to_str().ok_or("the directory's name isn't UTF-8")?).to_owned()
        } else {
            words[0].clone()
        };
        Ok(Self {
            kind: CheckKind::Demanded,
            program: CheckProgram::Demanded(DemandedProgram(program)),
            words: words.to_vec(),
        })
    }

    #[must_use]
    pub const fn kind(&self) -> CheckKind {
        self.kind
    }

    /// The command as given, program first.
    #[must_use]
    pub fn words(&self) -> &[String] {
        &self.words
    }

    #[must_use]
    pub const fn program(&self) -> &CheckProgram {
        &self.program
    }

    /// Whether this is the make target whose whole result larch knows.
    #[must_use]
    pub fn is_rust_check(&self) -> bool {
        self.kind == CheckKind::Make && self.words[1..] == ["rust-check"]
    }
}

fn read_arguments(kind: CheckKind, words: &[String]) -> Result<(), String> {
    if kind == CheckKind::Make {
        return match words {
            [target] if plain(target, "") => Ok(()),
            _ => Err(
                "it takes exactly one plain target name: no flag, assignment, path or second target"
                    .to_owned(),
            ),
        };
    }
    let split = words.iter().position(|word| word == "--");
    let (own, passed) = split.map_or((words, None), |at| (&words[..at], Some(&words[at + 1..])));
    let (first, more, after) = kind.options();
    let options: Vec<_> = first.iter().chain(more).copied().collect();
    let mut positional = 0;
    read_options(own, &options, |word| {
        positional += 1;
        match kind {
            CheckKind::CargoTest => positional == 1 && plain(word, ":/"),
            CheckKind::PreCommit => positional == 1 && plain(word, ""),
            CheckKind::AgentLint => positional == 1 && inside(word),
            _ => false,
        }
    })?;
    if let Some(passed) = passed {
        if after.is_empty() {
            return Err("it takes nothing after `--`".to_owned());
        }
        read_options(passed, after, |word| {
            kind == CheckKind::CargoTest && plain(word, ":/")
        })?;
    }
    if kind == CheckKind::CargoFmt && !words.iter().any(|word| word == "--check") {
        return Err("only `--check` is a check; without it cargo fmt rewrites files".to_owned());
    }
    Ok(())
}
