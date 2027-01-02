#[cfg(test)]
mod shared_notes_tests {
    use super::super::super::ops::{Op, RunLists, apply, set_field};
    use super::super::super::reformat::may_limit;
    use super::super::super::table::{STATE_TABLE, StepKind, StepState, parse_rows_by_name};
    use super::super::*;

    const RULES: &str = "Every implementer, fixer and reviewer must read both rule files of the repository in full before writing or judging code. Read changed rules again.";

    fn table(notes: &[&str]) -> StateTable {
        let steps = notes.iter().enumerate().map(|(index, note)| {
            let mut step = Step::new(
                &format!("s{}", index + 1),
                StepKind::Issue,
                Some(&format!("acme/app#{}", index + 1)),
            );
            (*note).clone_into(&mut step.note);
            step
        });
        let mut table = StateTable::new(steps.collect());
        table.protocol = 2;
        table
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn notes(table: &StateTable) -> Vec<String> {
        table.steps.iter().map(|step| step.note.clone()).collect()
    }

    /// `table` written and read again, as every command and session does.
    fn reread(table: &StateTable) -> StateTable {
        let read = StateTable::parse_for(&table.render(), 2).expect("reads back");
        assert_eq!(&read, table);
        read
    }

    /// The table's text with `from` replaced by `to`.
    fn damaged(table: &StateTable, from: &str, to: &str) -> StateTable {
        let text = table.render();
        assert!(text.contains(from), "{from}");
        StateTable::parse_for(&text.replacen(from, to, 1), 2).expect("still a table")
    }

    /// The pattern of #9913: 30 notes, all with one passage of 621 characters and
    /// 18 with a further one, between and before texts of their own.
    fn thirty() -> StateTable {
        let long = |word: &str, length: usize| {
            let mut text = String::new();
            while text.len() < length - 1 {
                text.push_str(word);
                text.push(' ');
            }
            text.truncate(length - 1);
            text.trim_end().to_owned() + "."
        };
        let (all, most) = (long("read the rule files", 621), long("operator says", 279));
        let notes: Vec<String> = (0..30)
            .map(|index| match index {
                0..18 => format!("{all} {most} Item {index}; left: x{index}"),
                18..25 => format!("reformat paths: a{index}.rs; {all}"),
                _ => all.clone(),
            })
            .collect();
        table(&notes.iter().map(String::as_str).collect::<Vec<_>>())
    }

    #[test]
    fn a_change_in_a_state_renews_the_digests_and_mends_nothing() {
        let mut table = table(&["Read acme/app#7 first. own", "of acme/app#8"]);
        define(&mut table, "rules", "Read acme/app#7 first.").expect("defined");
        join(&mut table, "rules", &names(&["s1"])).expect("joined");
        let moved = |text: &str| text.replace("acme/app", "new/r");
        let now = StateTable::parse_for(&rewritten(&table.render(), moved), 2).expect("a table");
        assert_eq!(
            notes(&now),
            notes(&table)
                .iter()
                .map(|note| moved(note))
                .collect::<Vec<_>>()
        );
        assert_eq!(now.steps[0].shared, ["rules"]);
        assert_eq!(now.held_notes(), [] as [String; 0]);

        let cut = damaged(&table, "first.", "fir");
        let now = StateTable::parse_for(&rewritten(&cut.render(), moved), 2).expect("a table");
        assert_eq!(now.held_notes(), cut.held_notes());
        assert_eq!(now.held_notes().len(), 1);
        assert_eq!(rewritten("of acme/app#8\n", moved), "of new/r#8\n");

        // A step may be called `shared`, in the block as in the file.
        for shared in [false, true] {
            let mut named = self::table(&["Read acme/app#7 first."]);
            named.steps[0].name = "shared".to_owned();
            if shared {
                define(&mut named, "rules", "Read acme/app#7 first.").expect("defined");
                join(&mut named, "rules", &names(&["shared"])).expect("joined");
            }
            let file = rewritten(&named.render(), moved);
            // A note with a fence of its own gets the table a longer one.
            for fence in ["```", "````", "``````"] {
                let block =
                    |text: &str| format!("Protocol: 2\n\n{fence}state.tsv\n{text}{fence}\n");
                assert_eq!(rewritten(&block(&named.render()), moved), block(&file));
            }
            let now = StateTable::parse_for(&file, 2).expect("a table");
            assert_eq!(now.steps[0].issue.as_deref(), Some("new/r#1"));
            assert_eq!(notes(&now), ["Read new/r#7 first."]);
            assert_eq!(now.held_notes(), [] as [String; 0]);
        }
        assert_eq!(
            rewritten("shared\tacme/app#1\n", moved),
            "shared\tnew/r#1\n"
        );

        // The change would give a cut text the end it lost.
        let mut other = self::table(&["own"]);
        define(&mut other, "rules", "Read acme/app2").expect("defined");
        join(&mut other, "rules", &names(&["s1"])).expect("joined");
        let cut = damaged(&other, "acme/app2\n", "acme/app\n");
        let now = rewritten(&cut.render(), |text| text.replace("acme/app", "acme/app2"));
        let now = StateTable::parse_for(&now, 2).expect("a table");
        assert_eq!(now.held_notes().len(), 1);
    }

    #[test]
    fn repeated_passages_move_and_every_note_stays_to_the_byte() {
        let mut table = thirty();
        let before = (notes(&table), table.render());
        let gathered = gather(&mut table).expect("moved");
        assert_eq!(notes(&table), before.0);
        assert_eq!(
            gathered
                .iter()
                .map(|one| one.steps.len())
                .collect::<Vec<_>>(),
            [30, 18]
        );
        let text = table.render();
        for one in &gathered {
            assert_eq!(text.matches(&one.text).count(), 1, "{}", one.name);
        }
        let left = before.1.len() - 29 * 621 - 17 * 279;
        assert!(
            text.len() < left + 1000,
            "{} of {}",
            text.len(),
            before.1.len()
        );
        assert_eq!(notes(&reread(&table)), before.0);
        assert_eq!(
            gather(&mut table),
            Ok(Vec::new()),
            "nothing is left to move"
        );
        // Too little to be worth a move, and a record of one step, stay.
        for note in ["short; one", &format!("left: {}", "waits ".repeat(40))] {
            assert_eq!(gather(&mut self::table(&[note, note])), Ok(Vec::new()));
        }
    }

    #[test]
    fn a_table_without_shared_notes_is_written_as_before() {
        let table = table(&["never rebased", ""]);
        let text = table.render();
        assert!(text.starts_with("step\tkind\t"));
        parse_rows_by_name(&text, &STATE_TABLE).expect("an older larch reads it");
    }

    #[test]
    fn protocol_three_has_the_form_too() {
        let mut second = table(&["own"]);
        define(&mut second, "rules", RULES).expect("stored");
        join(&mut second, "rules", &names(&["s1"])).expect("named");
        let third = StateTable::parse_for(&second.render(), 3).expect("reads");
        assert_eq!(notes(&third), notes(&second));
        assert_eq!(third.render(), second.render());
    }

    #[test]
    fn a_larch_that_does_not_know_the_form_refuses_it() {
        let mut table = table(&["own"]);
        define(&mut table, "rules", RULES).expect("stored");
        // Stored and not yet named, and named.
        for _ in 0..2 {
            let error = parse_rows_by_name(&table.render(), &STATE_TABLE).unwrap_err();
            assert_eq!(error, "the header names an unknown column `shared`");
            join(&mut table, "rules", &names(&["s1"])).expect("named");
        }
    }

    #[test]
    fn directives_work_from_a_shared_note_the_own_text_and_both() {
        for (shared, note) in [
            ("reformat paths: a.rs, b.rs", "|x| ; own"),
            (RULES, "reformat paths: a.rs ; |x|"),
            ("paths: a.rs, b.rs and never rebased", "reformat |x|"),
        ] {
            let mut table = table(&[""]);
            define(&mut table, "x", shared).expect("stored");
            set_field(&mut table, "s1", "note", note, false).expect("named");
            let step = &reread(&table).steps[0];
            assert_eq!(step.note, note.replace("|x|", shared));
            assert!(may_limit(&step.note) && step.shared == ["x"], "{note}");
        }
        let mut table = table(&["commits kept"]);
        define(&mut table, "x", "never rebased").expect("stored");
        join(&mut table, "x", &names(&["s1"])).expect("named");
        assert_eq!(table.steps[0].note, "commits kept ; never rebased");
        assert!(table.steps[0].keeps_commits());
    }

    #[test]
    fn a_step_joins_and_leaves_and_its_records_stay_its_own() {
        let mut table = table(&["own", &format!("before. {RULES} after"), ""]);
        define(&mut table, "rules", RULES).expect("stored");
        let all = names(&["s1", "s2", "s3"]);
        assert_eq!(join(&mut table, "rules", &all), Ok(all.clone()));
        assert_eq!(join(&mut table, "rules", &all), Ok(Vec::new()), "once");
        assert_eq!(
            notes(&table),
            [
                format!("own ; {RULES}"),
                format!("before. {RULES} after"),
                RULES.to_owned()
            ]
        );
        // What larch writes into a note later keeps the name where it stands.
        let step = table.get_mut("s1").expect("s1");
        step.note = with_note(&step.note, "left: the docs");
        let mut table = reread(&table);
        assert!(
            table
                .render()
                .contains("\town ; |rules| ; left: the docs\t")
        );
        leave(&mut table, "rules", &all).expect("left");
        assert_eq!(
            notes(&table),
            ["own ; left: the docs", "before.  after", ""]
        );
        assert!(join(&mut table, "other", &all).is_err());
        assert!(join(&mut table, "rules", &names(&["s9"])).is_err());
    }

    #[test]
    fn a_new_note_never_loses_a_shared_one_unsaid() {
        let mut table = table(&["own"]);
        define(&mut table, "rules", RULES).expect("stored");
        join(&mut table, "rules", &names(&["s1"])).expect("named");
        let kept = table.clone();
        let mut set = |text: &str| {
            table = kept.clone();
            set_field(&mut table, "s1", "note", text, false).map(|()| table.steps[0].clone())
        };
        // The whole note, as a command prints it, or the name.
        for text in [format!("new. {RULES}"), "new. |rules|".to_owned()] {
            let step = set(&text).expect("named");
            assert_eq!(
                (step.note, step.shared),
                (format!("new. {RULES}"), names(&["rules"]))
            );
        }
        for text in [
            "new",
            "-",
            "|rules| |rules|",
            "|rules| |x|",
            "a | b",
            "|rules",
        ] {
            set(text).unwrap_err();
        }
        let twice = set(&format!("{RULES} |rules|")).unwrap_err();
        assert!(twice.contains("twice"), "{twice}");
    }

    #[test]
    fn an_edit_reaches_the_steps_not_finished() {
        let mut table = table(&["a", "b", "c", "d"]);
        define(&mut table, "rules", RULES).expect("stored");
        join(&mut table, "rules", &names(&["s1", "s2", "s3"])).expect("named");
        table.get_mut("s1").expect("s1").state = StepState::Done;
        table.get_mut("s2").expect("s2").state = StepState::Review;
        let changed = define(&mut table, "rules", "Read the new rules.");
        assert_eq!(changed, Ok(names(&["s2", "s3"])));
        let ran = format!("a ; {RULES}");
        let now = |own: &str| format!("{own} ; Read the new rules.");
        assert_eq!(notes(&table), [ran.clone(), now("b"), now("c"), "d".into()]);
        let mut table = reread(&table);
        assert_eq!(table.shared.names().collect::<Vec<_>>(), ["rules"]);
        // The next change keeps both earlier texts, each once.
        table.get_mut("s2").expect("s2").state = StepState::Dropped;
        define(&mut table, "rules", "Third.").expect("stored");
        let mut table = reread(&table);
        assert_eq!(notes(&table)[..3], [ran, now("b"), "c ; Third.".into()]);
        assert_eq!(table.render().matches(RULES).count(), 1);
        // The same text again changes nothing.
        let before = table.clone();
        assert_eq!(define(&mut table, "rules", "Third."), Ok(Vec::new()));
        assert_eq!(table, before);
        // A finished step's note is no more changed by naming.
        join(&mut table, "rules", &names(&["s1"])).unwrap_err();
        leave(&mut table, "rules", &names(&["s2"])).unwrap_err();
    }

    #[test]
    fn each_fault_holds_the_steps_that_name_it_and_no_other() {
        let mut table = table(&["own ; |rules|", "own"]);
        table.steps[0].note = "own".to_owned();
        define(&mut table, "rules", RULES).expect("stored");
        join(&mut table, "rules", &names(&["s1"])).expect("named");
        let line = table.shared.render();
        let cut = &RULES[..RULES.len() - 9];
        for (from, to, why) in [
            (line.as_str(), String::new(), "there is no shared note"),
            (line.as_str(), format!("{line}{line}"), "is there twice"),
            (RULES, String::new(), "missing its text"),
            (RULES, cut.to_owned(), "cut short"),
            ("\town ; |rules|", "\t|rules| |rules|".into(), "twice"),
            ("|rules|\t", "|rules\t".into(), "names no shared note"),
        ] {
            let mut broken = damaged(&table, from, &to);
            let step = broken.steps[0].clone();
            let fault = step.note_fault.clone().expect("held");
            assert!(fault.contains(why), "{fault}");
            assert!(step.note.contains("|rules"), "never a shorter note");
            assert!(broken.steps[1].note_fault.is_none());
            assert_eq!(
                StateTable::parse_for(&broken.render(), 2).as_ref(),
                Ok(&broken)
            );
            // No start, and the other step goes on.
            let mut lists = RunLists::default();
            let error = apply(&mut broken, &mut lists, "s1", &Op::Start).unwrap_err();
            assert!(error.contains(&fault), "{error}");
            apply(&mut broken, &mut lists, "s2", &Op::Start).expect("starts");
            // Storing the note again mends its own faults, and `set` the row's.
            define(&mut broken, "rules", RULES).expect("stored");
            if broken.steps[0].note_fault.is_some() {
                set_field(&mut broken, "s1", "note", "own ; |rules|", false).expect("set");
            }
            assert_eq!(broken.steps[0], table.steps[0]);
        }
    }

    #[test]
    fn a_finished_step_whose_text_is_lost_never_gets_another() {
        let mut kept = table(&["own", "own"]);
        define(&mut kept, "rules", RULES).expect("stored");
        join(&mut kept, "rules", &names(&["s1", "s2"])).expect("named");
        kept.steps[0].state = StepState::Done;
        let broken = damaged(&kept, RULES, &RULES[..40]);
        let mut same = broken.clone();
        define(&mut same, "rules", RULES).expect("stored");
        assert_eq!(same, kept, "the text recorded mends both");
        let mut other = broken;
        define(&mut other, "rules", "Another text.").expect("stored");
        define(&mut other, "rules", "A third.").expect("stored");
        let other = reread(&other);
        assert!(other.steps[0].note_fault.is_some());
        assert_eq!(other.steps[1].note, "own ; A third.");
    }

    #[test]
    fn a_shared_note_holds_only_what_many_steps_can_share() {
        let mut table = table(&["own"]);
        for text in [
            "",
            " \n ",
            "a | b",
            "x; left: the docs",
            "holds: s2",
            "repairs C1-R1-F1",
            "counts unknown: rounds",
            "split: part 1 of the split posted on o/r#2; parts s1",
            "read /Users/someone/rules.md",
        ] {
            define(&mut table, "rules", text).unwrap_err();
        }
        for name in ["", "a b", "rules@1", "|"] {
            define(&mut table, name, RULES).unwrap_err();
        }
        define(&mut table, "rules", "parts missing").expect("no split's");
        define(&mut table, "rules", "two\nlines").expect("stored");
        assert_eq!(table.shared.text("rules"), Ok("two lines"));
    }
}
