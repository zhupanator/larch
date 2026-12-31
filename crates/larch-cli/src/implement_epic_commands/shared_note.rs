//! `shared-note` (#10051): store, change, name and take out the notes that
//! several steps share, and move repeated passages into them.

use super::{Outcome, Run, SharedNoteArgs, Verb, read_file, recording::StateLock};
use larch_core::implement_epic::{
    shared_notes::{define, gather, join, leave, mark},
    table::StateTable,
};

/// `larch implement-epic shared-note --run <run> ...`: one change of the state
/// table, saved whole or not at all.
///
/// # Errors
/// Refuses what the change refuses, and arguments that ask for nothing.
pub fn shared_note(args: &SharedNoteArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let text = args.file.as_deref().map(read_file).transpose()?;
    let _lock = StateLock::take(&run, "shared-note")?;
    let mut table = run.table()?;
    let lines = if args.gather {
        gathered(&mut table)?
    } else {
        changed(&mut table, args, text.as_deref())?
    };
    table.validate()?;
    run.save_table(&table)?;
    Ok(Outcome::ok(lines))
}

/// `--gather`: a line for each passage moved, and the notes' size before and
/// after.
fn gathered(table: &mut StateTable) -> Result<Vec<String>, String> {
    let before = table.render().chars().count();
    let mut lines: Vec<String> = gather(table)?
        .into_iter()
        .map(|moved| {
            format!(
                "gathered {} {} {}",
                moved.name,
                moved.text.chars().count(),
                moved.steps.join(",")
            )
        })
        .collect();
    let after = table.render().chars().count();
    lines.push(format!("state table {before} -> {after} characters"));
    Ok(lines)
}

/// `--name`: store its text, then name it in the steps given or take it out.
fn changed(
    table: &mut StateTable,
    args: &SharedNoteArgs,
    text: Option<&str>,
) -> Result<Vec<String>, String> {
    let name = args.name.as_deref().ok_or("give --name or --gather")?;
    let steps: Vec<String> = if args.open {
        let open = table.steps.iter().filter(|step| !step.state.is_finished());
        open.map(|step| step.name.clone()).collect()
    } else {
        args.steps.clone()
    };
    if text.is_none() && steps.is_empty() {
        return Err("nothing to do: give --file, --steps or --open".to_owned());
    }
    let mut lines = Vec::new();
    if let Some(text) = text {
        let reached = define(table, name, text)?;
        lines.push(format!("stored {name} {}", super::steps::dashed(&reached)));
    }
    if !steps.is_empty() {
        let (word, reached) = if args.off {
            ("left", leave(table, name, &steps)?)
        } else {
            ("named", join(table, name, &steps)?)
        };
        lines.push(format!(
            "{word} {} {}",
            mark(name),
            super::steps::dashed(&reached)
        ));
    }
    Ok(lines)
}
