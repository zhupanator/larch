//! A step's review round as its ended calls leave it, given as values (#10056):
//! a test whose subject begins after a review writes the round's few files in
//! place of making the calls. `prepared.rs` of the `review-cli` tests holds
//! each byte of it to what real calls leave. It holds a step's first review
//! alone, of texts that no rule redacts: no resumed session, no retry, no
//! substitute and no earlier post.

use super::block_on;
use larch_core::{
    hex_lower,
    implement_epic::{
        caps,
        checks::Files,
        cost::{
            cli::{USAGE_FILE, USAGE_HEADER, token_cells, total_file_name, total_line},
            prices::Billing,
        },
        forge::RunForge as _,
        inputs::{self, Inputs, PrInput},
        panel_pins::{Cli, PanelPins, Role},
        panel_sessions::{Writer, session_file, writer_file},
        rounds,
    },
    redact_issue_text_outbound,
    reviewer_panel::PanelUsage,
};
use larch_test_support::FakeRunForge;
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use std::{fs, path::Path};

/// A reviewer's first call in a session of its own, which ended `ok`.
#[derive(Clone, Debug)]
pub struct PreparedCall {
    pub cli: Cli,
    pub session: String,
    pub usage: PanelUsage,
    pub billing: Billing,
    /// Its seconds, start and end.
    pub time: (u64, String, String),
    /// The findings file it wrote; none when that is lost, with its post.
    pub answer: Option<String>,
}

impl PreparedCall {
    pub fn new(cli: Cli, session: &str, answer: Option<String>) -> Self {
        let at = "2026-01-02T00:00:00Z".to_owned();
        Self {
            cli,
            session: session.to_owned(),
            usage: PanelUsage {
                input: 6,
                cache_read: 4,
                output: 3,
                ..PanelUsage::default()
            },
            // As without an account, Codex logged in and the others with a key.
            billing: if cli == Cli::Codex {
                Billing::Subscription
            } else {
                Billing::Metered
            },
            time: (0, at.clone(), at),
            answer,
        }
    }
}

/// A review and its ended calls, in their order. A test may change either.
#[derive(Clone, Debug)]
pub struct PreparedRound {
    pub inputs: Inputs,
    pub calls: Vec<PreparedCall>,
}

/// A post's record, as `posting.rs` writes it.
#[derive(Serialize)]
struct Posted<'a> {
    step: &'a str,
    pr: &'a str,
    account: &'a str,
    file: &'a str,
    occurrence: usize,
    digest: String,
    source: String,
    state: &'a str,
    sends: u32,
    comment: String,
    before: Vec<String>,
    body: &'a str,
}

fn digest(text: &str) -> String {
    hex_lower(&Sha256::digest(text.as_bytes()))
}

impl PreparedRound {
    /// Review `round` of the open changes `prs`, as the forge has them now.
    pub fn review(
        forge: &FakeRunForge,
        (step, round): (&str, u32),
        panel: &[Cli],
        prs: &[String],
    ) -> Self {
        let prs = prs.iter().map(|pr| {
            let change = block_on(forge.read_change(pr)).expect("the change");
            let (tip, base) = {
                let state = forge.state();
                let given = &state.changes[pr];
                let target = format!("{}:{}", given.project, given.base);
                (
                    state.branches[&target].head.clone(),
                    given.merge_base.clone(),
                )
            };
            PrInput::of(&change, Some(&change.head), base.as_deref(), Some(&tip))
        });
        Self {
            inputs: Inputs {
                step: step.to_owned(),
                round,
                role: inputs::REVIEW.to_owned(),
                panel: panel.iter().map(|cli| cli.as_str().to_owned()).collect(),
                prs: prs.collect(),
                ..Inputs::default()
            },
            calls: Vec::new(),
        }
    }

    /// The round's public files, each before the ones posted after it.
    pub fn files(&self) -> Vec<(String, String)> {
        let round = self.inputs.round;
        let record = self.inputs.text();
        let mut files = vec![(Inputs::file(round), record.clone())];
        for call in &self.calls {
            let cli = call.cli.as_str();
            files.push(inputs::assignment(&record, round, cli, &[]));
            if call.cli == Cli::Codex {
                let line = total_line(&call.session, &call.usage);
                let name = total_file_name(Role::Review, &round.to_string(), 1, None, &line);
                files.push((name, format!("{line}\n")));
            }
            let (_, start, end) = &call.time;
            let ends = (start.as_str(), end.as_str());
            files.push(inputs::ended_call(
                &record,
                (round, cli),
                (cli, 1),
                ends,
                "ok",
            ));
            files.push((session_file(cli, 0), format!("{}\n", call.session)));
            if let Some(answer) = &call.answer {
                files.push((format!("findings-{round}-{cli}.md"), answer.clone()));
            }
        }
        files
    }

    /// Write the round into the step directory `dir`, and post it on `pr` by the
    /// run's account, each post with its record: all of it as calls with
    /// `--post` do when `whole`, else its inputs and its calls' ends alone.
    pub fn write(&self, dir: &Path, forge: &FakeRunForge, pr: &str, whole: bool) {
        let write = |name: &str, text: &str| fs::write(dir.join(name), text).expect("write");
        assert!(!dir.join(USAGE_FILE).exists(), "a step's first calls");
        let files = self.files();
        for (name, text) in &files {
            write(name, text);
        }
        let pins = PanelPins::shipped().expect("shipped pins");
        let round = self.inputs.round.to_string();
        let mut usage = format!("{USAGE_HEADER}\n");
        for call in &self.calls {
            let cli = call.cli.as_str();
            if call.answer.is_some() {
                let answer = format!("findings-{round}-{cli}.md");
                write(
                    &writer_file(&answer),
                    &Writer::new(cli, &call.session).text(),
                );
            }
            let model = &pins.pin(Role::Review, call.cli).expect("a pin").model;
            let [input, read, written, output, reasoning, hour] =
                token_cells(call.cli, &call.usage, true);
            let (seconds, start, end) = &call.time;
            let seconds = seconds.to_string();
            let row = [
                &self.inputs.step,
                "review",
                &round,
                cli,
                "1",
                model,
                &input,
                &read,
                &written,
                &output,
                &reasoning,
                &seconds,
                start,
                end,
                "ok",
                &hour,
                call.billing.as_str(),
            ];
            usage.push_str(&row.join("\t"));
            usage.push('\n');
        }
        write(USAGE_FILE, &usage);
        self.post(&files, (dir, forge, pr), whole);
    }

    fn post(
        &self,
        files: &[(String, String)],
        (dir, forge, pr): (&Path, &FakeRunForge, &str),
        whole: bool,
    ) {
        let held: Files = files.iter().cloned().collect();
        let due = |name: &str| whole || name.starts_with("inputs-");
        for (name, text) in files.iter().filter(|(name, _)| due(name)) {
            let what = rounds::describe(name, |round| caps::round_name(&held, false, round));
            let step = &self.inputs.step;
            let body =
                rounds::compose_protocol_two_comment(step, name, &what, text).expect("a comment");
            assert_eq!(
                redact_issue_text_outbound(&body).as_deref(),
                Ok(body.as_str()),
                "nothing to redact"
            );
            let id = block_on(forge.post_comment(pr, &body)).expect("posted");
            let record = Posted {
                step,
                pr,
                account: "run-bot",
                file: name,
                occurrence: 1,
                digest: digest(&body),
                source: digest(text),
                state: "posted",
                sends: 1,
                comment: id,
                before: Vec::new(),
                body: "",
            };
            let place = dir.join("posting").join(name);
            fs::create_dir_all(&place).expect("a record's directory");
            let record = serde_json::to_string_pretty(&[record]).expect("a record");
            fs::write(place.join("record.json"), record).expect("a record");
        }
    }
}
