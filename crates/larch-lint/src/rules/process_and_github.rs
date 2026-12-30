//! Enforce the Rust process and GitHub-command ownership seams.

use std::collections::BTreeMap;

use syn::{
    Expr, ExprCall, ExprMethodCall, ExprPath, ItemFn, ItemMod, ItemUse, LitStr, Macro, Stmt, Token, UseTree,
    punctuated::Punctuated, spanned::Spanned as _, visit::Visit,
};

use crate::{
    Finding, LintError, PathSelector, Repository, Rule, RuleMetadata, RuleOutput,
    suppression,
    syntax::RustSyntax,
};

use super::{path_discovery::is_test_path, syn_helpers};

const PROCESS_NAME: &str = "subprocess-via-runner";
const PROCESS_DESCRIPTION: &str = "Require process Command ownership by the shared runner";
const GITHUB_NAME: &str = "gh-argv-literal";
const GITHUB_DESCRIPTION: &str = "Require raw gh command ownership by the GitHub wrapper";
const PROCESS_OWNER: &str = "crates/larch-adapters/src/process.rs";
// Functions of libc, and of nix by the same names, that start a program.
const STARTING_FUNCTIONS: [&str; 8] = [
    "execv",
    "execve",
    "execveat",
    "execvp",
    "execvpe",
    "fexecve",
    "posix_spawn",
    "posix_spawnp",
];
// Repository-only lint bootstrap cannot depend on product crates.
const PROCESS_BOOTSTRAP_OWNER: &str = "crates/larch-lint/src/repository.rs";
const GITHUB_OWNER: &str = "crates/larch-lint/src/git/gh.rs";
/// The function that takes a new command and gives it back without the caller's
/// credentials.
const WRAPPER: &str = "without_credentials";
/// The function that takes them from a command that has a name.
const WITHHOLDING: &str = "withhold_credentials";
/// The function that names them, for a loop that removes each.
const WITHHELD: &str = "withheld";
/// The files whose starts may pass on everything, and why.
const PASSING_ON: [(&str, &str); 3] = [
    (
        "crates/larch-test-support/",
        "test support, whose process has the isolated environment of run-test.sh",
    ),
    (
        "crates/larch-harness-mark/src/harness_mark.rs",
        "`timing harness-mark`, which runs the caller's own command in the caller's place, as `env` does",
    ),
    (PROCESS_OWNER, "the runner itself, which clears every environment"),
];
/// The files that read the whole environment. Each looks settings up by name in
/// what it reads, and writes out no other. A new one belongs here only if that holds.
/// The number is of its reads.
const READING_ALL: [(&str, usize); 24] = [
    ("crates/larch-adapters/src/phase_detail.rs", 1),
    ("crates/larch-cli/src/agent_commands.rs", 3),
    ("crates/larch-cli/src/agent_review.rs", 1),
    ("crates/larch-cli/src/child_credentials.rs", 1),
    ("crates/larch-cli/src/ci_launcher_commands.rs", 2),
    ("crates/larch-cli/src/design_step2b_commands.rs", 1),
    ("crates/larch-cli/src/difficulty_calibration_commands.rs", 1),
    ("crates/larch-cli/src/drafter_commands.rs", 1),
    ("crates/larch-cli/src/external_defaults_commands.rs", 1),
    ("crates/larch-cli/src/final_report_commands.rs", 1),
    ("crates/larch-cli/src/implement_launcher_commands.rs", 2),
    ("crates/larch-cli/src/launcher_support.rs", 1),
    ("crates/larch-cli/src/plan_review_commands.rs", 2),
    ("crates/larch-cli/src/report_tokens_commands.rs", 2),
    ("crates/larch-cli/src/research_step_commands.rs", 1),
    ("crates/larch-cli/src/review_dispatch_panel.rs", 2),
    ("crates/larch-cli/src/run_log_commands.rs", 2),
    ("crates/larch-cli/src/session_setup_commands.rs", 1),
    ("crates/larch-cli/src/timing_commands.rs", 1),
    ("crates/larch-cli/src/token_commands.rs", 2),
    ("crates/larch-cli/src/voter_dispatch_commands.rs", 1),
    ("crates/larch-lint/src/repository.rs", 1),
    ("crates/larch-validate/src/host.rs", 2),
    ("crates/larch-validate/src/suite.rs", 1),
];
const RUST_SOURCE: &[&str] = &[
    "crates/*/build.rs",
    "crates/*/src/*.rs",
    "crates/*/src/**/*.rs",
];
const ALL_RUST_SOURCE: &[&str] = &[
    "crates/larch-lint/*.rs",
    "crates/larch-lint/**/*.rs",
];

pub static PROCESS_METADATA: RuleMetadata = RuleMetadata::new(
    PROCESS_NAME,
    PROCESS_DESCRIPTION,
    "crates/larch-lint/migration-ledger/subprocess-via-runner.toml",
);
pub static GITHUB_METADATA: RuleMetadata = RuleMetadata::new(
    GITHUB_NAME,
    GITHUB_DESCRIPTION,
    "crates/larch-lint/migration-ledger/gh-argv-literal.toml",
);

#[derive(Debug)]
pub struct ProcessRule;

pub static PROCESS_RULE: ProcessRule = ProcessRule;

#[derive(Debug)]
pub struct GitHubRule;

pub static GITHUB_RULE: GitHubRule = GitHubRule;

crate::register_rule!(PROCESS_METADATA, PROCESS_RULE);
crate::register_rule!(GITHUB_METADATA, GITHUB_RULE);

impl Rule for ProcessRule {
    fn name(&self) -> &'static str {
        PROCESS_NAME
    }

    fn description(&self) -> &'static str {
        PROCESS_DESCRIPTION
    }

    fn checks_each_file_alone(&self) -> bool {
        true
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        Ok(RuleOutput::from_findings(check_repository(
            repository,
            RUST_SOURCE,
            PROCESS_NAME,
            PROCESS_OWNER,
            FindingKind::Process,
        )?))
    }
}

impl Rule for GitHubRule {
    fn name(&self) -> &'static str {
        GITHUB_NAME
    }

    fn description(&self) -> &'static str {
        GITHUB_DESCRIPTION
    }

    fn checks_each_file_alone(&self) -> bool {
        true
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        Ok(RuleOutput::from_findings(check_repository(
            repository,
            ALL_RUST_SOURCE,
            GITHUB_NAME,
            GITHUB_OWNER,
            FindingKind::GitHub,
        )?))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FindingKind {
    Process,
    GitHub,
}

impl FindingKind {
    const fn message(self) -> &'static str {
        match self {
            Self::Process => "calls process Command::new; route through the shared runner",
            Self::GitHub => "constructs a raw gh command; use the GitHub wrapper",
        }
    }

    fn matches(self, call: &DetectedCall) -> bool {
        match self {
            Self::Process => true,
            Self::GitHub => call.program.as_deref() == Some("gh"),
        }
    }
}

fn check_repository(
    repository: &Repository,
    includes: &[&str],
    token: &str,
    owner: &str,
    kind: FindingKind,
) -> Result<Vec<Finding>, LintError> {
    let selector = PathSelector::new(includes, &[])?;
    let suppression_token = format!("lint-{token}");
    let mut findings = Vec::new();
    for path in selector.select(repository) {
        let exempt = path.as_str() == owner
            || (kind == FindingKind::Process && path.as_str() == PROCESS_BOOTSTRAP_OWNER);
        if exempt && kind == FindingKind::GitHub {
            continue;
        }
        let source = repository.read_utf8(path)?;
        let (calls, others) = starts_from_source(&source, path.as_str())?;
        if kind == FindingKind::Process {
            findings.extend(environment_findings(path.as_str(), &source)?);
            for other in others {
                if exempt && !other.in_test {
                    continue;
                }
                let line = source.lines().nth(other.line - 1).unwrap_or_default();
                if other.replaces_test || suppression::reason(line, &suppression_token)?.is_none() {
                    let line = u32::try_from(other.line).unwrap_or(u32::MAX);
                    findings.push(Finding::new(path.as_str(), line, other.message));
                }
            }
        }
        for call in calls {
            // The runner's own file starts programs, and its tests need a reason.
            if !kind.matches(&call) || (exempt && !call.in_test) {
                continue;
            }
            let line = line_for_call(&source, &call)?;
            if suppression::reason(line, &suppression_token)?.is_some() {
                continue;
            }
            findings.push(Finding::new(path.as_str(), call.line, kind.message()));
        }
    }
    Ok(findings)
}

const PASSES_ON_MESSAGE: &str =
    "gives a program the caller's credentials; withhold them (without_credentials)";
const READS_ALL_MESSAGE: &str = "reads the whole environment, which can hold credentials; read settings by name, or count it in READING_ALL";

/// Where production code hands the caller's whole environment to a program, or
/// reads all of it.
fn environment_findings(path: &str, source: &str) -> Result<Vec<Finding>, LintError> {
    if is_test_path(path) {
        return Ok(Vec::new());
    }
    let syntax = RustSyntax::parse(path, source)?;
    let mut visitor = EnvironmentVisitor::default();
    visitor.commands.visit_file(syntax.file());
    visitor.modules.visit_file(syntax.file());
    visitor.visit_file(syntax.file());
    let passes_on = PASSING_ON.iter().any(|(prefix, _reason)| path.starts_with(prefix));
    let starts = visitor.starts.iter().filter(|_| !passes_on);
    let listed = READING_ALL.iter().find(|(listed, _)| *listed == path);
    let too_many = visitor.reads.len() > listed.map_or(0, |(_, reads)| *reads);
    let reads = visitor.reads.iter().filter(|_| !passes_on && too_many);
    Ok(starts
        .map(|line| (line, PASSES_ON_MESSAGE))
        .chain(reads.map(|line| (line, READS_ALL_MESSAGE)))
        .map(|(line, message)| {
            Finding::new(path, u32::try_from(*line).unwrap_or(u32::MAX), message)
        })
        .collect())
}

/// Production starts of programs that get the caller's credentials, and reads of
/// the whole environment.
#[derive(Default)]
struct EnvironmentVisitor {
    commands: CommandVisitor,
    starts: Vec<usize>,
    reads: Vec<usize>,
    modules: Modules,
    /// Whether the value of what is visited loses the caller's credentials: the
    /// command that [`WRAPPER`] takes, one that `env_clear` is called on, or one
    /// with a name that [`is_cleared`].
    withheld: bool,
}

impl EnvironmentVisitor {
    fn withholding(&mut self, withheld: bool, visit: impl FnOnce(&mut Self)) {
        let before = std::mem::replace(&mut self.withheld, withheld);
        visit(self);
        self.withheld = before;
    }
}

/// What changes a command and gives it back, and starts nothing.
const BUILDING: [&str; 16] = [
    "arg",
    "arg0",
    "args",
    "current_dir",
    "env",
    "env_clear",
    "env_remove",
    "envs",
    "features",
    "manifest_path",
    "no_deps",
    "other_options",
    "process_group",
    "stderr",
    "stdin",
    "stdout",
];

/// Whether the credentials are taken from the command of this name in every case,
/// and before anything but [`BUILDING`] is done with it.
fn is_cleared(command: &syn::Ident, statements: &[Stmt]) -> bool {
    for statement in statements {
        let clears = match statement {
            Stmt::Expr(expression, _) => clears(command, expression),
            Stmt::Local(local) => local.init.as_ref().is_some_and(|init| clears(command, &init.expr)),
            _ => false,
        };
        if clears {
            return true;
        }
        let mut used = Used {
            command,
            found: local_name(statement) == Some(command),
        };
        used.visit_stmt(statement);
        if used.found {
            return false;
        }
    }
    false
}

/// Whether the expression is this command, perhaps with changes.
fn is_command(command: &syn::Ident, expression: &Expr) -> bool {
    match expression {
        Expr::Path(path) => path.path.is_ident(command),
        Expr::Reference(reference) => is_command(command, &reference.expr),
        Expr::MethodCall(call) => is_building(call) && is_command(command, &call.receiver),
        _ => false,
    }
}

fn is_building(call: &ExprMethodCall) -> bool {
    BUILDING.iter().any(|name| call.method == name)
}

fn clears(command: &syn::Ident, expression: &Expr) -> bool {
    match expression {
        Expr::MethodCall(call) => {
            call.method == "env_clear" && is_command(command, &call.receiver)
                || clears(command, &call.receiver)
        }
        Expr::Try(tried) => clears(command, &tried.expr),
        Expr::Call(call) => {
            calls(call, WITHHOLDING) && call.args.first().is_some_and(|one| is_command(command, one))
        }
        // `for name in withheld(…) { command.env_remove(name); }`
        Expr::ForLoop(each) => {
            let syn::Pat::Ident(name) = &*each.pat else {
                return false;
            };
            matches!(&*each.expr, Expr::Call(call) if calls(call, WITHHELD))
                && matches!(each.body.stmts.as_slice(), [Stmt::Expr(Expr::MethodCall(call), _)]
                    if call.method == "env_remove"
                        && is_command(command, &call.receiver)
                        && call.args.first().is_some_and(|one| is_command(&name.ident, one)))
        }
        _ => false,
    }
}

/// Whether something else than [`BUILDING`] is done with the command of this name.
struct Used<'a> {
    command: &'a syn::Ident,
    found: bool,
}

impl<'ast> Visit<'ast> for Used<'_> {
    fn visit_stmt(&mut self, statement: &'ast Stmt) {
        if let Stmt::Expr(expression, Some(_)) = statement
            && is_command(self.command, expression)
        {
            let mut rest = expression;
            while let Expr::MethodCall(call) = rest {
                call.args.iter().for_each(|one| self.visit_expr(one));
                rest = &call.receiver;
            }
            return;
        }
        syn::visit::visit_stmt(self, statement);
    }

    fn visit_expr_path(&mut self, path: &'ast ExprPath) {
        self.found |= path.path.is_ident(self.command);
    }

    fn visit_macro(&mut self, call: &'ast Macro) {
        let name = self.command.to_string();
        let code = call.tokens.to_string();
        let mut words = code.split(|one: char| !one.is_alphanumeric() && one != '_');
        self.found |= words.any(|word| word == name);
    }
}

/// The names that a `use` gives, each with what it stands for and its line.
fn imports(tree: &UseTree, prefix: &[String], found: &mut Vec<(Vec<String>, String, usize)>) {
    let mut import = |name: &syn::Ident, local: &syn::Ident| {
        let mut path = prefix.to_vec();
        if name != "self" {
            path.push(name.to_string());
        }
        let local = if local == "self" { path.last().cloned() } else { Some(local.to_string()) };
        found.push((path, local.unwrap_or_default(), name.span().start().line));
    };
    match tree {
        UseTree::Name(name) => import(&name.ident, &name.ident),
        UseTree::Rename(name) => import(&name.ident, &name.rename),
        UseTree::Glob(glob) => {
            let mut path = prefix.to_vec();
            path.push("*".to_owned());
            found.push((path, "*".to_owned(), glob.span().start().line));
        }
        UseTree::Path(path) => {
            let mut prefix = prefix.to_vec();
            prefix.push(path.ident.to_string());
            imports(&path.tree, &prefix, found);
        }
        UseTree::Group(group) => group.items.iter().for_each(|one| imports(one, prefix, found)),
    }
}

/// The names that a file gives to modules, each with what it stands for.
#[derive(Default)]
struct Modules(BTreeMap<String, Vec<String>>);

impl Modules {
    /// Whether the path is `std::env` and one of these names. So is `env` of
    /// larch-cli's `process_scope`. What the file doesn't import as `env` is
    /// taken for the standard library's.
    fn is_of_env(&self, path: &[String], names: &[&str]) -> bool {
        let Some((name, module)) = path.split_last() else {
            return false;
        };
        let inner = module.iter().position(|one| one != "self" && one != "super");
        let module = &module[inner.unwrap_or(module.len())..];
        let env = |path: &[String]| {
            path == ["std", "env"] || matches!(path, [.., scope, env] if scope == "process_scope" && env == "env")
        };
        names.iter().any(|one| name == one)
            && (env(module)
                || matches!(module, [one] if self.0.get(one).map_or(one == "env", |path| env(path))))
    }
}

impl<'ast> Visit<'ast> for Modules {
    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        let mut found = Vec::new();
        imports(&item.tree, &[], &mut found);
        self.0.extend(found.into_iter().map(|(path, local, _)| (local, path)));
    }
}

fn calls(call: &ExprCall, function: &str) -> bool {
    matches!(&*call.func, Expr::Path(path)
        if path.path.segments.last().is_some_and(|name| name.ident == function))
}

const fn local_name(statement: &Stmt) -> Option<&syn::Ident> {
    match statement {
        Stmt::Local(local) => match &local.pat {
            syn::Pat::Ident(name) => Some(&name.ident),
            _ => None,
        },
        _ => None,
    }
}

fn is_test(attributes: &[syn::Attribute]) -> bool {
    syn_helpers::has_cfg_test(attributes)
        || attributes.iter().any(|attribute| {
            attribute.path().segments.last().is_some_and(|name| name.ident == "test")
        })
}

impl<'ast> Visit<'ast> for EnvironmentVisitor {
    fn visit_item_mod(&mut self, module: &'ast ItemMod) {
        if !is_test(&module.attrs) {
            syn::visit::visit_item_mod(self, module);
        }
    }

    fn visit_item_fn(&mut self, function: &'ast ItemFn) {
        if !is_test(&function.attrs) {
            syn::visit::visit_item_fn(self, function);
        }
    }

    fn visit_impl_item_fn(&mut self, function: &'ast syn::ImplItemFn) {
        if !is_test(&function.attrs) {
            syn::visit::visit_impl_item_fn(self, function);
        }
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        for (index, statement) in block.stmts.iter().enumerate() {
            let withheld = match statement {
                Stmt::Expr(_, None) => self.withheld,
                _ => local_name(statement)
                    .is_some_and(|name| is_cleared(name, &block.stmts[index + 1..])),
            };
            self.withholding(withheld, |visitor| visitor.visit_stmt(statement));
        }
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        self.visit_expr(&call.func);
        for (index, argument) in call.args.iter().enumerate() {
            let withheld = index == 0 && calls(call, WRAPPER);
            self.withholding(withheld, |visitor| visitor.visit_expr(argument));
        }
    }

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        let withheld = call.method == "env_clear" || self.withheld && is_building(call);
        self.withholding(withheld, |visitor| visitor.visit_expr(&call.receiver));
        for argument in &call.args {
            self.withholding(false, |visitor| visitor.visit_expr(argument));
        }
    }

    /// An import of the functions that read the whole environment.
    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        let mut found = Vec::new();
        imports(&item.tree, &[], &mut found);
        for (path, _, line) in found {
            if self.modules.is_of_env(&path, &["vars", "vars_os", "*"]) {
                self.reads.push(line);
            }
        }
    }

    fn visit_expr_path(&mut self, path: &'ast ExprPath) {
        let names: Vec<String> = path
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        let line = path.span().start().line;
        let metadata = matches!(names.as_slice(), [.., owner, new] if (new == "new" || new == "default")
            && self.commands.execs.get(owner).copied().or_else(|| Exec::of(owner)) == Some(Exec::Returns));
        if (metadata || self.commands.aliases.is_constructor_path(&path.path)) && !self.withheld {
            self.starts.push(line);
        }
        let whole = |path: &[String]| self.modules.is_of_env(path, &["vars", "vars_os"]);
        let imported = matches!(names.as_slice(), [one] if self.modules.0.get(one).is_some_and(|path| whole(path)));
        if imported || whole(&names) {
            self.reads.push(line);
        }
        syn::visit::visit_expr_path(self, path);
    }

    fn visit_macro(&mut self, call: &'ast Macro) {
        for argument in &arguments(call) {
            self.withholding(false, |visitor| visitor.visit_expr(argument));
        }
    }
}

fn line_for_call<'source>(source: &'source str, call: &DetectedCall) -> Result<&'source str, LintError> {
    let line = source
        .lines()
        .nth(usize::try_from(call.line.saturating_sub(1)).map_err(|_| {
            LintError::new(format!("{}: line number exceeds usize", call.path))
        })?)
        .ok_or_else(|| LintError::new(format!("{}: call line is missing", call.path)))?;
    Ok(line)
}

#[cfg(test)]
fn calls_from_source(source: &str, path: &str) -> Result<Vec<DetectedCall>, LintError> {
    starts_from_source(source, path).map(|(calls, _)| calls)
}

fn starts_from_source(
    source: &str,
    path: &str,
) -> Result<(Vec<DetectedCall>, Vec<OtherStart>), LintError> {
    let syntax = RustSyntax::parse(path, source)?;
    let mut visitor = CommandVisitor::default();
    // Module imports are visible regardless of their textual order. Collect
    // them before scanning calls so a later `use` cannot hide a constructor.
    visitor.visit_file(syntax.file());
    path.clone_into(&mut visitor.path);
    visitor.calls.clear();
    visitor.others.clear();
    visitor.visit_file(syntax.file());
    Ok((visitor.calls, visitor.others))
}

#[derive(Debug)]
struct DetectedCall {
    path: String,
    program: Option<String>,
    line: u32,
    in_test: bool,
}

const REFERENCE_MESSAGE: &str = "hands on process Command::new; route through the shared runner";
const EXEC_MESSAGE: &str = "calls exec() of a command; route through the shared runner";
const FUNCTION_MESSAGE: &str = "starts a program by a function of the system; route through the shared runner";
/// No reason makes it right.
const REPLACED_MESSAGE: &str = "replaces the process of the tests by another program; start one instead";
const NAME_MESSAGE: &str = "names a thread as only larch-unit-test-starts may";

/// A start of a program in another way than a call of `Command::new`.
#[derive(Debug)]
struct OtherStart {
    line: usize,
    message: &'static str,
    in_test: bool,
    replaces_test: bool,
}

/// Whose method `exec` it is.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Exec {
    /// `CommandExt`'s, which replaces the process.
    Replaces,
    /// `cargo_metadata`'s, which starts Cargo and returns.
    Returns,
}

impl Exec {
    fn of(name: &str) -> Option<Self> {
        match name {
            "CommandExt" => Some(Self::Replaces),
            "MetadataCommand" => Some(Self::Returns),
            _ => None,
        }
    }
}

#[derive(Default)]
struct CommandVisitor {
    aliases: syn_helpers::ProcessCommandAliases,
    calls: Vec<DetectedCall>,
    others: Vec<OtherStart>,
    path: String,
    /// The functions that start a program, by their local names.
    starting: BTreeMap<String, String>,
    /// What has a method `exec` that starts one, by its local names.
    execs: BTreeMap<String, Exec>,
    in_test: bool,
}

/// Where a thread's name is given that tells the guard of the unit tests to open or
/// close an allowance: `starts:` and a number, or the place of one.
#[derive(Default)]
struct NameWords {
    found: Vec<proc_macro2::Span>,
}

impl<'ast> Visit<'ast> for NameWords {
    fn visit_lit_str(&mut self, text: &'ast LitStr) {
        let name = text.value();
        let order = ["starts:", "stops:", "fails:"]
            .iter()
            .filter_map(|word| name.strip_prefix(word))
            .any(|rest| rest.starts_with(|c: char| c == '{' || c.is_ascii_digit()));
        if order {
            self.found.push(text.span());
        }
    }

    fn visit_macro(&mut self, call: &'ast Macro) {
        for argument in &arguments(call) {
            Visit::visit_expr(self, argument);
        }
    }
}

/// The arguments of a macro that takes expressions, such as `assert!`.
fn arguments(call: &Macro) -> Punctuated<Expr, Token![,]> {
    call.parse_body_with(Punctuated::parse_terminated).unwrap_or_default()
}

impl CommandVisitor {
    fn know_exec(&mut self, name: &str, local: &str) {
        if let Some(exec) = Exec::of(name) {
            self.execs.insert(local.to_owned(), exec);
        }
    }

    /// The names that `tree`, inside `module`, gives to what starts a program.
    fn collect_starts(&mut self, module: &str, tree: &UseTree) {
        let (name, local) = match tree {
            UseTree::Path(path) => {
                return self.collect_starts(&path.ident.to_string(), &path.tree);
            }
            UseTree::Group(group) => {
                return group.items.iter().for_each(|item| self.collect_starts(module, item));
            }
            UseTree::Name(name) => (name.ident.to_string(), name.ident.to_string()),
            UseTree::Rename(rename) => (rename.ident.to_string(), rename.rename.to_string()),
            UseTree::Glob(_) => return self.collect_all_of(module),
        };
        if STARTING_FUNCTIONS.contains(&name.as_str()) {
            self.starting.insert(local.clone(), name.clone());
        }
        self.know_exec(&name, &local);
    }

    /// The names that `use …::module::*` brings of what starts a program.
    fn collect_all_of(&mut self, module: &str) {
        match module {
            "libc" | "spawn" | "unistd" => {
                let names = STARTING_FUNCTIONS.map(|name| (name.to_owned(), name.to_owned()));
                self.starting.extend(names);
            }
            "process" => self.know_exec("CommandExt", "CommandExt"),
            "cargo_metadata" => self.know_exec("MetadataCommand", "MetadataCommand"),
            _ => {}
        }
    }

    fn other(&mut self, span: proc_macro2::Span, message: &'static str) {
        self.others.push(OtherStart {
            line: span.start().line,
            message,
            in_test: self.in_test,
            replaces_test: false,
        });
    }

    /// An `exec`, by a function or a method.
    fn replacement(&mut self, span: proc_macro2::Span, message: &'static str) {
        let message = if self.in_test { REPLACED_MESSAGE } else { message };
        self.other(span, message);
        if let Some(other) = self.others.last_mut() {
            other.replaces_test = self.in_test;
        }
    }

    fn exec(&mut self, span: proc_macro2::Span, exec: Exec) {
        match exec {
            Exec::Returns => self.other(span, EXEC_MESSAGE),
            Exec::Replaces => self.replacement(span, EXEC_MESSAGE),
        }
    }

    fn function(&mut self, span: proc_macro2::Span, name: &str) {
        if name.contains("exec") {
            self.replacement(span, FUNCTION_MESSAGE);
        } else {
            self.other(span, FUNCTION_MESSAGE);
        }
    }
}

impl<'ast> Visit<'ast> for CommandVisitor {
    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        self.aliases.collect_use(&item.tree);
        self.collect_starts("", &item.tree);
        syn::visit::visit_item_use(self, item);
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Expr::Path(function) = &*call.func
            && self.aliases.is_constructor_path(&function.path)
        {
            let program = call.args.first().and_then(string_literal);
            // The line of `new`: a chain's path can begin on an earlier one.
            let line = function.path.segments.last().map_or(0, |new| new.span().start().line);
            self.calls.push(DetectedCall {
                path: self.path.clone(),
                program,
                line: u32::try_from(line).unwrap_or(u32::MAX),
                in_test: self.in_test,
            });
            // The path of the constructor is counted already.
            for argument in &call.args {
                self.visit_expr(argument);
            }
            return;
        }
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_expr_path(&mut self, path: &'ast ExprPath) {
        if self.aliases.is_constructor_path(&path.path) {
            self.other(path.span(), REFERENCE_MESSAGE);
        }
        let segments: Vec<String> = path
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        match segments.as_slice() {
            [name] if self.starting.contains_key(name) => {
                let name = self.starting[name].clone();
                self.function(path.span(), &name);
            }
            [.., name] if segments.len() > 1 && STARTING_FUNCTIONS.contains(&name.as_str()) => {
                self.function(path.span(), name);
            }
            [.., owner, name] if name == "exec" => {
                if let Some(exec) = self.execs.get(owner).copied().or_else(|| Exec::of(owner)) {
                    self.exec(path.span(), exec);
                }
            }
            _ => {}
        }
        syn::visit::visit_expr_path(self, path);
    }

    /// `CommandExt::exec` and `cargo_metadata::MetadataCommand::exec`: a method of this
    /// name without an argument, in a file that names one of the two. In one that names
    /// both it counts as the first.
    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        if call.method == "exec" && call.args.is_empty() {
            let known = |exec| self.execs.values().any(|known| *known == exec);
            let exec = [Exec::Replaces, Exec::Returns].into_iter().find(|exec| known(*exec));
            if let Some(exec) = exec {
                self.exec(call.method.span(), exec);
            }
        }
        if call.method == "name" {
            let mut words = NameWords::default();
            for argument in &call.args {
                words.visit_expr(argument);
            }
            for span in words.found {
                self.other(span, NAME_MESSAGE);
            }
        }
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_item_mod(&mut self, module: &'ast ItemMod) {
        let before = self.in_test;
        self.in_test |= syn_helpers::has_cfg_test(&module.attrs);
        syn::visit::visit_item_mod(self, module);
        self.in_test = before;
    }

    fn visit_item_fn(&mut self, function: &'ast ItemFn) {
        let before = self.in_test;
        self.in_test |= syn_helpers::has_cfg_test(&function.attrs)
            || function.attrs.iter().any(|attribute| {
                attribute.path().segments.last().is_some_and(|name| name.ident == "test")
            });
        syn::visit::visit_item_fn(self, function);
        self.in_test = before;
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        for segment in &path.segments {
            self.know_exec(&segment.ident.to_string(), &segment.ident.to_string());
        }
        syn::visit::visit_path(self, path);
    }

    /// The arguments of a macro that takes expressions, such as `assert!`.
    fn visit_macro(&mut self, call: &'ast Macro) {
        for argument in &arguments(call) {
            Visit::visit_expr(self, argument);
        }
    }
}

fn string_literal(expression: &Expr) -> Option<String> {
    syn_helpers::string_literal(expression)
}

#[cfg(test)]
mod tests {
    use super::{FindingKind, calls_from_source};

    #[test]
    fn detects_aliases_qualified_paths_and_builder_chains() {
        let source = r#"
            use std::process::{self as process, Command as ProcessCommand};
            fn run() {
                ProcessCommand::new("git").arg("status").output().unwrap();
                process::Command::new("git").status().unwrap();
                std::process::Command::new("git").spawn().unwrap();
            }
        "#;
        let calls = calls_from_source(source, "src/example.rs").expect("valid source");
        assert_eq!(calls.len(), 3);
        assert!(calls.iter().all(|call| FindingKind::Process.matches(call)));
        assert!(calls.iter().all(|call| !FindingKind::GitHub.matches(call)));
        assert_eq!(calls[0].line, 4);
        assert_eq!(calls[2].line, 6);
    }

    #[test]
    fn a_char_literal_quote_does_not_invert_string_parity() {
        // `'"'` must not open a string, or every later quote is misread and the
        // constructor below it becomes unlocatable.
        let source = r#"
            use std::process::Command;
            fn run(raw: &str) {
                let _trimmed = raw.trim_matches(['\'', '"']);
                let _escaped = raw.replace('\'', "'x'");
                Command::new("git").status().unwrap();
            }
        "#;
        let calls = calls_from_source(source, "src/example.rs").expect("valid source");

        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].line, 6);
    }

    #[test]
    fn detects_module_imports_declared_after_a_function() {
        let source = r#"
            fn run() { ProcessCommand::new("git"); }
            use std::process::Command as ProcessCommand;
        "#;
        assert_eq!(
            calls_from_source(source, "src/example.rs")
                .expect("valid source")
                .len(),
            1
        );
    }

    #[test]
    fn detects_only_literal_gh_commands() {
        let source = r#"
            use std::process::Command;
            fn run(program: &str) {
                Command::new("gh").arg("issue");
                Command::new(program).arg("issue");
                Command::new("git").arg("status");
            }
        "#;
        let calls = calls_from_source(source, "src/example.rs").expect("valid source");
        assert_eq!(calls.iter().filter(|call| FindingKind::GitHub.matches(call)).count(), 1);
    }

    #[test]
    fn detects_starts_in_macros_and_other_forms_and_knows_test_modules() {
        let source = r#"
            use std::{os::unix::process::CommandExt as _, process::Command};
            fn run() {
                assert!(Command::new("true").status().is_ok());
                let make = Some("true").map(Command::new);
                make.unwrap().exec();
                nix::unistd::execvp(name, arguments);
            }
            #[cfg(test)]
            mod tests {
                fn run() {
                    Command::new("git");
                    std::thread::Builder::new().name(format!("starts:{}", 1));
                    query.exec(statement);
                }
            }
        "#;
        let (calls, others) = super::starts_from_source(source, "src/example.rs").expect("source");
        let calls: Vec<_> = calls.iter().map(|call| (call.line, call.in_test)).collect();
        assert_eq!(calls, [(4, false), (12, true)]);
        let others: Vec<_> = others
            .iter()
            .map(|other| (other.line, other.message, other.in_test))
            .collect();
        assert_eq!(
            others,
            [
                (5, super::REFERENCE_MESSAGE, false),
                (6, super::EXEC_MESSAGE, false),
                (7, super::FUNCTION_MESSAGE, false),
                (13, super::NAME_MESSAGE, true),
            ]
        );
    }

    #[test]
    fn detects_tokio_commands_and_ignores_comments_and_strings() {
        let source = r#"
            use tokio::process::Command;
            // std::process::Command::new("gh")
            const EXAMPLE: &str = "std::process::Command::new(\"gh\")";
            fn run() { Command::new("gh"); }
        "#;
        let calls = calls_from_source(source, "src/example.rs").expect("valid source");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program.as_deref(), Some("gh"));
    }

    #[test]
    fn each_call_has_its_own_line_whatever_comes_before_it() {
        let source = concat!(
            "use std::process::Command;\n",
            "fn run() {\n",
            "  // Command::new(\"gh\")\n",
            "  let example = \"Command::new(\\\"gh\\\")\";\n",
            "  std::process::Command::new(\"git\");\n",
            "  Command::new(\"gh\"); Command::new(\"git\");\n",
            "}\n",
        );
        let calls = calls_from_source(source, "src/example.rs").expect("valid source");
        let calls: Vec<_> = calls
            .iter()
            .map(|call| (call.line, call.program.as_deref()))
            .collect();
        assert_eq!(calls, [(5, Some("git")), (6, Some("gh")), (6, Some("git"))]);
    }

    #[test]
    fn detects_the_exec_family_by_any_name_and_leaves_others_alone() {
        let source = r#"
            use nix::unistd::{execvp, execvpe as replace};
            use std::os::unix::process::CommandExt as Ext;
            fn run() {
                replace(name, arguments, variables);
                let later = execvp;
                Ext::exec(&mut command);
                let later = nix::unistd::fexecve;
                let said = "fails: 3 checks";
                let builder = builder.name("starts:3".to_owned());
                let builder = builder.name("starts: a job");
            }
            #[test]
            fn alone() { std::process::Command::new("git"); }
        "#;
        let (calls, others) = super::starts_from_source(source, "src/example.rs").expect("source");
        assert_eq!(calls.len(), 1);
        assert!(calls[0].in_test);
        let others: Vec<_> = others.iter().map(|other| (other.line, other.message)).collect();
        assert_eq!(
            others,
            [
                (5, super::FUNCTION_MESSAGE),
                (6, super::FUNCTION_MESSAGE),
                (7, super::EXEC_MESSAGE),
                (8, super::FUNCTION_MESSAGE),
                (10, super::NAME_MESSAGE),
            ]
        );
        // By a glob, and in a test, where no reason makes it right.
        let source = r"
            use nix::unistd::{self, *};
            use std::os::unix::process::*;
            #[test]
            fn replaced() {
                execvpe(name, arguments, variables);
                command.exec();
                libc::posix_spawnp(a, b, c, d, e, f);
            }
        ";
        let (_, others) = super::starts_from_source(source, "src/example.rs").expect("source");
        let others: Vec<_> = others
            .iter()
            .map(|other| (other.line, other.message, other.replaces_test))
            .collect();
        assert_eq!(
            others,
            [
                (6, super::REPLACED_MESSAGE, true),
                (7, super::REPLACED_MESSAGE, true),
                (8, super::FUNCTION_MESSAGE, false),
            ]
        );
        // `cargo_metadata`'s returns, and makes no other one right.
        let source = r"
            use cargo_metadata::MetadataCommand;
            #[test]
            fn both() {
                MetadataCommand::new().exec();
            }
        ";
        let replaced = |source: &str| -> Vec<_> {
            let (_, others) = super::starts_from_source(source, "src/example.rs").expect("source");
            others.iter().map(|other| (other.line, other.replaces_test)).collect()
        };
        assert_eq!(replaced(source), [(5, false)]);
        let by_path = source.replace(
            ".exec();\n",
            ".exec();\n std::os::unix::process::CommandExt::exec(&mut command);\n",
        );
        assert_eq!(replaced(&by_path), [(5, true), (6, true)]);
        let imported = source.replace("MetadataCommand;", "MetadataCommand; use std::os::unix::process::CommandExt as _;");
        assert_eq!(replaced(&imported), [(5, true)]);
        // A query's `exec()` starts nothing.
        let query = "fn run() { query.exec(); }";
        let (_, others) = super::starts_from_source(query, "src/example.rs").expect("source");
        assert!(others.is_empty());
    }
}
