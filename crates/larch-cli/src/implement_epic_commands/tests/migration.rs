//! `migrate --step --head` on an epic that larch 61.4.0 migrated from
//! protocol 1 (#9141), on both fake forges: the answer to a head that did
//! not resolve then, its dry run, and what is refused.
//!
//! `tests/fixtures/implement-epic/migrated/<forge>/` holds that epic, whose
//! sessions larch 58 ran: `epic.txt` is its description as the migration left
//! it, with `HEAD-OF-<step>` for the head of each open PR, and `forge.json`
//! the rest of the fake forge (issues, comments, PRs).
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod migration_tests {
    use super::super::{World, block_on, lines, loop_ledger::loop_ledger_tests::Loop, names};
    use crate::implement_epic_commands::{
        RunArgs,
        checkpoint::waiting_check,
        migrating::{Answer, Migrated, Request, migrate_now},
        steps,
    };
    use larch_core::implement_epic::{
        blocks::{self, DurableState, parts},
        forge::{ChangeState, Closer, Comment, ForgeKind, Mergeability},
        ops::ChildStatus,
        table::StepState,
    };
    use larch_test_support::{FakeChange, FakeIssue, LostWrite, run_account};
    use serde_json::Value;
    use std::{fs, path::Path};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// The open PRs of the migrated epic: step and short head.
    const OPEN: [(&str, &str); 4] = [
        ("s2", "b2b2b2b"),
        ("s3", "c3c3c3c"),
        ("s4", "e5e5e5e"),
        ("r1", "c0ffee1"),
    ];

    fn comments_from(value: &Value) -> Vec<Comment> {
        value
            .as_array()
            .expect("comments")
            .iter()
            .map(|comment| Comment {
                id: text(&comment["id"]),
                author: text(&comment["author"]),
                // The frozen files hold no id; the run's account wrote them all.
                author_id: run_account().id,
                trusted: comment["trusted"].as_bool().expect("trusted"),
                body: text(&comment["body"]),
                created_at: String::new(),
                system: false,
                internal: false,
            })
            .collect()
    }

    fn text(value: &Value) -> String {
        value.as_str().expect("text").to_owned()
    }

    fn optional(value: &Value) -> Option<String> {
        value.as_str().map(str::to_owned)
    }

    fn status_from(value: &Value) -> Option<ChildStatus> {
        value.as_str().map(|name| match name {
            "ToDo" => ChildStatus::ToDo,
            "InProgress" => ChildStatus::InProgress,
            "Done" => ChildStatus::Done,
            "NotPlanned" => ChildStatus::NotPlanned,
            other => panic!("unknown status {other}"),
        })
    }

    /// Put the migrated epic on `world`'s fake forge.
    pub(in crate::implement_epic_commands::tests) fn load_migrated(world: &World, kind: ForgeKind) {
        let forge_name = match kind {
            ForgeKind::GitHub => "github",
            ForgeKind::GitLab => "gitlab",
        };
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/implement-epic/migrated")
            .join(forge_name);
        let n = names(kind);
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).expect(name);
        let epic_body = read("epic.txt");
        let forge: Value = serde_json::from_str(&read("forge.json")).expect("forge.json");
        for project in forge["projects"].as_array().expect("projects") {
            world.forge.add_project(project.as_str().expect("project"));
        }
        let mut state = world.forge.state();
        state.next_number = forge["next_number"].as_u64().expect("next_number");
        for (reference, issue) in forge["issues"].as_object().expect("issues") {
            let body = if reference == n.epic {
                epic_body.clone()
            } else {
                text(&issue["body"])
            };
            let closer = match &issue["closer"] {
                Value::Null => None,
                Value::String(_) => Some(Closer::Other(None)),
                change => Some(Closer::Change(text(&change["change"]))),
            };
            state.issues.insert(
                reference.clone(),
                FakeIssue {
                    title: text(&issue["title"]),
                    body,
                    open: issue["open"].as_bool().expect("open"),
                    status: status_from(&issue["status"]),
                    labels: issue["labels"]
                        .as_array()
                        .expect("labels")
                        .iter()
                        .map(text)
                        .collect(),
                    comments: comments_from(&issue["comments"]),
                    closer,
                    parent: optional(&issue["parent"]),
                    blocked_by: Vec::new(),
                    author: Some(run_account()),
                    edits: Vec::new(),
                    edits_unreadable: false,
                    resolution: None,
                    closed_at: None,
                    members_only: false,
                },
            );
        }
        for (reference, change) in forge["changes"].as_object().expect("changes") {
            let state_name = text(&change["state"]);
            let mergeable = text(&change["mergeable"]);
            state.changes.insert(
                reference.clone(),
                FakeChange {
                    project: text(&change["project"]),
                    state: match state_name.as_str() {
                        "Open" => ChangeState::Open,
                        "Merged" => ChangeState::Merged,
                        "Closed" => ChangeState::Closed,
                        other => panic!("unknown change state {other}"),
                    },
                    head: text(&change["head"]),
                    branch: text(&change["branch"]),
                    base: text(&change["base"]),
                    base_commit: None,
                    writers: vec![run_account()],
                    draft: change["draft"].as_bool().expect("draft"),
                    merge_commit: optional(&change["merge_commit"]),
                    squash_commit: None,
                    mergeable: match mergeable.as_str() {
                        "Clean" => Mergeability::Clean,
                        "Behind" => Mergeability::Behind,
                        "Conflict" => Mergeability::Conflict,
                        "Pending" => Mergeability::Pending,
                        other => panic!("unknown mergeability {other}"),
                    },
                    behind: false,
                    queue: false,
                    merge_base: optional(&change["merge_base"]),
                    comments: comments_from(&change["comments"]),
                    squash: None,
                    squash_on_merge: None,
                    checking: false,
                    source_project: Some(text(&change["project"])),
                    size: None,
                    merge_base_head: None,
                    title: String::new(),
                    description: String::new(),
                },
            );
        }
        state.calls.clear();
        drop(state);
    }

    /// The full SHA a short head stands for.
    fn full(short: &str) -> String {
        format!("{short:0<40}")
    }

    fn body(looped: &Loop) -> String {
        looped.world.forge.state().issues[looped.epic].body.clone()
    }

    fn set_body(looped: &Loop, text: String) {
        let mut state = looped.world.forge.state();
        state.issues.get_mut(looped.epic).expect("epic").body = text;
    }

    fn state(looped: &Loop) -> DurableState {
        blocks::read_state(
            &body(looped),
            &crate::implement_epic_commands::bindings::runs(),
        )
        .expect("read")
        .expect("state")
    }

    /// The PR of s3.
    fn pr(kind: ForgeKind) -> String {
        let n = names(kind);
        format!("{}{}13", n.lib, n.change)
    }

    /// The migrated epic as its migration leaves it when s3's short head
    /// names two commits: s3 still `agreed`, held by a question, and by the
    /// approval that larch 58 waited for.
    fn held(kind: ForgeKind) -> Loop {
        let looped = Loop::new(kind);
        load_migrated(&looped.world, kind);
        let mut text = body(&looped);
        for (step, short) in OPEN {
            text = text.replace(&format!("HEAD-OF-{step}"), &full(short));
        }
        let pr = pr(kind);
        for (from, to) in [
            (" s3 s4 r1 p1\n".to_owned(), " s4 r1 p1\n".to_owned()),
            (
                format!("review\t{pr}\t{}\t-", full("c3c3c3c")),
                format!("agreed\t{pr}\tc3c3c3c\tagreed"),
            ),
            (
                "\nperson\tp101\t".to_owned(),
                format!(
                    "\nquestion\tq1\ts3\t2026-12-14T20:16:24Z\thead c3c3c3c of {pr} resolves to several: a b\napproval\t{pr}\ts3\t2026-12-14T20:16:24Z\treview required\nperson\tp101\t"
                ),
            ),
        ] {
            assert_eq!(text.matches(&from).count(), 1, "{from}\n{text}");
            text = text.replace(&from, &to);
        }
        set_body(&looped, text);
        looped
    }

    fn answer(looped: &Loop, kind: ForgeKind, dry_run: bool) -> Result<Migrated, String> {
        migrate_now(&Request {
            epic: looped.epic,
            scratch: &looped.scratch(),
            loop_dir: &looped.dir(),
            dry_run,
            answer: Answer {
                step: "s3".to_owned(),
                pr: pr(kind),
                sha: full("c3c3c3c"),
            },
        })
    }

    fn answered(kind: ForgeKind) -> [String; 2] {
        [
            format!("head s3 {} c3c3c3c {}", pr(kind), full("c3c3c3c")),
            "review s3: agreed under protocol 1, no panel evidence".to_owned(),
        ]
    }

    /// The answer completes the held step: its question and its old approval
    /// go, `waiting-check` keeps nothing for it, and `next` reviews it.
    #[test]
    fn an_answered_head_sends_its_step_back_to_review() {
        for kind in KINDS {
            let looped = held(kind);
            assert_eq!(
                state(&looped).table.get("s3").expect("s3").state,
                StepState::Agreed
            );
            let migrated = answer(&looped, kind, false).expect("answer");
            let file = looped.dir().join("migration.md");
            let [head, review] = answered(kind);
            assert_eq!(
                migrated.printed(),
                [
                    head.clone(),
                    review.clone(),
                    format!("migration\t{}\t0\t1\t0", file.display())
                ]
            );
            assert_eq!(
                fs::read_to_string(&file).expect("migration.md"),
                format!("{head}\n{review}\n")
            );
            let after = state(&looped);
            let s3 = after.table.get("s3").expect("s3");
            assert_eq!(
                (s3.state, s3.head.clone()),
                (StepState::Review, vec![full("c3c3c3c")])
            );
            assert!(
                !after
                    .waiting
                    .iter()
                    .any(|row| row.holds.iter().any(|held| held == "s3")),
                "{:?}",
                after.waiting
            );
            assert!(
                after
                    .migrated
                    .as_deref()
                    .is_some_and(|line| line.ends_with(": b102 p101 s1 s2 s4 r1 p1 s3")),
                "{:?}",
                after.migrated
            );
            let run = &looped.world.run;
            run.write("protocol", "2\n").expect("protocol");
            run.save_table(&after.table).expect("table");
            run.save_waiting(&after.waiting).expect("waiting");
            let checked = lines(waiting_check(&RunArgs {
                run: run.dir.clone(),
            }));
            assert!(
                !checked.iter().any(|line| line.contains("s3")),
                "{checked:?}"
            );
            let next = lines(steps::next(run));
            assert!(next.iter().any(|line| line == "review s3"), "{next:?}");
        }
    }

    #[test]
    fn a_dry_run_writes_nothing() {
        for kind in KINDS {
            let looped = held(kind);
            let before = body(&looped);
            let migrated = answer(&looped, kind, true).expect("dry run");
            assert_eq!(migrated.printed()[..2], answered(kind));
            assert_eq!(body(&looped), before);
            assert!(!looped.dir().join("migration.md").exists());
            let calls = looped.world.forge.state().calls.clone();
            assert!(
                calls.iter().all(|call| !call.contains("write")
                    && !call.contains("post")
                    && !call.contains("create")
                    && !call.starts_with("comment ")
                    && !call.starts_with("status ")),
                "{calls:?}"
            );
        }
    }

    /// A write of the epic that did not land leaves it as it was, and the same
    /// answer again completes the step.
    #[test]
    fn an_answer_whose_write_was_lost_is_given_again() {
        for kind in KINDS {
            let looped = held(kind);
            let before = body(&looped);
            let mut state = looped.world.forge.state();
            state.lost_writes.push_back(LostWrite::Dropped);
            drop(state);
            let refused = answer(&looped, kind, false).map(|migrated| migrated.printed());
            let why = refused.expect_err("not written");
            assert!(why.contains("the epic could not be written"), "{why}");
            assert_eq!(body(&looped), before);
            let migrated = answer(&looped, kind, false).expect("written");
            assert_eq!(migrated.printed()[..2], answered(kind));
        }
    }

    /// Once the body is written, a `migration.md` that can't be written is a
    /// warning, and the answer stands.
    #[test]
    fn a_record_that_can_t_be_written_is_a_warning() {
        let looped = held(ForgeKind::GitHub);
        fs::create_dir_all(looped.dir().join("migration.md")).expect("in the way");
        let printed = answer(&looped, ForgeKind::GitHub, false)
            .expect("answer")
            .printed();
        assert!(
            printed[2].starts_with(
                "migration warning: the epic is migrated, but its local records were not all written: "
            ),
            "{printed:?}"
        );
        assert_eq!(
            state(&looped).table.get("s3").expect("s3").state,
            StepState::Review
        );
    }

    /// #9784: the body that is folded and hashed is the public text, so its
    /// part reads back.
    #[test]
    fn a_folding_answer_is_of_the_public_text() {
        for kind in KINDS {
            let token = format!("ghp_{}", "a".repeat(24));
            let looped = held(kind);
            let row = "k5\tperson\t-\t-\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0";
            let text = body(&looped).replace(
                "\nr1\treformat\t",
                &format!("\n{row}\trun /Users/me/tools/x.sh with {token}\t-\nr1\treformat\t"),
            );
            // Over the limit by the state tables alone, which go into a part.
            let (limit, _) = parts::limit(kind);
            let pad = "p".repeat(limit + 1_000 - parts::size(&text, kind));
            set_body(&looped, format!("{pad}\n{text}"));
            answer(&looped, kind, false).expect("answer");
            let after = body(&looped);
            assert_eq!(parts::listings(&after).expect("listings").len(), 1);
            let unfolded = block_on(parts::unfold(looped.world.dyn_forge(), looped.epic, &after))
                .expect("unfold");
            assert!(unfolded.contains("\nk5\tperson\t"), "{unfolded}");
            let comments = looped.world.forge.state().issues[looped.epic]
                .comments
                .clone();
            let comments = comments.iter().map(|comment| &comment.body);
            for text in comments.chain([&unfolded]) {
                assert!(
                    !text.contains("/Users/") && !text.contains(&token),
                    "{text}"
                );
            }
        }
    }

    /// A head that is no short one, an epic with no records, and one still of
    /// protocol 1 are refused, nothing written.
    #[test]
    fn what_can_t_be_answered_is_refused() {
        let kind = ForgeKind::GitHub;
        let looped = held(kind);
        answer(&looped, kind, false).expect("answer");
        let good = body(&looped);
        let old = blocks::render_state(&state(&looped));
        let old = blocks::write_block(&good, "state", Some(&old)).expect("old");
        for (text, why) in [
            (good, "no short head"),
            ("Plan.\n".to_owned(), "has no state block"),
            (old, "is of protocol 1, and this larch"),
        ] {
            set_body(&looped, text.clone());
            let refused = answer(&looped, kind, false).err().expect("refused");
            assert!(refused.contains(why), "{refused}");
            assert_eq!(body(&looped), text);
        }
    }
}
