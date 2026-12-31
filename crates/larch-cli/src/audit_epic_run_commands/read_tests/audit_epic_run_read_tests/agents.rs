//! The owners' and skill-step agents' transcripts `read` finds beside the
//! loop driver's (#9220).

#[cfg(test)]
mod agent_transcript_tests {
    use super::super::{LOOP_ROW, NEW, NEXT, OLD, body, costs, old_costs, state_text};
    use super::super::{
        World,
        drivers::driver_transcript_tests::{
            PRIVATE, bash, call, compaction, keep, line, moved, plain_loop, result, said, sent,
            text, written,
        },
        on_each_forge,
    };
    use larch_core::implement_epic::{
        bindings::Binding,
        cost::{AgentFile, Pricing, prices::PriceTable, read_agents_in},
        forge::ForgeKind,
    };
    use serde_json::{Value, json};
    use std::{fmt::Write as _, fs, path::PathBuf};

    const TABLES: [&str; 4] = [
        "owner-contexts.tsv",
        "owner-gaps.tsv",
        "skill-handoffs.tsv",
        "notices.tsv",
    ];
    const WORK_TABLES: [&str; 4] = [
        "agent-work.tsv",
        "agent-operations.tsv",
        "agent-moments.tsv",
        "agent-reads.tsv",
    ];
    /// Each agent's id, item and role.
    const AGENTS: [(&str, &str, &str); 3] = [
        ("own1", "s1", "own"),
        ("own2", "s2", "own"),
        ("skill1", "s3", "skill"),
    ];

    /// The costs of the session `key`, the `n`th, with a row for each of `agents`.
    fn costs_with(key: &str, n: u32, agents: &[(&str, &str, &str)]) -> String {
        let costs = costs(key, n, LOOP_ROW);
        let session = costs
            .lines()
            .find(|line| line.contains(&format!("\taaaa\t{n}\tsession\t")))
            .expect("the session's row");
        let mut rows = session.to_owned();
        for (id, item, role) in agents {
            let row = session
                .replace(
                    &format!("\taaaa\t{n}\tsession\t"),
                    &format!("\t{id}\t{item}\t{role}\t"),
                )
                .replace("the session", &format!("{item} {role}"));
            write!(rows, "\n{row}").expect("write to a string");
        }
        costs.replace(session, &rows)
    }

    impl World {
        /// Post `NEW`'s costs with a row for each of `agents`, bind them, and
        /// lay the loop driver's transcript.
        fn bind_agents(&self, agents: &[(&str, &str, &str)]) {
            self.bind_agents_of(NEW, 1, agents);
            keep(&self.loop_transcript(), &plain_loop());
        }

        /// The costs and the binding of the session `key`, the `n`th.
        fn bind_agents_of(&self, key: &str, n: u32, agents: &[(&str, &str, &str)]) {
            let costs = costs_with(key, n, agents);
            self.post(&format!("{n}1"), &format!("costs:{key}"), &costs);
            let ids = agents.iter().map(|(id, ..)| (*id).to_owned());
            let binding = Binding {
                session: key.to_owned(),
                number: n,
                loop_id: Some(key.to_owned()),
                agents: ids.collect(),
                ..self.binding()
            };
            self.bind(key, &binding);
        }

        fn agent_file(&self, agent: &str) -> PathBuf {
            let directory = self.loop_transcript().with_extension("");
            directory.join(format!("subagents/agent-{agent}.jsonl"))
        }

        fn lay(&self, agent: &str, lines: &[Value]) {
            keep(&self.agent_file(agent), lines);
        }

        /// [`Self::lay`] with no line cut off: a transcript with no gap.
        fn lay_whole(&self, agent: &str, lines: &[Value]) {
            let path = self.agent_file(agent);
            fs::create_dir_all(path.parent().expect("a parent")).expect("directory");
            let lines: Vec<String> = lines.iter().map(Value::to_string).collect();
            fs::write(path, lines.join("\n") + "\n").expect("a transcript");
        }

        /// `read`'s two lines that count agents.
        fn counted(&self) -> Vec<String> {
            Self::counts(self.read())
        }

        fn counts(mut lines: Vec<String>) -> Vec<String> {
            lines.retain(|line| line.starts_with("owners") || line.starts_with("skill-agents"));
            lines
        }
    }

    /// `entry` at `time`, to any precision.
    fn at(time: &str, mut entry: Value) -> Value {
        entry["timestamp"] = json!(format!("2026-01-02T{time}Z"));
        entry
    }

    /// A request that wrote `written` tokens and read `read`.
    fn wrote(time: &str, id: &str, written: u64, read: u64) -> Value {
        let mut entry = sent(time, id, 100, &text("again"));
        entry["message"]["usage"] = json!({
            "input_tokens": 0,
            "output_tokens": 1,
            "cache_read_input_tokens": read,
            "cache_creation_input_tokens": written,
        });
        entry
    }

    fn file(id: &str, path: &str) -> Value {
        call(id, "Read", &json!({"file_path": path}))
    }

    const NOTICE: &str = concat!("task", "-notification");
    const WAITS: &str = "is waiting on its own background work";

    /// A notification of the agent `task`, whose result names another task.
    fn notification(task: &str, agent: &str, what: &str) -> String {
        format!(
            "{PRIVATE}\n<{NOTICE}>\n{task}<status>completed</status>\n\
             <summary>Agent \"{agent}\" {what}</summary>\n\
             <result>{PRIVATE}<task-id>quoted</task-id></result>\n</{NOTICE}>"
        )
    }

    fn notified(time: &str, text: &str) -> Value {
        said(time, &json!({"kind": NOTICE}), text)
    }

    /// A notice that the agent `task` waits.
    fn waits(time: &str, task: &str, agent: &str) -> Value {
        notified(time, &notification(task, agent, WAITS))
    }

    /// What Claude Code writes in an agent's place.
    fn synthetic(time: &str, block: &Value) -> Value {
        let message = json!({
            "id": "x", "model": "<synthetic>", "usage": {}, "content": [block],
        });
        line(time, "assistant", json!({"message": message}))
    }

    fn handback(time: &str, message: &str) -> Value {
        let input = json!({"message": message});
        sent(time, "h", 100, &call("h", "SubagentHandback", &input))
    }

    fn first_owner() -> Vec<Value> {
        vec![
            said("03:06:00", &Value::Null, PRIVATE),
            sent(
                "03:06:05",
                "r1",
                30_000,
                &bash("a1", "/x/larch.sh implement-epic log --text marmalade"),
            ),
            result("03:06:06", "a1", "logged"),
            sent(
                "03:06:07",
                "r2",
                30_000,
                &bash("a2", "bash /x/check.sh lint"),
            ),
            result("03:06:08", "a2", "linted"),
            sent(
                "03:06:09",
                "r3",
                30_000,
                &bash("a3", "git commit -m 'marmalade; larch.sh pr create'"),
            ),
            result("03:06:10", "a3", "done"),
            sent(
                "03:06:11",
                "r4",
                30_000,
                &file("a4", "/marmalade/findings-1.md"),
            ),
            result("03:06:12", "a4", PRIVATE),
            compaction("03:06:13"),
            sent(
                "03:06:14",
                "r5",
                30_000,
                &file("a5", "/marmalade/findings-23.md"),
            ),
            result("03:06:15", "a5", "fixed"),
            sent(
                "03:06:16",
                "r6",
                30_000,
                &call("a6", "Grep", &json!({"pattern": PRIVATE})),
            ),
            result("03:06:17", "a6", "a match"),
            sent("03:06:18", "r7", 30_000, &text(PRIVATE)),
        ]
    }

    fn second_owner() -> Vec<Value> {
        vec![
            sent(
                "03:10:00",
                "r1",
                60_000,
                &bash("a1", "larch implement-epic wait"),
            ),
            // Exactly 300 seconds is no gap; any time past it is.
            sent(
                "03:15:00",
                "r2",
                60_000,
                &bash("a2", "cd /x && ./ci.sh wait"),
            ),
            at(
                "03:20:00.0008",
                sent("", "r3", 60_000, &file("a3", "/x/b2.log")),
            ),
            wrote("03:20:01", "r4", 25_000, 29_999),
            wrote("03:20:02", "r5", 19_999, 0),
            wrote("03:20:03", "r6", 25_000, 10_000),
        ]
    }

    fn skill_agent() -> Vec<Value> {
        vec![
            waits("03:30:00", "<task-id>kid1</task-id>", "s3 lane 1"),
            waits("03:31:00", "<task-id>kid2</task-id>", "s3 lane 2"),
            waits("03:32:00", "", "s3 lane 3"),
            waits("03:33:00", "<task-id>gone</task-id>", "s3 lane 4"),
            handback(
                "03:40:00",
                "marmalade\nfinished: no\nwaiting: acme/widgets#12, none\nwaiting for: CI on #13",
            ),
            sent("03:41:00", "z", 100, &text("finished: yes")),
        ]
    }

    fn in_background(id: &str, command: &str) -> Value {
        let input = json!({"command": command, "run_in_background": true});
        call(id, "Bash", &input)
    }

    fn lay_children(world: &World) {
        world.lay(
            "kid1",
            &[
                sent(
                    "03:20:00",
                    "r1",
                    100,
                    &in_background("a1", "larch bgjob wait"),
                ),
                sent("03:21:00", "r2", 100, &bash("a2", "git status")),
                at(
                    "03:30:00.000000001",
                    sent("", "r3", 100, &in_background("a3", "make")),
                ),
            ],
        );
        let mut moved = result("03:30:59", "a2", "Command was moved to the background");
        moved["toolUseResult"] = json!({"backgroundTaskId": "b1"});
        world.lay(
            "kid2",
            &[
                sent("03:20:00", "r1", 100, &bash("a2", "/x/test.sh all")),
                sent("03:20:30", "r2", 100, &in_background("a1", "make")),
                moved,
            ],
        );
    }

    #[test]
    fn agents_transcripts_read_as_their_golden_file_on_each_forge() {
        let golden = include_str!("../../fixtures/agent-transcripts.golden.txt");
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS);
            world.lay("own1", &first_owner());
            world.lay("own2", &second_owner());
            world.lay("skill1", &skill_agent());
            lay_children(world);
            let mut got = World::counts(world.run_read()).join("\n") + "\n";
            for name in TABLES {
                write!(got, "== {name}\n{}", world.file(name)).expect("write to a string");
            }
            assert_eq!(got, golden, "{got}");
            assert_eq!(world.refusals(), Vec::<String>::new());
            // No word of any message, or path of a file read, is in any file.
            for (path, text) in written(&world.path()) {
                assert!(!text.contains(PRIVATE), "{}", path.display());
            }
            assert_eq!(world.forge.state().calls, Vec::<String>::new());
        });
    }

    #[test]
    fn an_agent_whose_transcript_is_not_found_has_dashes() {
        on_each_forge(&body(&state_text()), |world| {
            // No binding, a version-58 row, an id that is a path, and ones the
            // binding, which lists another agent, doesn't.
            world.post("21", &format!("costs:{OLD}"), &old_costs(OLD));
            let agents = [
                ("x/own1", "s1", "own"),
                ("own2", "s2", "own"),
                ("skill1", "s3", "skill"),
                ("skill2", "s4", "skill"),
            ];
            world.bind_agents(&agents);
            let binding = Binding {
                agents: vec!["skill2".to_owned()],
                ..world.binding()
            };
            world.bind(NEW, &binding);
            for agent in ["x/own1", "own2", "skill1", "skill2"] {
                world.lay(agent, &second_owner());
            }
            assert_eq!(world.counted(), ["owners 0 of 3", "skill-agents 1 of 2"]);
            assert_eq!(world.refusals(), Vec::<String>::new());
            assert_eq!(
                world.cells("owner-contexts.tsv", ""),
                [
                    "- s1 s1 own no - - - - -",
                    "x/own1 s1 s1 own no - - - - -",
                    "own2 s2 s2 own no - - - - -",
                ]
            );
            assert_eq!(
                world.cells("skill-handoffs.tsv", ""),
                ["skill1 s3 s3 skill no - -", "skill2 s4 s4 skill yes - -"]
            );
            for name in ["owner-gaps.tsv", "notices.tsv"] {
                assert_eq!(world.cells(name, ""), Vec::<String>::new());
                assert!(world.file(name).starts_with("session\tagent\t"), "{name}");
            }
        });
    }

    /// The message by which the agent `from`, a session's, wakes one.
    fn woke(time: &str, from: &str) -> Value {
        said(time, &json!({"kind": "peer", "from": from}), PRIVATE)
    }

    /// The ids of the rows that the costs give the agent `own1`, which the
    /// session's agent `aaaa` started.
    fn row_ids(transcript: &str) -> Vec<String> {
        let file = |id: &str, description: &str, parent: &str| AgentFile {
            id: id.to_owned(),
            description: description.to_owned(),
            parent: Some(parent.to_owned()),
            ..AgentFile::default()
        };
        let files = [
            file("aaaa", "session 1", "loop"),
            file("bbbb", "session 2", "loop"),
            AgentFile {
                transcript: transcript.to_owned(),
                ..file("own1", "s1 own", "aaaa")
            },
        ];
        let prices = Pricing::Table(PriceTable::shipped().expect("prices"));
        let rows = read_agents_in(&files, &prices, &[]);
        let ids = rows.into_iter().map(|row| row.id);
        ids.filter(|id| id.starts_with("own1")).collect()
    }

    /// The rows of each table of the agents, once `lay` laid the epic on `kind`.
    fn read_as(kind: ForgeKind, lay: impl Fn(&World)) -> Vec<String> {
        let world = World::new(kind, &body(&state_text()));
        lay(&world);
        world.read();
        let tables = TABLES.iter().chain(&WORK_TABLES);
        tables.map(|table| world.file(table)).collect()
    }

    /// An agent that a later session woke has a row in each, and each row has
    /// its own part of the one transcript: as if each part were an agent's own.
    #[test]
    fn a_woken_agents_transcript_is_split_among_its_sessions() {
        for (kind, role, first) in
            [ForgeKind::GitHub, ForgeKind::GitLab]
                .into_iter()
                .flat_map(|kind| {
                    [
                        (kind, "own", first_owner as fn() -> Vec<Value>),
                        (kind, "fix", working_owner),
                        (kind, "skill", skill_agent),
                    ]
                })
        {
            let first = first();
            let second = [vec![woke("04:00:00", "bbbb")], second_owner()].concat();
            let third = vec![
                woke("05:00:00", "aaaa"),
                handback("05:01:00", "done"),
                pushed(),
            ];
            let woken = format!("own1.{}", first.len());
            let again = format!("own1.{}", first.len() + second.len());
            let bind = |world: &World, [one, two, three]: [&str; 3]| {
                world.bind_agents(&[(one, "s1", role), (three, "s1", role)]);
                world.bind_agents_of(NEXT, 2, &[(two, "s1", role)]);
            };
            let whole = read_as(kind, |world| {
                bind(world, ["own1", &woken, &again]);
                let lines = [first.clone(), second.clone(), third.clone()].concat();
                world.lay_whole("own1", &lines);
                // A blank line counts for none.
                let path = world.agent_file("own1");
                let text = fs::read_to_string(&path).expect("a transcript");
                let text = text.replacen('\n', "\n\n", 1);
                assert_eq!(row_ids(&text), ["own1", &woken, &again]);
                fs::write(&path, text).expect("a transcript");
            });
            let apart = read_as(kind, |world| {
                bind(world, ["own1", "part2", "part3"]);
                for (agent, lines) in [("own1", &first), ("part2", &second), ("part3", &third)] {
                    world.lay_whole(agent, lines);
                }
            });
            let apart: Vec<String> = apart
                .iter()
                .map(|table| table.replace("part2", &woken).replace("part3", &again))
                .collect();
            assert_eq!(whole, apart, "{role}");
            assert!(whole.concat().contains(&format!("{NEXT}\t{woken}\ts1\t")));
        }
    }

    /// What a later session's part did isn't the first one's, also where no
    /// binding lists it. One that begins past the end is of another copy.
    #[test]
    fn a_part_that_is_not_found_is_no_other_rows() {
        on_each_forge(&body(&state_text()), |world| {
            let first = first_owner();
            let woken = format!("own1.{}", first.len());
            let past = "own1.900";
            world.bind_agents(&[("own1", "s1", "own")]);
            world.bind_agents_of(NEXT, 2, &[(&woken, "s1", "own"), (past, "s1", "own")]);
            let bound = Binding {
                session: NEXT.to_owned(),
                number: 2,
                loop_id: Some(NEXT.to_owned()),
                agents: vec![past.to_owned()],
                ..world.binding()
            };
            world.bind(NEXT, &bound);
            let lines = [
                first.clone(),
                vec![woke("04:00:00", "bbbb")],
                second_owner(),
            ]
            .concat();
            world.lay_whole("own1", &lines);
            assert_eq!(world.counted()[0], "owners 1 of 3");
            let of_first = world.cells("owner-contexts.tsv", "own1 ");
            for id in [woken.as_str(), past] {
                assert_eq!(
                    world.cells("owner-contexts.tsv", &format!("{id} ")),
                    [format!("{id} s1 s1 own no - - - - -")]
                );
            }
            world.lay_whole("own1", &first);
            world.read();
            assert_eq!(world.cells("owner-contexts.tsv", "own1 "), of_first);
        });
    }

    #[test]
    fn an_owner_from_before_the_repository_moved_is_found() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        world.bind_agents(&AGENTS[..1]);
        let binding = Binding {
            epic: "old/app#1".to_owned(),
            agents: vec!["own1".to_owned()],
            ..world.binding()
        };
        world.bind(NEW, &binding);
        world.lay("own1", &first_owner());
        let moves = moved(Some("acme/app"));
        let mut state = world.forge.state();
        state.moved_projects.insert("old/app".to_owned(), moves);
        drop(state);
        assert_eq!(world.counted()[0], "owners 1 of 1");
    }

    #[test]
    fn a_malformed_binding_finds_no_agent() {
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&[("own1", "s1", "own"), ("x/own2", "s2", "own")]);
            world.lay("own1", &first_owner());
            assert_eq!(world.counted(), ["owners 0 of 2", "skill-agents 0 of 0"]);
            assert_eq!(
                world.refusals(),
                ["the session's binding is unreadable or malformed"]
            );
        });
    }

    /// `entry` as Claude Code writes an agent's own line.
    fn observed(mut entry: Value) -> Value {
        entry["attributionAgent"] = json!("larch:epic-owner");
        entry["effort"] = json!("medium");
        entry
    }

    /// An owner that reads a file four times, checks, pushes, and starts and
    /// waits for a fixer.
    fn working_owner() -> Vec<Value> {
        let file_text = "one\ntwo\nthree\nfour\nfive\nsix";
        let changed = "one\ntwo\nthree\nfour\nFIVE\nsix";
        let launch = json!({
            "description": "s1 fix 2", "subagent_type": "larch:epic-fixer",
            "model": "opus", "effort": "medium", "prompt": PRIVATE,
        });
        let mut launched = result("03:06:14", "a7", "Async agent launched");
        launched["toolUseResult"] = json!({"status": "async_launched", "agentId": "fix1"});
        vec![
            observed(sent(
                "03:06:00",
                "r1",
                1_000,
                &bash("a1", "cat -n src/x.rs"),
            )),
            result("03:06:01", "a1", &file_text.replace('\n', "\n9\t")),
            observed(sent(
                "03:06:02",
                "r2",
                2_000,
                &bash("a2", "sed -n 1,6p src/x.rs"),
            )),
            result("03:06:03", "a2", file_text),
            observed(sent("03:06:04", "r3", 3_000, &file("a3", "/c/src/x.rs"))),
            result("03:06:05", "a3", &format!("{file_text}\nseven")),
            observed(sent("03:06:06", "r4", 4_000, &bash("a4", "tail src/x.rs"))),
            result("03:06:07", "a4", changed),
            observed(sent(
                "03:06:08",
                "r5",
                5_000,
                &bash("a5", "larch checks run -- cargo test; git status"),
            )),
            observed(sent(
                "03:06:09",
                "r6",
                6_000,
                &bash("a6", "git -C /c commit -m x && git -C /c push origin b"),
            )),
            observed(sent("03:06:13", "r7", 7_000, &call("a7", "Agent", &launch))),
            launched,
            observed(sent(
                "03:06:15",
                "r8",
                8_000,
                &bash("a8", "larch implement-epic await-file --file f"),
            )),
            observed(sent("03:06:16", "r9", 9_000, &text(PRIVATE))),
        ]
    }

    #[test]
    fn what_owners_and_fixers_did_is_told_apart() {
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&[
                ("own1", "s1", "own"),
                ("own2", "s2", "own"),
                ("fix1", "s1", "fix"),
                ("fix2", "s2", "fix"),
            ]);
            world.lay_whole("own1", &working_owner());
            world.lay_whole(
                "own2",
                &[
                    sent(
                        "03:07:00",
                        "r1",
                        500,
                        &bash("a1", "larch implement-epic settle"),
                    ),
                    sent(
                        "03:07:01",
                        "r2",
                        600,
                        &bash("a2", "echo '; git push' | cat"),
                    ),
                ],
            );
            world.lay_whole("fix1", &[sent("03:08:00", "r1", 700, &text("done"))]);
            assert!(world.run_read().contains(&"fixers 1 of 2".to_owned()));
            assert_eq!(
                world.cells("agent-work.tsv", ""),
                [
                    "own1 s1 own s1 own yes engineering 1000 9 8 8 - larch:epic-owner - claude-opus-5-6 - medium",
                    "own2 s2 own s2 own yes procedural 500 2 2 3 - - - claude-opus-5-6 - -",
                    "fix1 s1 fix s1 fix yes procedural 700 1 0 0 larch:epic-fixer - opus claude-opus-5-6 medium -",
                    "fix2 s2 fix s2 fix no - - - - - - - - - - -",
                ]
            );
            let operations: Vec<String> = world
                .cells("agent-operations.tsv", "own1")
                .iter()
                .map(|row| row.split(' ').skip(5).take(4).collect::<Vec<_>>().join(" "))
                .collect();
            assert_eq!(
                operations,
                [
                    "wait 1 1 1",
                    "agent 1 1 0",
                    "push 1 1 2",
                    "check 1 1 2",
                    "read 4 4 3",
                    "text 1 0 0",
                ]
            );
            assert_eq!(
                world.cells("agent-moments.tsv", ""),
                [
                    "own1 s1 own s1 own 2026-01-02T03:06:09Z push 6000",
                    "own1 s1 own s1 own 2026-01-02T03:06:13Z fixer 7000",
                    "own2 s2 own s2 own 2026-01-02T03:07:00Z triage 500",
                ]
            );
            // The numbered lines are the plain ones; one line more, or one
            // changed, is told from the whole.
            assert_eq!(
                world.cells("agent-reads.tsv", ""),
                ["own1 s1 own s1 own source 4 25 93 1 1 44"]
            );
            for (path, text) in written(&world.path()) {
                assert!(!text.contains(PRIVATE), "{}", path.display());
            }
        });
    }

    /// What the first owner did: its kind, opening, requests, calls and
    /// commands, and its model.
    fn did(world: &World) -> String {
        let row = world.cells("agent-work.tsv", "own1").remove(0);
        let cells: Vec<&str> = row.split(' ').skip(6).collect();
        format!("{} {}", cells[..5].join(" "), cells[8])
    }

    /// The first owner's rows of `table`, past the columns that name it.
    fn rest(world: &World, table: &str) -> Vec<String> {
        world
            .cells(table, "own1")
            .iter()
            .map(|row| row.splitn(6, ' ').skip(5).collect())
            .collect()
    }

    /// What `read` tells of an owner whose transcript is `lines`.
    fn on_owner(lines: &[Value], check: impl Fn(&World)) {
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS[..1]);
            world.lay_whole("own1", lines);
            world.read();
            check(world);
        });
    }

    /// `entry`, its usage short of `key`, or without any for `usage`.
    fn without(mut entry: Value, key: &str) -> Value {
        let message = entry["message"].as_object_mut().expect("a message");
        if key == "usage" {
            message.remove(key);
        } else {
            message["usage"].as_object_mut().expect("usage").remove(key);
        }
        entry
    }

    fn pushed() -> Value {
        sent("03:06:00", "r1", 100, &bash("a1", "git push"))
    }

    fn done() -> Value {
        sent("03:07:00", "r2", 200, &text("done"))
    }

    #[test]
    fn a_request_with_no_usage_leaves_each_count_unknown() {
        let unread = "unread - - - - - - -";
        // The only one.
        on_owner(&[without(pushed(), "usage")], |world| {
            assert_eq!(did(world), "- - - - - claude-opus-5-6");
            assert_eq!(rest(world, "agent-operations.tsv"), [unread]);
            assert_eq!(rest(world, "agent-moments.tsv"), ["- unread -"]);
        });
        // Before a complete one, which is not the opening then. The push it
        // made leaves the kind unknown.
        on_owner(&[without(pushed(), "usage"), done()], |world| {
            assert_eq!(did(world), "- - - - - claude-opus-5-6");
            assert_eq!(
                rest(world, "agent-operations.tsv"),
                ["text - - - - - - -", unread]
            );
        });
        // After one, which stays the opening and an engineering request.
        on_owner(&[pushed(), without(done(), "usage")], |world| {
            assert_eq!(did(world), "engineering 100 - - - claude-opus-5-6");
            assert_eq!(
                rest(world, "agent-moments.tsv"),
                ["2026-01-02T03:06:00Z push 100", "- unread -"]
            );
        });
    }

    #[test]
    fn a_null_usage_is_none() {
        let mut bare = pushed();
        bare["message"]["usage"] = Value::Null;
        let unread = "unread - - - - - - -";
        on_owner(&[bare.clone(), done()], |world| {
            assert_eq!(did(world), "- - - - - claude-opus-5-6");
            assert_eq!(
                rest(world, "agent-operations.tsv"),
                ["text - - - - - - -", unread]
            );
            assert_eq!(rest(world, "agent-moments.tsv"), ["- unread -"]);
        });
        // A later line of the request gives it: the push has that context,
        // whether the line before says `null` or nothing.
        for first in [bare, without(pushed(), "usage")] {
            let usage = sent("03:06:01", "r1", 100, &text("pushed"));
            on_owner(&[first, usage, done()], |world| {
                assert_eq!(did(world), "engineering 100 2 1 1 claude-opus-5-6");
                let rows = rest(world, "agent-operations.tsv");
                assert_eq!(rows.len(), 2);
                assert!(rows[0].starts_with("push 1 1 1 7 69 30 0."), "{rows:?}");
                assert!(rows[1].starts_with("text 1 0 0 7 169 30 0."), "{rows:?}");
                assert_eq!(
                    rest(world, "agent-moments.tsv"),
                    ["2026-01-02T03:06:00Z push 100"]
                );
            });
        }
    }

    #[test]
    fn a_usage_short_of_a_count_leaves_its_tokens_and_dollars_unknown() {
        for key in ["input_tokens", "output_tokens"] {
            on_owner(&[without(pushed(), key), done()], |world| {
                assert_eq!(did(world), "engineering - 2 1 1 claude-opus-5-6");
                let rows = rest(world, "agent-operations.tsv");
                assert_eq!(rows.len(), 2);
                assert_eq!(rows[0], "push 1 1 1 - - - -");
                assert!(rows[1].starts_with("text 1 0 0 7 169 30 0."), "{rows:?}");
                assert_eq!(
                    rest(world, "agent-moments.tsv"),
                    ["2026-01-02T03:06:00Z push -"]
                );
            });
        }
    }

    #[test]
    fn a_tier_the_prices_are_not_for_leaves_the_dollars_unknown() {
        let mut fast = pushed();
        fast["message"]["usage"]["service_tier"] = json!("priority");
        on_owner(&[fast], |world| {
            assert_eq!(did(world), "engineering 100 1 1 1 claude-opus-5-6");
            assert_eq!(
                rest(world, "agent-operations.tsv"),
                ["push 1 1 1 7 69 30 -"]
            );
        });
    }

    #[test]
    fn a_malformed_line_may_be_a_request_or_a_read() {
        let lines = [
            sent("03:06:00", "r1", 100, &file("a1", "/r/a.rs")),
            result("03:06:01", "a1", "a line"),
        ];
        for (is_first, opening) in [(true, "-"), (false, "100")] {
            on_each_forge(&body(&state_text()), |world| {
                world.bind_agents(&AGENTS[..1]);
                world.lay_whole("own1", &lines);
                let path = world.agent_file("own1");
                let text = fs::read_to_string(&path).expect("a transcript");
                let half = "{\"type\":\"assis\n";
                let text = if is_first {
                    format!("{half}{text}")
                } else {
                    format!("{text}{half}")
                };
                fs::write(&path, text).expect("a transcript");
                world.read();
                assert_eq!(did(world), format!("- {opening} - - - claude-opus-5-6"));
                assert_eq!(
                    rest(world, "agent-reads.tsv"),
                    ["source - - - - - -", "unread - - - - - -"]
                );
            });
        }
    }

    #[test]
    fn an_unpriced_request_leaves_its_operation_unpriced() {
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS[..1]);
            let mut other = sent("03:06:01", "r2", 100, &text("b"));
            other["message"]["model"] = json!("some-model");
            world.lay_whole(
                "own1",
                &[
                    sent("03:06:00", "r1", 100, &bash("a1", "make")),
                    sent("03:06:00", "r3", 100, &text("a")),
                    other,
                ],
            );
            world.read();
            let costs: Vec<bool> = world
                .cells("agent-operations.tsv", "own1")
                .iter()
                .map(|row| row.ends_with(" -"))
                .collect();
            assert_eq!(costs, [false, true]);
        });
    }

    #[test]
    fn what_claude_code_writes_in_an_owners_place_is_skipped() {
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS[..1]);
            world.lay(
                "own1",
                &[
                    sent("03:10:00", "r1", 100, &bash("a1", "git status")),
                    synthetic("03:10:01", &text("API Error")),
                    synthetic("03:10:02", &bash("a2", "make")),
                    sent("03:15:01", "r2", 100, &text("four")),
                ],
            );
            assert_eq!(world.counted(), ["owners 1 of 1", "skill-agents 0 of 0"]);
            assert_eq!(
                world.cells("owner-contexts.tsv", ""),
                [
                    "own1 s1 s1 own yes text - 1 4 0",
                    "own1 s1 s1 own yes calls - 1 24 24",
                ]
            );
            assert_eq!(
                world.cells("owner-gaps.tsv", ""),
                ["own1 s1 s1 own 2026-01-02T03:15:01Z 301 - command git"]
            );
        });
    }

    #[test]
    fn a_wait_notice_is_its_own_notifications() {
        let one = "<task-id>kid1</task-id>";
        let two = "<task-id>kid2</task-id>";
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS[2..]);
            let ended = notification(one, "a", "completed");
            let waits = |task: &str, agent: &str| notification(task, agent, WAITS);
            world.lay(
                "skill1",
                &[
                    notified("03:30:58", &(ended + &waits(two, "b"))),
                    notified("03:31:00", &(waits(one, "a") + &waits(two, "b"))),
                    notified("03:32:00", &waits("", "c")),
                ],
            );
            // With no `toolUseResult`, a result's words say it was moved.
            let moved = "a line\nCommand did not complete within its 120s timeout and \
                         was moved to the background (ID: b1). Output is being written to: f";
            world.lay(
                "kid2",
                &[
                    sent("03:20:00", "r1", 100, &bash("a2", "/x/test.sh all")),
                    sent("03:20:30", "r2", 100, &in_background("a1", "make")),
                    result("03:30:59", "a2", moved),
                ],
            );
            let agent = json!({"description": "d"});
            world.lay(
                "kid1",
                &[
                    sent("03:20:00", "r1", 100, &call("a1", "Agent", &agent)),
                    result("03:20:01", "a1", "Async agent launched successfully."),
                ],
            );
            world.read();
            assert_eq!(
                world.cells("notices.tsv", ""),
                [
                    "skill1 s3 2026-01-02T03:30:58Z kid2 b command make",
                    "skill1 s3 2026-01-02T03:31:00Z kid1 a tool Agent",
                    "skill1 s3 2026-01-02T03:31:00Z kid2 b script test.sh all",
                    "skill1 s3 2026-01-02T03:32:00Z - c unknown",
                ]
            );
        });
    }

    #[test]
    fn a_search_that_returns_the_harness_words_puts_nothing_in_the_background() {
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS[2..]);
            world.lay(
                "skill1",
                &[waits("03:31:00", "<task-id>kid1</task-id>", "a")],
            );
            let pattern = json!({"pattern": "background"});
            world.lay(
                "kid1",
                &[
                    sent("03:20:00", "r1", 100, &in_background("a1", "make")),
                    sent("03:21:00", "r2", 100, &call("a2", "Grep", &pattern)),
                    result("03:21:01", "a2", "Command was moved to the background"),
                    sent("03:22:00", "r3", 100, &call("a3", "Grep", &pattern)),
                    result("03:22:01", "a3", "Async agent launched successfully."),
                    // Nor does either tool in the other's words.
                    sent("03:23:00", "r4", 100, &bash("a4", "cat f")),
                    result("03:23:01", "a4", "Async agent launched successfully."),
                    sent("03:24:00", "r5", 100, &call("a5", "Agent", &json!({}))),
                    result("03:24:01", "a5", "Command was moved to the background"),
                ],
            );
            world.read();
            assert_eq!(
                world.cells("notices.tsv", ""),
                ["skill1 s3 2026-01-02T03:31:00Z kid1 a command make"]
            );
        });
    }

    #[test]
    fn an_unreadable_transcript_is_that_agents_fault_alone() {
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS);
            world.lay("own1", &first_owner());
            let unread = world
                .loop_transcript()
                .with_file_name("feed/subagents/agent-own2.jsonl");
            fs::create_dir_all(unread).expect("a directory");
            world.lay("skill1", &skill_agent());
            assert_eq!(world.counted(), ["owners 1 of 2", "skill-agents 1 of 1"]);
            let refusals = world.refusals();
            assert_eq!(refusals.len(), 1, "{refusals:?}");
            assert!(refusals[0].starts_with("the agent own2's transcript is"));
            assert_eq!(
                world.cells("owner-contexts.tsv", "own2"),
                ["own2 s2 s2 own no - - - - -"]
            );
        });
    }

    #[test]
    fn a_hand_off_says_whether_the_skill_finished() {
        for (lines, cells) in [
            (
                vec![handback("03:40:00", "finished: yes\nwaiting: a#1")],
                "yes -",
            ),
            (
                vec![handback(
                    "03:40:00",
                    "finished: no\nwaiting: none\nwaiting for:",
                )],
                "no none",
            ),
            (
                vec![handback("03:40:00", "stopped: the skill refused its input")],
                "stopped -",
            ),
            (
                vec![handback("03:40:00", "finished: maybe\nstopped: none")],
                "- -",
            ),
            // With no hand-back, its last text, which an API error is not.
            (
                vec![
                    sent("03:40:00", "r1", 100, &text("finished: no\nwaiting for: a")),
                    sent("03:41:00", "r2", 100, &text(" ")),
                    synthetic("03:50:00", &text("API Error")),
                ],
                "no a",
            ),
            (vec![said("03:40:00", &Value::Null, "go")], "- -"),
        ] {
            on_each_forge(&body(&state_text()), |world| {
                world.bind_agents(&AGENTS[2..]);
                world.lay("skill1", &lines);
                assert_eq!(world.counted(), ["owners 0 of 0", "skill-agents 1 of 1"]);
                assert_eq!(
                    world.cells("skill-handoffs.tsv", ""),
                    [format!("skill1 s3 s3 skill yes {cells}")]
                );
            });
        }
    }
}
