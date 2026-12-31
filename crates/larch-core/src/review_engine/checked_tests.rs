#[cfg(test)]
mod review_engine_checked_tests {
    use super::super::{
        call::{CallId, Duty},
        checked::{Checked, form, read_answer},
        claims::Sorting,
        left::Cause,
        record::{RecordRef, read, write},
        repairs::{Due, Repairs, answered},
        subject::{Assignment, Commit, ItemId, Party, Place, Revision, Severity, Unit},
    };

    fn commit(digit: char) -> Commit {
        Commit::new(&digit.to_string().repeat(40)).expect("commit")
    }

    fn place(round: u8) -> Place {
        Place {
            subject: "acme/widgets#7".to_owned(),
            unit: Unit::Child {
                step: "7b".to_owned(),
            },
            round,
        }
    }

    fn revisions() -> Vec<Revision> {
        vec![Revision {
            of: "acme/widgets#12".to_owned(),
            base: commit('a'),
            head: commit('c'),
        }]
    }

    fn call() -> CallId {
        CallId {
            place: place(2),
            reviewer: Party::new("child-generic").expect("party"),
            stands_for: None,
            assignment: Assignment::new("whole").expect("assignment"),
            duty: Duty::Check,
            part: 1,
            attempt: 1,
        }
    }

    fn due(cause: Cause) -> Due {
        Due {
            cause,
            severity: Severity::Critical,
            failure: "a cut file reads as empty".to_owned(),
            required: "it is refused by name".to_owned(),
            cases: Vec::new(),
            proof: "cut the file after each byte".to_owned(),
        }
    }

    /// Two items that are answered as repaired, and a job that is left.
    fn repairs() -> (Repairs, RecordRef) {
        let item = |id: &str| Cause::Item(ItemId::new(id).expect("item id"));
        let due = [
            due(item("7b-1")),
            due(item("7b-2")),
            due(Cause::Job("CI/test".to_owned())),
        ];
        let fixed = |id: &str| {
            format!(
                "## {id}. fixed in {}\nchange: it asks for the length\nfailed: run checks/1: it fails\ncase 1: test cut: refused\nnearby: none: no other reader\nrecovery: none: it writes nothing\nelsewhere: no other\n",
                commit('c')
            )
        };
        let text = format!(
            "{}{}## job CI/test. left: target: main has it too\n",
            fixed("7b-1"),
            fixed("7b-2")
        );
        let repairs = answered((&place(1), &revisions()), &due, &text, &|_| true).expect("answers");
        let text = write(&repairs).expect("written");
        let named = RecordRef::of(&repairs, &text);
        (repairs, named)
    }

    fn answer(body: &str) -> String {
        format!(
            "I looked.\n<<<IMPLEMENT-EPIC-ANSWER\nheads: ccccccc\nread: src/a.rs\n{body}\nIMPLEMENT-EPIC-ANSWER>>>\n"
        )
    }

    fn check(body: &str) -> Result<Checked, String> {
        let (repairs, named) = repairs();
        read_answer(&call(), (&repairs, &named), &revisions(), &answer(body))
            .map_err(|fault| fault.to_string())
    }

    const SPLIT: &str = "\
## 7b-2. done: refused at every byte
## 7b-1. not done: an empty tail still passes
  as src/a.rs:9 shows

## new 1. the lock is never released
at: src/a.rs:20
older: main has the same lines

After a refusal the lock stays.
new: 1";

    /// An incomplete repair stays due under its own condition, and the
    /// regression is a claim for the judge.
    #[test]
    fn an_incomplete_repair_and_a_new_claim_stay_apart() {
        let (repairs, _) = repairs();
        let checked = check(SPLIT).expect("read");
        assert_eq!(checked.still_due(&repairs), repairs.due[..1]);
        assert_eq!(
            checked.verdicts[0].why,
            "an empty tail still passes\n  as src/a.rs:9 shows"
        );
        let inventory = checked.inventory();
        assert_eq!(inventory.sorting, Sorting::Pending);
        assert_eq!(inventory.claims.len(), 1);
        assert_eq!(inventory.claims[0].at, "src/a.rs:20");
        assert_eq!(
            inventory.claims[0].older.as_deref(),
            Some("main has the same lines")
        );
        assert_eq!(
            inventory.claims[0].texts,
            ["After a refusal the lock stays."]
        );
        assert_eq!(check(SPLIT).expect("again").inventory(), inventory);
        write(&inventory).expect("an inventory its reader takes");
        let text = write(&checked).expect("written");
        assert_eq!(read("check", Some(&text), &call()), Ok(Some(checked)));
    }

    #[test]
    fn a_check_with_nothing_new_leaves_nothing_due() {
        let checked = check("## 7b-1. done: a\n## 7b-2. done: b\nnew: 0").expect("read");
        assert_eq!(checked.still_due(&repairs().0), []);
        assert_eq!(checked.inventory().claims, []);
    }

    #[test]
    fn an_answer_that_misses_or_adds_something_is_refused() {
        for (body, fault) in [
            ("## 7b-1. done: a\nnew: 0", "not judged: 7b-2"),
            (
                "## 7b-1. done: a\n## 7b-1. done: a\nnew: 0",
                "7b-1 is judged twice",
            ),
            ("## 7b-1. perhaps\nnew: 0", "neither `done: `"),
            (
                "## 7b-1. done: a\n## job CI/test. done: a\nnew: 0",
                "is no repair checked",
            ),
            (
                "## 7b-1. done: a\n## 7b-2. done: b\nnew: 1",
                "differs from the 0 new claims",
            ),
            ("## 7b-1. done: a\n## 7b-2. done: b", "no `new: <count>`"),
            ("## 7b-1. done:  \n## 7b-2. done: b\nnew: 0", "7b-1"),
            (
                "## 7b-1. done: a\n## 7b-2. done: b\n## new 2. x\nnew: 1",
                "not numbered",
            ),
            (
                "## 7b-1. done: a\n## 7b-2. done: b\n## new 1. x\ntext\nnew: 1",
                "new claim 1",
            ),
            ("so\n## 7b-1. done: a\nnew: 0", "text before"),
            ("new: 0", "not judged: 7b-1, 7b-2"),
        ] {
            let why = check(body).expect_err(body);
            assert!(why.contains(fault), "{body}: {why}");
        }
        let (repairs, named) = repairs();
        let other = answer(SPLIT).replace("ccccccc", "ddddddd");
        assert!(read_answer(&call(), (&repairs, &named), &revisions(), &other).is_err());
        assert!(read_answer(&call(), (&repairs, &named), &revisions(), "I looked.").is_err());
    }

    #[test]
    fn the_form_names_every_repair_and_no_job_that_was_left() {
        let (repairs, _) = repairs();
        let form = form(&repairs, &revisions());
        assert!(form.contains(&format!("heads: {}\n", commit('c'))));
        assert!(form.contains("## 7b-1. <done or not done>") && form.contains("## 7b-2. "));
        assert!(!form.contains("CI/test"));
    }
}
