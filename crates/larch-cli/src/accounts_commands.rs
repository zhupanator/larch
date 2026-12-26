//! `larch accounts`: the one account procedure, for the skill and a terminal.
//!
//! The skill's commands print one JSON report each, and the terminal's wizard
//! asks the same questions as plain text. What to ask and do next is decided
//! by [`larch_adapters::account_setup`] alone.

use crate::implement_epic_commands::account::in_use;
use clap::{Args, Subcommand, ValueEnum};
use larch_adapters::{
    account_leftovers::LoginRecord,
    account_login::{ActionUnderWay, LoginFailure, OperatorPort, PrivateBrowser, Told},
    account_setup::{Begin, SetupEngine, SetupReport},
    runtime::{Cancellation, LarchRuntime, cancel_on_shutdown_signal},
};
use larch_core::{
    account_vendors,
    accounts::{
        setup::{Answers, DIRECTORY, Interface, Next, Question},
        signin::OperatorAction,
    },
};
use std::{
    env,
    fs::File,
    io::{self, Write as _},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Subcommand)]
pub enum AccountsCommand {
    /// Start or go on with an account operation, and print what is next.
    Plan(PlanArguments),
    /// Run the sign-in the operation waits for, in a private browser window.
    Login(StepArguments),
    /// Take the operator's answers to the open questions.
    Confirm(ConfirmArguments),
    /// Print the state of every configured login. Changes nothing.
    Check,
    /// Start the removal of one account.
    Remove(LabelArguments),
    /// Go through the whole procedure in this terminal.
    Wizard(WizardArguments),
    /// Write the terminal's larch-accounts command.
    InstallLauncher,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum Purpose {
    Setup,
    Repair,
    Replace,
    Cancel,
}

#[derive(Args)]
pub struct PlanArguments {
    /// What to start; without it, the operation under way or what is needed.
    #[arg(long = "for", value_enum)]
    purpose: Option<Purpose>,
    /// The account to repair or whose login to replace.
    #[arg(long)]
    label: Option<String>,
    #[arg(long)]
    vendor: Option<String>,
    /// Another directory to look for a sign-in in, as `<vendor>=<path>`.
    #[arg(long = "directory", value_parser = directory)]
    directories: Vec<(String, PathBuf)>,
}

#[derive(Args)]
pub struct StepArguments {
    #[arg(long)]
    operation: String,
    #[arg(long)]
    revision: String,
}

#[derive(Args)]
pub struct ConfirmArguments {
    #[command(flatten)]
    step: StepArguments,
    /// One answer, as `<question>=<answer>`; without an answer, none of a
    /// question's choices.
    #[arg(long = "answer", value_parser = answer)]
    answers: Vec<(String, String)>,
}

#[derive(Args)]
pub struct LabelArguments {
    #[arg(long)]
    label: String,
}

#[derive(Args)]
pub struct WizardArguments {
    /// check, setup, repair, replace, remove or cancel; without it, whatever
    /// is needed.
    action: Option<String>,
    /// The account, for repair, replace and remove.
    label: Option<String>,
    /// The vendor, for repair and replace.
    vendor: Option<String>,
}

fn answer(text: &str) -> Result<(String, String), String> {
    let (id, given) = text.split_once('=').ok_or("give <question>=<answer>")?;
    Ok((id.to_owned(), given.to_owned()))
}

fn directory(text: &str) -> Result<(String, PathBuf), String> {
    let (vendor, path) = text.split_once('=').ok_or("give <vendor>=<path>")?;
    let path = PathBuf::from(path);
    if path.is_absolute() {
        Ok((vendor.to_owned(), path))
    } else {
        Err("give an absolute path".to_owned())
    }
}

fn begin(
    purpose: Option<Purpose>,
    label: Option<String>,
    vendor: Option<String>,
    directories: Vec<(String, PathBuf)>,
) -> Result<Begin, String> {
    let named = || label.zip(vendor).ok_or("name the account and the vendor");
    Ok(match purpose {
        None => Begin::Continue,
        Some(Purpose::Setup) => Begin::Setup(directories),
        Some(Purpose::Cancel) => Begin::Cancel,
        Some(Purpose::Repair) => {
            let (label, vendor) = named()?;
            Begin::Repair { label, vendor }
        }
        Some(Purpose::Replace) => {
            let (label, vendor) = named()?;
            Begin::Replace { label, vendor }
        }
    })
}

/// Run `command`; its report goes to standard output.
pub fn run(command: AccountsCommand) -> ExitCode {
    let interface = if matches!(command, AccountsCommand::Wizard(_)) {
        Interface::Terminal
    } else {
        Interface::Session
    };
    let ran = with_engine(interface, |engine, runtime, cancellation| {
        let report = match command {
            AccountsCommand::Plan(given) => {
                let PlanArguments {
                    purpose,
                    label,
                    vendor,
                    directories,
                } = given;
                let begin = begin(purpose, label, vendor, directories)?;
                runtime.block_on(engine.plan(begin))
            }
            AccountsCommand::Login(step) => {
                let browser = Operator { terminal: false };
                let step = (step.operation.as_str(), step.revision.as_str());
                let report = sign_in(engine, runtime, cancellation, step, &browser);
                // The next question names who signed in, and a background
                // job keeps what is printed: `plan` asks it.
                report.map(|report| SetupReport {
                    next: Next::Nothing,
                    ..report
                })
            }
            AccountsCommand::Confirm(given) => {
                let ConfirmArguments { step, answers } = given;
                let mut by_question = Answers::new();
                for (id, answer) in answers {
                    let given = by_question.entry(id).or_default();
                    given.extend(Some(answer).filter(|answer| !answer.is_empty()));
                }
                runtime.block_on(engine.confirm(&step.operation, &step.revision, &by_question))
            }
            AccountsCommand::Check => runtime.block_on(engine.check()),
            AccountsCommand::Remove(LabelArguments { label }) => {
                runtime.block_on(engine.plan(Begin::Remove { label }))
            }
            AccountsCommand::InstallLauncher => {
                for note in engine.install_launcher()? {
                    println!("{note}");
                }
                return Ok(());
            }
            AccountsCommand::Wizard(given) => {
                return wizard(engine, runtime, cancellation, given);
            }
        }?;
        println!(
            "{}",
            serde_json::to_string(&report).map_err(|e| e.to_string())?
        );
        Ok(())
    });
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("larch accounts: {why}");
            ExitCode::FAILURE
        }
    }
}

fn with_engine(
    interface: Interface,
    run: impl FnOnce(&SetupEngine<'_>, &LarchRuntime, &Cancellation) -> Result<(), String>,
) -> Result<(), String> {
    let user_home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or("HOME is not set to an absolute path")?;
    let runtime = LarchRuntime::new().map_err(|error| error.to_string())?;
    let cancellation = Cancellation::new();
    let vendors = account_vendors();
    let engine = SetupEngine {
        vendors: &vendors,
        user_home: &user_home,
        variable: &|name| env::var_os(name),
        interface,
        in_use: &in_use,
    };
    run(&engine, &runtime, &cancellation)
}

/// Opens a private window; in a terminal without a supported browser, gives
/// the link to the operator there and nowhere else.
struct Operator {
    terminal: bool,
}

impl OperatorPort for Operator {
    fn act(
        &self,
        action: &OperatorAction,
        record: &LoginRecord,
    ) -> Result<Box<dyn ActionUnderWay>, LoginFailure> {
        if let (OperatorAction::PrivateBrowser(_), Some(browser)) =
            (action, PrivateBrowser::installed())
        {
            return browser.act(action, record);
        }
        if !self.terminal {
            return Err(LoginFailure::NoBrowser);
        }
        let mut terminal = File::options().write(true).open("/dev/tty")?;
        match action {
            OperatorAction::PrivateBrowser(link) => writeln!(
                terminal,
                "Open this sign-in link in a new private window and finish signing in there. Return here when you have finished.\n\n{}\n",
                link.expose()
            )?,
            OperatorAction::Instruction(text) => writeln!(terminal, "{text}")?,
        }
        Ok(Box::new(Told))
    }
}

/// Run one sign-in. A shutdown signal cancels it, and its command and browser
/// are still stopped before this returns.
fn sign_in(
    engine: &SetupEngine<'_>,
    runtime: &LarchRuntime,
    cancellation: &Cancellation,
    (id, revision): (&str, &str),
    operator: &dyn OperatorPort,
) -> Result<SetupReport, String> {
    runtime.block_on(async {
        let mut login = std::pin::pin!(engine.login(id, revision, operator, cancellation));
        tokio::select! {
            report = &mut login => report,
            _ = cancel_on_shutdown_signal(cancellation) => login.await,
        }
    })
}

fn wizard(
    engine: &SetupEngine<'_>,
    runtime: &LarchRuntime,
    cancellation: &Cancellation,
    given: WizardArguments,
) -> Result<(), String> {
    let WizardArguments {
        action,
        label,
        vendor,
    } = given;
    let start = match action.as_deref() {
        Some("check") => {
            show(&runtime.block_on(engine.check())?);
            return Ok(());
        }
        Some("remove") => Begin::Remove {
            label: label.ok_or("name the account to remove")?,
        },
        Some(name) => {
            let purpose = Purpose::from_str(name, false)
                .map_err(|_| "use check, setup, repair, replace, remove or cancel")?;
            begin(Some(purpose), label, vendor, Vec::new())?
        }
        None => Begin::Continue,
    };
    let mut report = runtime.block_on(engine.plan(start))?;
    loop {
        show(&report);
        let step = report.operation.clone().zip(report.revision.clone());
        let (id, revision) = step.unwrap_or_default();
        report = match &report.next {
            Next::Nothing => return Ok(()),
            Next::Apply => runtime.block_on(engine.plan(Begin::Continue))?,
            Next::Login { instruction } => {
                println!("{instruction}");
                if !report.notes.is_empty() && !line("Try again? [y/n] ")?.starts_with('y') {
                    println!("Go on later with larch-accounts.");
                    return Ok(());
                }
                let operator = Operator { terminal: true };
                let step = (id.as_str(), revision.as_str());
                let report = sign_in(engine, runtime, cancellation, step, &operator)?;
                if cancellation.is_cancelled() {
                    println!("Stopped; go on later with larch-accounts.");
                    return Ok(());
                }
                report
            }
            Next::Ask { questions } => {
                let mut answers = Answers::new();
                for question in questions {
                    answers.insert(question.id.clone(), ask(question)?);
                }
                match runtime.block_on(engine.confirm(&id, &revision, &answers)) {
                    Ok(report) => report,
                    Err(why) => {
                        println!("{why}");
                        runtime.block_on(engine.plan(Begin::Continue))?
                    }
                }
            }
        };
    }
}

fn show(report: &SetupReport) {
    for account in &report.accounts {
        println!("{} {}: {}", account.label, account.name, account.state);
        if !account.usable || account.repair {
            println!("  {}", account.detail);
        }
    }
    for note in &report.notes {
        println!("{note}");
    }
}

fn line(prompt: &str) -> Result<String, String> {
    print!("{prompt}");
    io::stdout().flush().map_err(|error| error.to_string())?;
    let mut text = String::new();
    match io::stdin().read_line(&mut text) {
        Ok(0) => Err("no answer; go on later with larch-accounts".to_owned()),
        Ok(_) => Ok(text.trim().to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// Ask one question until its answer is one of its choices.
fn ask(question: &Question) -> Result<Vec<String>, String> {
    println!("\n{}", question.text);
    for (index, choice) in question.choices.iter().enumerate() {
        println!("  {}. {}", index + 1, choice.label);
    }
    let prompt = match (question.multiple, question.directory) {
        (true, _) => "Numbers, separated by spaces, or nothing for none: ",
        (false, true) => "A number, or the path of another directory: ",
        (false, false) => "A number: ",
    };
    loop {
        let given = line(prompt)?;
        if question.directory && (given.starts_with('/') || given.starts_with("~/")) {
            return Ok(vec![format!("{DIRECTORY}{given}")]);
        }
        let chosen: Option<Vec<String>> = given
            .split_whitespace()
            .map(|number| {
                let index = number.parse::<usize>().ok()?.checked_sub(1)?;
                Some(question.choices.get(index)?.answer.clone())
            })
            .collect();
        if let Some(chosen) = chosen
            && (question.multiple || chosen.len() == 1)
        {
            return Ok(chosen);
        }
    }
}
