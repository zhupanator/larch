//! `transfer` (#9828) on both fake forges: what keeps an owner at its work,
//! what refuses its record, and what the record holds.

use super::{Owner, advanced::EVIDENCE, first_job::ready, first_job::to_the_end};
use crate::bgjob_commands::ENV_JOB;
use crate::implement_epic_commands::{
    TransferArgs, Verb,
    advancing::transfer,
    bindings::{TEST_NEWEST_PROTOCOL, bgjob_registry_root, set_test_var},
    tests::left_jobs::left_jobs_tests::leave,
};
use larch_core::implement_epic::{
    advance::{TRANSFER_FILE, Transfer},
    forge::ForgeKind,
    table::StepState,
};
use std::{fs, path::PathBuf};

/// `transfer` of the owner's push, its words changed by `change`.
fn call(owner: &Owner, change: impl FnOnce(&mut TransferArgs)) -> Verb {
    let mut args = TransferArgs {
        run: PathBuf::from(&owner.run),
        step: "s1".to_owned(),
        prs: vec![owner.pr.clone()],
        heads: vec![owner.world.forge.state().changes[&owner.pr].head.clone()],
        file: owner.dir.join("evidence.md"),
        add: Vec::new(),
        transcripts: None,
    };
    change(&mut args);
    transfer(&args)
}

/// An owner of a loop's run with a completed push and its evidence.
fn pushed(kind: ForgeKind) -> Owner {
    let owner = ready(kind);
    owner.write("evidence.md", EVIDENCE);
    owner.context(160_000);
    owner
}

/// Refused for `why`, with nothing recorded.
fn refuses(owner: &Owner, why: &str, change: impl FnOnce(&mut TransferArgs)) {
    let said = call(owner, change).err().unwrap_or_else(|| panic!("{why}"));
    assert!(said.contains(why), "{why}: {said}");
    assert!(!owner.dir.join(TRANSFER_FILE).exists(), "{why}");
}

/// The owner goes on for `why`, with nothing recorded.
fn keeps(owner: &Owner, why: &str) {
    let said = call(owner, |_| ()).expect(why);
    assert_eq!(said.code, 0);
    assert!(said.lines[0].starts_with(why), "{why}: {:?}", said.lines);
    assert!(!owner.dir.join(TRANSFER_FILE).exists(), "{why}");
}

/// Acceptance 2: without proof that a transfer pays or is safe, the owner goes on.
fn an_owner_keeps_its_step(kind: ForgeKind) {
    let owner = ready(kind);
    owner.write("evidence.md", EVIDENCE);
    owner.context(160_000);
    let pairs = owner.world.run.read("run.tsv");
    let alone = pairs.lines().filter(|line| !line.starts_with("loop\t"));
    let alone: String = alone.flat_map(|line| [line, "\n"]).collect();
    owner.world.run.write("run.tsv", &alone).expect("run.tsv");
    keeps(&owner, "keep: the run is no loop's");
    owner.world.run.write("run.tsv", &pairs).expect("run.tsv");
    owner.context(1_000);
    keeps(&owner, "keep 1000: ");
    fs::remove_dir_all(&owner.transcripts).expect("transcripts");
    keeps(&owner, "keep context unread: ");
}

/// Behavior 1, 2 and 4: only a completed push with whole evidence, and nothing
/// left running, is recorded, and the record says whose and what it is.
fn only_a_completed_push_is_transferred(kind: ForgeKind) {
    let owner = pushed(kind);
    refuses(&owner, "one head for each PR", |args| args.heads.clear());
    refuses(&owner, "is not open at", |args| {
        args.heads = vec!["f".repeat(40)];
    });
    refuses(&owner, "grok", |args| args.add = vec!["grok".to_owned()]);
    owner.write("evidence.md", &EVIDENCE.replace("## left\n", "## rest\n"));
    refuses(&owner, "want the headings", |_| ());
    owner.write("evidence.md", EVIDENCE);

    let step = |change: &dyn Fn(&mut larch_core::implement_epic::table::Step)| {
        let mut table = owner.world.run.table().expect("table");
        change(table.get_mut("s1").expect("s1"));
        owner.world.run.save_table(&table).expect("table");
    };
    step(&|step| step.mr = vec!["o/app#99".to_owned()]);
    refuses(&owner, "leaves out o/app#99", |_| ());
    step(&|step| {
        step.mr.clear();
        step.state = StepState::Agreed;
    });
    refuses(&owner, "no issue step under way", |_| ());
    step(&|step| step.state = StepState::Doing);

    owner.log("start", "s1 fix");
    refuses(&owner, "the fixer of round 1 may still run", |_| ());
    owner.write("fixer-1.md", "handed back\n");
    let left = leave(&owner.dir, &bgjob_registry_root(), "green-1");
    refuses(&owner, "end these jobs first: green-1", |_| ());
    // In a job of its own it still waits for another, and never for itself (#10646).
    let _own = leave(&owner.dir, &bgjob_registry_root(), "transfer-1");
    let job = owner.dir.join("transfer-1").display().to_string();
    set_test_var(ENV_JOB, &job);
    refuses(&owner, "end these jobs first: green-1", |_| ());
    drop(left);

    let head = owner.world.forge.state().changes[&owner.pr].head.clone();
    let said = call(&owner, |_| ()).expect("transfer");
    assert!(
        said.lines[0].starts_with("transfer 160000: "),
        "{:?}",
        said.lines
    );
    let made = Transfer::parse(&owner.read(TRANSFER_FILE)).expect("record");
    assert!(made.is_of("s1", "s1 own", std::slice::from_ref(&owner.pr), &[head]));
    assert_eq!(
        (made.targets, made.evidence),
        (vec!["main".to_owned()], EVIDENCE.to_owned())
    );
}

/// #9829: one owner for a step has its push gone on with whatever its context.
fn a_kept_owner_transfers_each_push(kind: ForgeKind) {
    let owner = ready(kind);
    owner.write("evidence.md", EVIDENCE);
    set_test_var(TEST_NEWEST_PROTOCOL, "3");
    owner.world.run.write("protocol", "3\n").expect("protocol");
    for tokens in [1_000, 900_000] {
        owner.context(tokens);
        let said = call(&owner, |_| ()).expect("transfer");
        let first = &said.lines[0];
        assert!(first.starts_with("transfer: hand back `more`"), "{first}");
        assert!(owner.dir.join(TRANSFER_FILE).exists());
    }
}

/// A review that ran is gone on with by its owner.
fn a_reviewed_push_is_not_transferred(kind: ForgeKind) {
    let owner = pushed(kind);
    to_the_end(&owner);
    refuses(&owner, "a review of step s1 ran already", |_| ());
}

// Of a transfer, only the reading of the PRs differs by forge.
on_both! {
    push_on_github push_on_gitlab only_a_completed_push_is_transferred;
}

on_github! {
    keeps_on_github an_owner_keeps_its_step;
    each_push_on_github a_kept_owner_transfers_each_push;
    reviewed_on_github a_reviewed_push_is_not_transferred;
}
