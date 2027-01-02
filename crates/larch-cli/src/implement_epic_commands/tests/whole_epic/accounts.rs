//! What has to hold at the end of every whole run of an epic: exit criteria 3 and
//! 4 of #10465, and that nothing outside was done twice.
#[cfg(test)]
mod accounts_tests {
    use super::super::whole_epic_tests::{Find, Whole, found};
    use crate::{
        implement_epic_commands::{
            binding::with_forge,
            cost_table::{Scope, inputs, spent},
            lasting,
            ledger::{RUN_TSV, read_pairs},
        },
        review_engine_commands::driving::CONVERSATION,
    };
    use larch_core::{
        implement_epic::{
            cost::Amount,
            cost_table::{Inputs, render},
            forge::Comment,
            records::CostRow,
            requests::{ACTION, counts},
            table::StepState,
        },
        read_optional_text,
        review_engine::{
            call::CallId, conversation::Call, costs::ExecutionKey, evidence::unit_name,
            subject::Unit,
        },
    };
    use serde_json::Value;
    use std::{
        collections::{BTreeMap, BTreeSet},
        fmt::Debug,
        fs,
        panic::{AssertUnwindSafe, catch_unwind},
        path::Path,
    };

    /// What the forge is asked at most once for the same thing.
    const ONCE: [&str; 8] = [
        "add-child ",
        "close-change ",
        "close-epic ",
        "create-item ",
        "delete-branch ",
        "ready ",
        "squash ",
        "start-ci ",
    ];

    /// The lines of a child's text that name the findings it repairs, or the operation
    /// of the resolution that it carries out.
    const MARKS: [&str; 2] = ["<!-- implement-epic:repairs ", "<!-- larch:epic-left "];

    /// What the epic tells of a reviewer's refused answer.
    const REFUSALS: [&str; 3] = [
        "no answer in the form asked for",
        "an entry that is missing or refused",
        "no answer in the form asked for, and an entry that is missing or refused",
    ];

    fn each_once<T: Ord + Debug>(what: &str, all: &[T]) {
        let mut seen = BTreeSet::new();
        for one in all {
            assert!(seen.insert(one), "{what} twice: {one:?}");
        }
    }

    fn body(comment: &Comment) -> String {
        comment.body.clone()
    }

    /// What tells one confirmed write from another. A new issue gets a new number each
    /// time, so a repair and a remedy are known by what the text says that they were
    /// created with, and any other thing by its project and title. A merge is written
    /// down when it is done, whoever asked for it, so the attempts tell nothing.
    fn written(calls: &[String], created: &[[String; 3]]) -> Vec<String> {
        let project = |of: &str| of.split(['#', '!']).next().unwrap_or_default().to_owned();
        let mut all = Vec::new();
        for [name, title, text] in created {
            let is_mark = |it: &&str| MARKS.iter().any(|mark| it.starts_with(mark));
            let which = text.lines().rfind(is_mark).unwrap_or(title);
            all.push(format!("create-issue {} {which}", project(name)));
        }
        for call in calls {
            let mut words = call.splitn(3, ' ');
            let (what, on) = (words.next().unwrap_or_default(), words.next());
            let (on, rest) = (on.unwrap_or_default(), words.next().unwrap_or_default());
            match what {
                "create-change" => all.push(format!("{what} {} {rest}", project(on))),
                "merge" => all.push(format!("{what} {on}")),
                _ if ONCE.iter().any(|once| call.starts_with(once)) => all.push(call.clone()),
                _ => {}
            }
        }
        all
    }

    /// The cells of the table that begins with the column `first`, by column.
    fn cells(lines: &[String], first: &str) -> Vec<BTreeMap<String, String>> {
        let at = lines.iter().position(|it| it.starts_with(first));
        let at = at.unwrap_or_else(|| panic!("no {first} in {lines:#?}"));
        let names = lines[at].split("  ").map(str::trim);
        let names: Vec<&str> = names.filter(|it| !it.is_empty()).collect();
        let mut from = 0;
        let starts = names.iter().map(|name| {
            from += lines[at][from..].find(name).expect("a column");
            let start = from;
            from += name.len();
            start
        });
        let starts: Vec<usize> = starts.collect();
        let rows = lines[at + 1..].iter().take_while(|it| *it != "```");
        rows.map(|row| {
            let row: Vec<char> = row.chars().collect();
            let ends = starts.iter().skip(1).copied().chain([row.len()]);
            let cell = |(start, end): (usize, usize)| {
                let end = end.min(row.len());
                let text: String = row[start.min(end)..end].iter().collect();
                text.trim().to_owned()
            };
            let cells = starts.iter().copied().zip(ends).map(cell);
            names.iter().map(|it| (*it).to_owned()).zip(cells).collect()
        })
        .collect()
    }

    /// #10705: in the table by step, each row's columns come to its dollars, and the tokens
    /// by model to those of the table by reviewer. The scripted calls are too small for
    /// the table's figures, so each counts a hundred or a thousand times.
    fn the_table_adds_up(mut inputs: Inputs) {
        for row in inputs.sessions.iter_mut().flat_map(|it| &mut it.rows) {
            row.cost = (0..100).map(|_| row.cost).sum();
            for name in ["input", "cache_read", "output"] {
                if let Some(count) = row.columns.get_mut(name)
                    && count != "0"
                    && count != "-"
                {
                    count.push_str("000");
                }
            }
        }
        let lines = render(&inputs);
        assert_eq!(named_as_people(&lines.join("\n")), Vec::<String>::new());
        let cents = |text: &str| {
            let text = text
                .trim_start_matches(['≥', '?', ' '])
                .replace(['.', '-'], "");
            text.parse::<u64>().unwrap_or(0)
        };
        let mut tokens = [0; 3];
        let mut add = |text: &str, sign: i64| {
            for (sum, one) in tokens.iter_mut().zip(text.split('/')) {
                *sum += sign * one.parse::<i64>().unwrap_or(0);
            }
        };
        let mut is_called = false;
        for row in cells(&lines, "Step  ") {
            if row["Step"].is_empty() || row["Kind"].is_empty() {
                continue;
            }
            let by = ["Own", "Fix", "Search", "Settle", "Check", "Other"];
            let sum: u64 = by.iter().map(|name| cents(&row[*name])).sum();
            assert_eq!(sum, cents(&row["Dollars"]), "{row:?}");
            for (name, text) in &row {
                if name.ends_with(" k in/cached/out") {
                    is_called |= text.contains('/');
                    add(text, 1);
                }
            }
        }
        assert!(is_called, "{lines:#?}");
        for row in cells(&lines, "Reviewer  ") {
            add(&row["k in/cached/out"], -1);
            add(&row["k there in/cached/out"], -1);
        }
        assert_eq!(tokens, [0; 3], "{lines:#?}");
    }

    /// The lines of `text` in which a forge reads the name of a review, such as `@cycle-1`, as
    /// somebody's: those that have it outside code and comments.
    fn named_as_people(text: &str) -> Vec<String> {
        let mut shown = String::new();
        for (at, part) in text.split("<!--").enumerate() {
            let part = if at == 0 {
                part
            } else {
                part.split_once("-->").map_or("", |it| it.1)
            };
            shown += part;
        }
        let mut is_code = false;
        let mut lines = Vec::new();
        for line in shown.lines() {
            let fence = line.trim_start().starts_with("```");
            is_code ^= fence;
            if is_code || fence {
                continue;
            }
            let prose: String = line.split('`').step_by(2).collect::<Vec<_>>().join(" ");
            if ["@cycle-", "@repairs-"]
                .iter()
                .any(|name| prose.contains(name))
            {
                lines.push(line.to_owned());
            }
        }
        lines
    }

    impl Whole {
        /// Check the closed epic.
        pub fn accounts(&self) {
            self.reviews_come_before_landings();
            self.models_are_woken_for_judgment();
            self.nothing_was_done_twice();
            // A later session looks again at what no checkpoint held.
            each_once("the job ran", &self.jobs.borrow());
            self.reviewers_answer_once();
            self.costs_add_up();
            self.findings_have_an_end();
        }

        /// Item 6 of #9576: each launch of a reviewer is charged once, whichever
        /// session made it, an attempt after a failed one is another, and the phases of the
        /// epic come to what all was charged.
        pub fn costs_add_up(&self) {
            let panel = &self.machine.panel;
            let made = panel.reads().len() + panel.late_reads().len();
            assert_eq!(self.charged_once(), made);
        }

        /// How many launches are charged, each of them once.
        pub fn charged_once(&self) -> usize {
            let run = &self.host.run;
            let table = run.table().expect("table");
            let (inputs, spent) = with_forge(&run.epic(), async |forge, _| {
                let inputs = inputs(forge, run, &Scope::All).await?;
                Ok((inputs, spent(forge, run, &table).await?))
            })
            .expect("the costs");
            let rows: Vec<&CostRow> = inputs.sessions.iter().flat_map(|it| &it.rows).collect();
            let of = |row: &&CostRow| ExecutionKey::parse(&row.key);
            let launches: Vec<ExecutionKey> = rows.iter().filter_map(of).collect();
            let named: Vec<String> = launches.iter().map(ToString::to_string).collect();
            each_once("charged", &named);
            // An attempt has one launch, and the attempts of a duty follow each other, in
            // each review of the epic anew.
            let mut duties: BTreeMap<String, Vec<u32>> = BTreeMap::new();
            for key in &launches {
                let review = key.run.rsplit_once(".r").map_or("1", |(_, it)| it);
                let duty = format!("{:?} {} {review}", key.unit, key.of);
                duties.entry(duty).or_default().push(key.attempt);
            }
            for (duty, mut attempts) in duties {
                attempts.sort_unstable();
                let last = u32::try_from(attempts.len()).expect("a number");
                assert_eq!(attempts, (1..=last).collect::<Vec<_>>(), "{duty}");
            }
            let mut charged: Amount = rows.iter().map(|it| it.cost).sum();
            // With a session whose last costs are lost, all of it is a least sum (#10696).
            if spent.since.is_some() {
                charged = charged.lacking();
            }
            assert_eq!(spent.total(), charged, "{spent:?}");
            self.retries_have_a_reason(&launches);
            the_table_adds_up(inputs);
            launches.len()
        }

        /// #10705: each later attempt has its reason in the log of its step or cycle.
        fn retries_have_a_reason(&self, launches: &[ExecutionKey]) {
            let runs = self.host.run.dir.parent().expect("the folder of the runs");
            for key in launches.iter().filter(|it| it.attempt > 1) {
                let unit = unit_name(&key.unit);
                let step = match key.unit {
                    Unit::Repairs { cycle, .. } => unit_name(&Unit::Epic { cycle }),
                    _ => unit.clone(),
                };
                let log = runs.join(&key.run).join("steps").join(step).join("log.md");
                let log = fs::read_to_string(&log).expect("the log");
                let answer = key.of.to_string();
                let answer = answer.strip_suffix(".md").expect("a file");
                let why = format!(
                    " note: review: {unit} {answer}, attempt {}: ",
                    key.attempt - 1
                );
                let whys: Vec<&str> = log
                    .lines()
                    .filter_map(|it| it.split_once(&why))
                    .map(|it| it.1)
                    .collect();
                assert_eq!(whys.len(), 1, "{key} in {log}");
                // The epic shows the log, so no word of an answer is in it.
                let refused = whys[0].strip_prefix("its answer was refused: ");
                let is_plain = refused.map_or_else(
                    || whys[0].starts_with("it") || whys[0].starts_with("nobody"),
                    |kind| REFUSALS.contains(&kind),
                );
                assert!(is_plain, "{whys:?}");
                let shown = format!("{why}{}", whys[0]);
                assert!(
                    refused.is_none() || self.public_texts().iter().any(|it| it.contains(&shown)),
                    "{shown}"
                );
            }
        }

        /// No text that others can read has `word`.
        pub(in super::super) fn tells_no_word(&self, word: &str) {
            let texts = self.public_texts();
            assert!(!texts.iter().any(|it| it.contains(word)), "{word}");
            assert!(texts.iter().any(|it| it.contains(" note: review: s2 ")));
        }

        /// Item 6 of #9576: the summary counts each defect that the judge of the epic's own
        /// review kept, and tells its end. No text names one that the judge discarded, but for
        /// the records of the review itself.
        fn findings_have_an_end(&self) {
            let summary = fs::read_to_string(self.host.run.dir.join("summary.md"));
            let summary = summary.expect("the summary");
            let plot = self.plot.lock().expect("the plot");
            let (finds, unsorted) = (plot.finds.clone(), plot.unsorted.clone());
            // A check that fails must not leave it locked.
            drop(plot);
            let is_judged = |it: &&Find| !unsorted.contains(&it.at);
            // What a check raises has its own rules: see `every_cycle_finds_something`.
            let searched = finds.iter().filter(|it| !it.at.starts_with('@'));
            let (gone, kept): (Vec<&Find>, Vec<&Find>) =
                searched.partition(|it| is_judged(it) && it.judged.starts_with("DISCARD"));
            let mut rounds: BTreeMap<(&str, &str), usize> = BTreeMap::new();
            for one in kept {
                let Some((cycle, round)) = one.at.split_once('-') else {
                    // A child's: see `reviews_come_before_landings`.
                    continue;
                };
                // One that an earlier round had is no new one.
                let before = |it: &&Find| it.at < one.at && it.title == one.title;
                let is_new = !finds.iter().any(|it| before(&it));
                *rounds.entry((cycle, round)).or_default() += usize::from(is_new);
                let id = format!(" C{cycle}-R{round}-F");
                let is_it = |it: &&str| {
                    let is_named = it.contains(&format!("\"{}\"", one.title));
                    it.contains(&id) && (is_named || one.private && it.contains(" (private): "))
                };
                let ends: Vec<&str> = summary.lines().filter(is_it).collect();
                assert_ne!(ends, Vec::<&str>::new(), "{} in {summary}", one.title);
                for end in ends {
                    let is_known = end.contains("; checked: ") || end.contains("; it stays, ");
                    assert!(is_known, "{end}");
                }
            }
            for ((cycle, round), count) in rounds {
                let start = format!("- cycle {cycle}, round {round}: C");
                let line = summary.lines().find_map(|it| it.strip_prefix(&start));
                let counts = line.expect("the round");
                let (critical, blocking) = counts.split_once(" B").expect("two counts");
                let number = |it: &str| it.parse::<usize>().expect("a number");
                assert_eq!(number(critical) + number(blocking), count, "{summary}");
            }
            let mut texts = self.public_texts();
            texts.push(summary);
            let people: Vec<String> = texts.iter().flat_map(|it| named_as_people(it)).collect();
            assert_eq!(people, Vec::<String>::new());
            // The records of a review hold all of it: a later session goes on from them.
            texts.retain(|it| !it.contains("-->\nRecords of the review: "));
            for one in gone {
                let told = texts.iter().find(|it| it.contains(one.title));
                assert_eq!(told, None, "{} was discarded", one.title);
            }
        }

        /// The titles, bodies and comments of every issue and change.
        fn public_texts(&self) -> Vec<String> {
            let state = self.host.looped.world.forge.state();
            let mut texts = Vec::new();
            for issue in state.issues.values() {
                texts.extend([issue.title.clone(), issue.body.clone()]);
                texts.extend(issue.comments.iter().map(body));
            }
            for change in state.changes.values() {
                texts.extend([change.title.clone(), change.description.clone()]);
                texts.extend(change.comments.iter().map(body));
            }
            drop(state);
            texts
        }

        /// No reviewer that has answered is asked the same again, by whichever session: each
        /// duty has one attempt with an answer on record, and nobody gave another.
        fn reviewers_answer_once(&self) {
            let answered = self.answered_calls();
            let duties = answered.iter().map(|call| CallId {
                attempt: 1,
                ..call.clone()
            });
            each_once("answered", &duties.collect::<Vec<_>>());
            let late = self.machine.panel.late_reads().len();
            let given = self.plot.lock().expect("the plot").answers + late;
            assert_eq!(answered.len(), given, "{answered:#?}");
        }

        /// The calls with an answer in the conversations of every session. A later one goes
        /// on with a copy of what an earlier one had.
        fn answered_calls(&self) -> BTreeSet<CallId> {
            let mut answered = BTreeSet::new();
            let mut dirs = vec![self.host.looped.scratch()];
            dirs.extend(lasting::of(&self.host.run));
            while let Some(dir) = dirs.pop() {
                for one in fs::read_dir(&dir).expect("a folder") {
                    let at = one.expect("one").path();
                    if at.is_dir() && !at.is_symlink() {
                        dirs.push(at);
                    } else if at.ends_with(CONVERSATION) {
                        let text = fs::read_to_string(&at).expect("a conversation");
                        let kept: Value = serde_json::from_str(&text).expect("a conversation");
                        let calls = kept["body"]["calls"].clone();
                        let calls: Vec<Call> = serde_json::from_value(calls).expect("its calls");
                        let is_answered = |it: &Call| it.answered();
                        answered.extend(calls.into_iter().filter(is_answered).map(|it| it.id));
                    }
                }
            }
            answered
        }

        /// Exit criterion 3: who read what before it landed, and before the closing.
        fn reviews_come_before_landings(&self) {
            let log = self.plot.lock().expect("the plot").calls.clone();
            let is_read = |it: &String| it.starts_with("search ") || it.starts_with("check ");
            let table = self.host.run.table().expect("table");
            let mut unread = Vec::new();
            let landed = table.steps.iter().filter(|it| !it.mr.is_empty());
            for step in landed.filter(|it| it.state == StepState::Done) {
                let of = |duty: &str| {
                    let name = format!("{duty} {} ", step.name);
                    move |it: &String| (it.clone() + " ").starts_with(&name)
                };
                let at = log.iter().rposition(of("land")).expect("its landing");
                let (before, after) = log.split_at(at);
                assert!(before.iter().any(of("search")), "{} unread", step.name);
                // The epic's own review reads the merged result, a last repair included.
                let of_epic = |it: &&String| {
                    let place = it.split(' ').nth(1).unwrap_or_default();
                    is_read(it) && place.starts_with(|c: char| c == '@' || c.is_ascii_digit())
                };
                if !after.iter().any(|it| of_epic(&it)) {
                    unread.push(&step.name);
                }
                if let Some(repair) = before.iter().rposition(of("repair")) {
                    let is_checked = before[repair..].iter().any(of("check"));
                    assert!(
                        is_checked || self.plot.lock().expect("the plot").unchecked,
                        "nobody checked the last repair of {}",
                        step.name
                    );
                }
                // It has one owner, who gives its position when the claims are sorted.
                if let Some(asked) = log.iter().position(of("owner-position")) {
                    assert!(log[..asked].iter().any(of("sort")), "{log:?}");
                }
            }
            assert_eq!(unread, Vec::<&String>::new(), "{log:#?}");
        }

        /// Exit criterion 4, by the counts that the run itself keeps.
        fn models_are_woken_for_judgment(&self) {
            let run = &self.host.run;
            let of_loop = read_pairs(&run.dir.join(RUN_TSV)).remove("loop");
            let at = of_loop.map_or_else(|| run.dir.clone(), Into::into);
            let text = read_optional_text(&at.join("turns.tsv")).expect("read");
            let text = text.expect("the counts");
            let mut waits = 0;
            for line in text.lines() {
                let cells: Vec<&str> = line.split('\t').collect();
                let [_, of, what, name] = cells[..] else {
                    panic!("{line}");
                };
                match (of, what) {
                    (ACTION, "wait") => waits += 1,
                    // Before any work: the epic must hold its protocol.
                    ("session", "record") if name == "checkpoint" => {}
                    (ACTION, "confirm" | "start" | "wake" | "stop" | "send")
                    | ("session", "host" | "judgment" | "wait")
                    | ("owner" | "driver", "repair" | "position" | "judgment")
                    | ("red-main agent", "repair")
                    // A look of an agent that nobody can wake.
                    | ("owner's wait", "wait") => {}
                    _ => panic!("woken for {line}"),
                }
            }
            let records = text.lines().filter(|it| it.contains("\tsession\trecord\t"));
            let sessions = usize::try_from(run.session().0).expect("a number");
            assert!(records.count() <= sessions, "{text}");
            // Each common wait was ended by a job or an agent: see `goes`.
            assert_eq!(waits, self.waits.get(), "{text}");
            let summary = fs::read_to_string(run.dir.join("summary.md")).expect("the summary");
            // It was written before the session's end was given, and counted.
            let (before, _) = text.trim_end().rsplit_once('\n').expect("two lines");
            for line in counts(before).expect("the counts") {
                assert!(summary.contains(&line), "no `{line}` in {summary}");
            }
            // An owner is started once, and nobody but owners and drivers is.
            let mut acts = self.acts.borrow().clone();
            acts.retain(|it| it.starts_with("start ") || it.starts_with("wake "));
            each_once("asked", &acts);
            let successors = self.plot.lock().expect("the plot").successors;
            let mut started: Vec<&str> = Vec::new();
            for act in acts.iter().filter_map(|it| it.strip_prefix("start ")) {
                started.push(act.rsplit_once('.').expect("a number").0);
            }
            let steps: BTreeSet<&&str> = started.iter().collect();
            assert_eq!(started.len(), steps.len() + successors, "{acts:?}");
        }

        /// No confirmed write to the forge was repeated, and no comment is there twice.
        pub fn nothing_was_done_twice(&self) {
            let state = self.host.looped.world.forge.state();
            // The fake keeps each new issue as it was filed, and every one of these runs
            // is a repair or a remedy, whose own writer marked it.
            let filed = state
                .calls
                .iter()
                .filter(|it| it.starts_with("create-issue "));
            assert_eq!(filed.count(), state.created.len());
            for [name, _, text] in &state.created {
                let is_marked = |it: &str| MARKS.iter().any(|mark| it.starts_with(mark));
                assert!(text.lines().any(is_marked), "{name} has no mark: {text}");
            }
            let calls = written(&state.calls, &state.created);
            let issues = state.issues.values().map(|it| &it.comments);
            let all = issues.chain(state.changes.values().map(|it| &it.comments));
            let texts = |it: &Vec<_>| it.iter().map(body).collect::<Vec<String>>();
            let comments: Vec<Vec<String>> = all.map(texts).collect();
            drop(state);
            assert_ne!(calls.len(), 0);
            each_once("written", &calls);
            for texts in comments {
                each_once("commented", &texts);
            }
            assert!(Path::new(&self.host.dir()).is_dir());
        }

        /// Each write that is made once more is seen: the closed epic, spoiled so.
        pub fn repetitions_are_seen(&self) {
            let is_seen = |what: &str| {
                let checked = catch_unwind(AssertUnwindSafe(|| self.nothing_was_done_twice()));
                assert!(checked.is_err(), "{what} twice, and nobody saw it");
            };
            let forge = &self.host.looped.world.forge;
            let calls = forge.state().calls.clone();
            let merge = calls.iter().find(|it| it.starts_with("merge "));
            let merge = merge.expect("a merge").clone();
            let pr = merge.split(' ').nth(1).expect("its PR").to_owned();
            let project = pr.split(['#', '!']).next().expect("its project");
            forge.state().calls.push(merge);
            is_seen("a merge");
            // Attempts that changed nothing are no repetition.
            forge.state().calls.clone_from(&calls);
            let tried = [format!("enqueue {pr}"), format!("lift {pr}")];
            forge.state().calls.extend(tried);
            self.nothing_was_done_twice();
            forge.state().calls.clone_from(&calls);

            let created = forge.state().created.clone();
            for mark in MARKS {
                let made = |number: u32, title: &str, which: &str| {
                    let text = format!("Lost.\n\n{mark}{which} in {project}#1 -->\n");
                    [format!("{project}#{number}"), title.to_owned(), text]
                };
                let files = |two: [[String; 3]; 2]| {
                    let mut state = forge.state();
                    let named = two
                        .iter()
                        .map(|it| format!("create-issue {} {}", it[0], it[1]));
                    state.calls.extend(named);
                    state.created.extend(two);
                    drop(state);
                };
                let two = [made(901, "Lost", "1"), made(902, "Gone", "1")];
                files(two);
                is_seen("a repair");
                forge.state().created.clone_from(&created);
                forge.state().calls.clone_from(&calls);
                let two = [made(901, "Lost", "1"), made(902, "Lost", "2")];
                files(two);
                self.nothing_was_done_twice();
                forge.state().created.clone_from(&created);
                forge.state().calls.clone_from(&calls);
            }
            let mut state = forge.state();
            let comments = &mut state.changes.get_mut(&pr).expect("the PR").comments;
            let one = comments.first().expect("a comment").clone();
            comments.push(one);
            drop(state);
            is_seen("a comment on a PR");
            let mut state = forge.state();
            state.changes.get_mut(&pr).expect("the PR").comments.pop();
            drop(state);

            // So is a job that runs again in its session, and an answer given once more.
            let fails = |what: &str| {
                let checked = catch_unwind(AssertUnwindSafe(|| self.accounts()));
                assert!(checked.is_err(), "{what} twice, and nobody saw it");
            };
            let job = self.jobs.borrow().last().expect("a job").clone();
            self.jobs.borrow_mut().push(job);
            fails("a job");
            self.jobs.borrow_mut().pop();
            self.plot.lock().expect("the plot").answers += 1;
            fails("an answer");
            self.plot.lock().expect("the plot").answers -= 1;

            // And a defect whose end nobody is told.
            let lost = found("1-1", "It has no end", "lib/shop.ex:1");
            self.plot.lock().expect("the plot").finds.push(lost);
            let checked = catch_unwind(AssertUnwindSafe(|| self.findings_have_an_end()));
            assert!(checked.is_err(), "a defect has no end, and nobody saw it");
            self.plot.lock().expect("the plot").finds.pop();
            self.accounts();
        }
    }
}
