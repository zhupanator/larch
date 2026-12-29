//! `parallel`: a changed `Parallel:` limit, in the epic's description for
//! the next sessions and in the run's `parallel.tsv` for the next pass of
//! `next` (#10081).

use super::{
    Outcome, ParallelArgs, Run, Verb,
    binding::{Pace, with_forge},
    rule::{Change, write_change},
};
use larch_core::implement_epic::{
    draft::{PARALLEL_TSV, check_parallel, parallel_setting, render_parallel},
    forge::RunForge,
    settings::Settings,
};

pub fn parallel(args: &ParallelArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        return Err("parallel is protocol 2's".to_owned());
    }
    let settings = Run::settings()?;
    with_forge(&run.epic(), async |forge, pace| {
        change_limit(&run, forge, pace, &settings, &args.project, args.n).await
    })
}

/// Set `project`'s line of the epic to `n`, then save the lines of the
/// description read back for `next`. Run again after a failure, it finds the
/// line there and saves it.
///
/// # Errors
/// Refuses a project or number that no line takes, before any call, and as
/// [`write_change`] does; the run's saved lines then stay as they were.
pub async fn change_limit(
    run: &Run,
    forge: &dyn RunForge,
    pace: &Pace,
    settings: &Settings,
    project: &str,
    n: usize,
) -> Result<Outcome, String> {
    let line = parallel_setting(project, n)?;
    let epic = run.epic();
    let change = Change::Parallel { project, n };
    let written = write_change(forge, pace, settings, &epic, &change).await?;
    run.write(PARALLEL_TSV, &render_parallel(&written.body))?;
    let mut lines = vec![format!("parallel\t{}\t{project}\t{n}", written.word)];
    lines.extend(
        check_parallel(&line, &run.table()?)
            .warnings
            .iter()
            .map(|warning| format!("warning {warning}")),
    );
    lines.extend(written.left);
    Ok(Outcome::ok(lines))
}
