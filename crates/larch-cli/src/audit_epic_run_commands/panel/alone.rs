//! One reviewer call with no session before or after it: a judge's, and those
//! of a repair's review (`run-and-debug review`).

use super::{CallOutcome, PanelUsage};
use crate::implement_epic_commands::{
    account::{EpicAccount, Running, owner},
    review_cli::{
        CallEnvironment, Called, Stop, call_environment, run_call, stop_signal, transport_reason,
    },
};
use larch_adapters::{accounts::require_vendor, vendor_reviewers::PanelCall};
use larch_core::implement_epic::{
    panel_pins::{Cli, Pin},
    settings::ProbeLimits,
};
use std::path::Path;

/// The environment of a call of `cli`, under the login of the records in
/// `run`. Until the guard is dropped, that login must stay the account's.
///
/// # Errors
/// Refuses a login that is not `cli`'s or not the records' own.
pub fn signed_in(run: &Path, cli: Cli) -> Result<(CallEnvironment, Option<Running>), String> {
    let account = EpicAccount::of_audit(run)?;
    let before = call_environment().accounts;
    let running = match before {
        Ok(_) => account.running(&before)?,
        Err(_) => None,
    };
    let given = call_environment();
    owner(&given.accounts, cli)?;
    require_vendor(&given.accounts, cli.program())?;
    Ok((given, running))
}

/// Call `pin`'s model in `workdir` with the one-line `prompt`, to its end or
/// the first signal. The transport writes in `output`.
///
/// # Errors
/// A call that could not be made.
pub async fn call(
    pin: &Pin,
    given: &CallEnvironment,
    limits: &ProbeLimits,
    (workdir, prompt, output): (&Path, &str, &Path),
) -> Result<Called, String> {
    let mut stop = Stop::new(stop_signal());
    // The first look catches the signals.
    let _ = stop.arrived().await;
    run_call(
        &PanelCall {
            cli: pin.cli,
            model: &pin.model,
            effort: pin.effort.as_deref().unwrap_or("-"),
            workdir,
            prompt,
            session: None,
            limits,
            output_dir: output,
            environment: &given.variables,
            codex_env_key: given.codex_env_key,
            codex_route: given.codex_route,
            codex_baseline: PanelUsage::default(),
        },
        &mut stop,
    )
    .await
}

/// A judge's answer, or why it gave none; `None` when it was stopped, which
/// spends no call. `setting` names the call's time limit.
///
/// # Errors
/// A login that ended, which spends no call either.
pub fn judged(
    called: &Called,
    cli: Cli,
    setting: &str,
) -> Result<Option<Result<String, String>>, String> {
    let why = || transport_reason(&called.result, cli, setting);
    match called.result.outcome {
        CallOutcome::Answered => Ok(Some(Ok(called.result.answer.clone()))),
        CallOutcome::Stopped => Ok(None),
        CallOutcome::NotLoggedIn => Err(why()),
        _ => Ok(Some(Err(why()))),
    }
}
