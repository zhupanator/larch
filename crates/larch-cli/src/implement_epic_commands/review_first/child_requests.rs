//! What a child's review asks of its owner, and how it takes the answer (#9738).
//!
//! A request goes by a name that its records alone give, so whoever asks again
//! finds the same one, an answer given twice does no harm, and one to a request
//! that the review has left behind changes nothing.

use super::{
    ReviewFirstArgs, argument,
    child_inputs::{Inputs, heads_of},
    child_panel::Round,
};
use crate::{
    implement_epic_commands::{
        binding::with_forge,
        evidence_gate::{Fault, conflicts, failures, heads_on_record, there},
        programs::programs,
        read_file,
        red_round::{answered as answered_reds, ended, save},
        review_cli::ReviewClone,
        write_atomic,
    },
    review_engine_commands::{
        child_rounds::{Child, folder, keep_repairs},
        discussing::Held,
        driving::{keep, text},
    },
};
use larch_adapters::GixRepository;
use larch_core::{
    RepositoryRead as _, Revision as GitRevision,
    implement_epic::{identity::same_change, red_round::RedRound},
    redact_issue_text_outbound,
    review_engine::{
        claims::Inventory,
        discussion::{Discussion, Seat},
        left::Cause,
        panel::{Level, Right},
        record::{RecordRef, write},
        repairs::{Answer, Because, Due, Repairs, answered, asked, form, refusal},
        rounds::{Next, Round as Records},
        subject::{Commit, Digest, Evidence, EvidenceKind, Party, Place, Revision, Severity},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::{Path, PathBuf},
};

/// Who answers for the step.
const OWNER: &str = "owner";
/// Which heads with a failure make the change of a reviewed one, in the step's directory.
const ALIKE: &str = "same-heads.json";

/// Something that the review can't go on without.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub id: String,
    /// What it asks, with the form of the answer.
    pub evidence: PathBuf,
    /// Whether it asks for a push.
    pub repairs: bool,
    /// The round of the review that asks.
    pub round: u8,
}

/// What asks for a repair, as it was asked.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    place: Place,
    /// Where the PRs stood.
    revisions: Vec<Revision>,
    due: Vec<Due>,
}

/// The beginning of a text's digest, enough to tell two requests of a round
/// apart.
fn short(text: &str) -> String {
    Digest::of(text).as_str().chars().take(12).collect()
}

impl Request {
    /// The request in `file`, which asks for the lead's positions in `exchange` of
    /// round `round`, or for its choice.
    pub(super) fn of_discussion(
        round: u8,
        exchange: Option<u8>,
        file: PathBuf,
    ) -> Result<Self, String> {
        let asks = text(&file)?.ok_or_else(|| format!("{}: it is gone", file.display()))?;
        let digest = short(&asks);
        Ok(Self {
            id: exchange.map_or_else(
                || format!("choice-{round}-{digest}"),
                |exchange| format!("position-{round}-{exchange}-{digest}"),
            ),
            evidence: file,
            repairs: false,
            round,
        })
    }

    /// How a host has it answered: who may, with which command.
    pub(super) fn lines(&self, args: &ReviewFirstArgs, inputs: &Inputs) -> Vec<String> {
        let clones = if self.repairs {
            let one = |_| " --clone <the clone of the change>".to_owned();
            let many = inputs.fixed.changes.iter().map(one);
            many.collect::<String>()
        } else {
            String::new()
        };
        let first = if self.repairs {
            "once the repairs are committed, "
        } else {
            ""
        };
        vec![
            format!("request {}", self.id),
            format!("evidence {}", self.evidence.display()),
            format!(
                "answer {first}by the step's owner alone, in a file, in the form that the evidence shows"
            ),
            format!(
                "accepts {} review-first --run {} --step {} --request {} --answer <file>{clones}",
                super::OWNED,
                argument(&args.run),
                args.step,
                self.id
            ),
        ]
    }
}

/// What a request's name says it is of.
enum Named<'a> {
    /// The round, the exchange, or none for the choice, and the digest.
    Discussion(u8, Option<u8>, &'a str),
    Repair(u8),
}

fn named(id: &str) -> Option<Named<'_>> {
    let parts: Vec<&str> = id.split('-').collect();
    Some(match parts.as_slice() {
        ["position", round, exchange, digest] => {
            Named::Discussion(round.parse().ok()?, Some(exchange.parse().ok()?), digest)
        }
        ["choice", round, digest] => Named::Discussion(round.parse().ok()?, None, digest),
        ["repair", round, _] => Named::Repair(round.parse().ok()?),
        _ => return None,
    })
}

fn wanted_file(id: &str) -> String {
    format!("request-{id}.json")
}

impl Round<'_> {
    /// Ask the discussion of `inventory` something, begun now if it wasn't.
    pub(super) fn discussed<T>(
        &self,
        inventory: &Inventory,
        ask: impl FnOnce(&Held<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut seats = Vec::new();
        for one in self.panel.reviewers() {
            let role = &one.role;
            if role.level == Level::Child && role.may(Right::Negotiate) && role.covers.is_none() {
                let role = Party::new(role.id)?;
                let stand_in = self.panel.substitute(&role);
                seats.push(Seat {
                    stand_in: stand_in.map(|it| Party::new(it.role.id)).transpose()?,
                    role,
                });
            }
        }
        let claims = RecordRef::of(inventory, &write(inventory)?);
        let discussion = Discussion::new(claims, Party::new(OWNER)?, seats)?;
        let root = self.root();
        let dir = self.keeper(&root).discussion(inventory.place.round);
        std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        ask(&Held::open(&dir, discussion, inventory)?)
    }

    /// The failed jobs and checks, and the conflicts, that nobody answered yet
    /// where the PRs stand.
    pub(super) fn outside(&self, child: &Child) -> Result<Vec<Due>, String> {
        let Some(stand) = child.history(|it| it.revisions().map(<[Revision]>::to_vec)) else {
            return Ok(Vec::new());
        };
        let heads = self.alike(&stand)?;
        let heads: Vec<&str> = heads.iter().map(String::as_str).collect();
        let mut due: Vec<Due> = Vec::new();
        for one in self.unanswered(child, &heads)? {
            let cause = Cause::job(&one.name);
            let shows = format!("it failed at {}", one.head);
            let evidence = (!one.url.trim().is_empty()).then(|| Evidence {
                kind: EvidenceKind::Run,
                reference: one.url.clone(),
                shows,
            });
            // An answer goes by the name, so one of that name is asked with it.
            if let Some(same) = due.iter_mut().find(|it| it.cause == cause) {
                let _ = write!(same.failure, "; {}", seen(&one));
                same.evidence.extend(evidence);
                continue;
            }
            due.push(Due {
                cause,
                severity: Severity::Blocking,
                failure: seen(&one),
                required:
                    "it passes at the head with the repair, or the answer says why it is left"
                        .to_owned(),
                cases: Vec::new(),
                proof: "the failure seen without the repair, and gone with it".to_owned(),
                evidence: evidence.into_iter().collect(),
            });
        }
        for (number, met) in conflicts(&self.dir, &heads)? {
            let with = Commit::new(&met.with)?;
            if due
                .iter()
                .any(|it| it.cause == Cause::Conflict(with.clone()))
            {
                continue;
            }
            due.push(Due {
                cause: Cause::Conflict(with),
                severity: Severity::Blocking,
                failure: format!(
                    "{} at {} doesn't merge with its target at {}: `merge-target` with the round {number} merges it in, and `findings-{number}.md` tells of it",
                    met.pr, met.head, met.with
                ),
                required: "the PR merges with its target, and keeps what both changes are for"
                    .to_owned(),
                cases: Vec::new(),
                proof: "the merge is made, and the tests of what both changes touch pass".to_owned(),
                evidence: Vec::new(),
            });
        }
        Ok(due)
    }

    /// The heads of `stand`, and each at which something failed that makes the change of
    /// one of them, as where a landing brought the target in. What failed before one of
    /// them was made is no failure of that one.
    fn alike(&self, stand: &[Revision]) -> Result<Vec<String>, String> {
        let mut heads: Vec<String> = stand.iter().map(|it| it.head.to_string()).collect();
        // Two commits always compare alike, so the forge is asked once.
        let file = self.dir.join(ALIKE);
        let mut known: BTreeMap<String, bool> = (text(&file)?)
            .map_or_else(|| Ok(BTreeMap::new()), |it| serde_json::from_str(&it))
            .map_err(|error| format!("{}: {error}", file.display()))?;
        let inputs = Inputs::of(&self.dir, &self.place)?;
        for (pr, head) in heads_on_record(&self.dir)? {
            let own = |it: &&Revision| it.of == pr && it.head.as_str() != head;
            let Some(own) = stand.iter().find(own) else {
                continue;
            };
            let pair = format!("{pr} {} {head}", own.head);
            if !known.contains_key(&pair) {
                let commits = inputs.as_ref().map(|it| Commits::of(&it.commits));
                if let Some(Ok(commits)) = commits
                    && commits.goes_on(&head, own.head.as_str())
                {
                    continue;
                }
                let same = with_forge(&self.run.epic(), async |forge, _| {
                    there(same_change(forge, &pr, own.head.as_str(), &head).await)
                })?;
                // One that can't be read says nothing, as in the landing's gate.
                let Ok(same) = same else { continue };
                known.insert(pair.clone(), same);
                let told = serde_json::to_string(&known).map_err(|error| error.to_string())?;
                write_atomic(&file, &(told + "\n"))?;
            }
            if known[&pair] {
                heads.push(head);
            }
        }
        Ok(heads)
    }

    /// The failures at `heads` that no answer leaves as they are.
    fn unanswered(&self, child: &Child, heads: &[&str]) -> Result<Vec<Fault>, String> {
        let left = |one: &Fault| {
            let mut pushes = child.rounds().iter().flat_map(|round| &round.repairs);
            pushes.any(|push| {
                (push.repairs.due.iter().zip(&push.repairs.answers))
                    .any(|(due, answer)| tells(due, one) && matches!(answer, Answer::Left { .. }))
            })
        };
        let mut found = failures(&self.dir, heads)?;
        found.retain(|one| !left(one));
        Ok(found)
    }

    /// Ask for the repair of `due`, where the PRs stand.
    pub(super) fn wanted(
        &self,
        child: &Child,
        round: u8,
        due: Vec<Due>,
    ) -> Result<Request, String> {
        let revisions = child.history(|it| it.revisions().map(<[Revision]>::to_vec));
        let wanted = Wanted {
            place: self.at(round),
            revisions: revisions.ok_or("nobody reviewed anything")?,
            due,
        };
        let record = serde_json::to_string_pretty(&wanted).map_err(|error| error.to_string())?;
        let id = format!("repair-{round}-{}", short(&record));
        let dir = folder(&self.dir, round);
        let evidence = dir.join(format!("request-{id}.md"));
        if text(&evidence)?.is_none() {
            let mut asks = format!(
                "# What one push repairs\n\n{}\n# Where the PRs stand\n\n",
                asked(&wanted.due)
            );
            let checked = child.rounds().get(usize::from(round) - 1);
            let missed = (checked.and_then(|it| it.checked.as_ref()))
                .map_or(&[][..], |it| &it.verdicts)
                .iter()
                .filter(|it| !it.done && wanted.due.iter().any(|due| due.cause == it.cause));
            for it in missed {
                let why = it.why.trim().replace('\n', "\n  ");
                let _ = writeln!(
                    asks,
                    "The check of the last repair of {} isn't content: {why}\n",
                    it.cause
                );
            }
            for it in &wanted.revisions {
                let _ = writeln!(asks, "{} at {}, from {}", it.of, it.head, it.base);
            }
            asks.push_str("\n# The form of the answer\n\n");
            asks.push_str("Every heading once: an answer goes for every head and directory named below it. A job alone may be left instead: `## job <name>. left: infrastructure: <why>`, or `target` or `unrepaired` in its place. Of a red CI job's faults some alone may be left, by a line `left: r<n>-g<k> f<l>, r<n>-g<k> f<l>: <why>` under its `fixed in`, with the names that `red-<n>.md` gives them. Where no focused test shows a repair, a line `no test: <why>` says so. `failed`, `nearby` and `recovery` can be `none: <why>`. Where a PR's description alone had to change, change it, push an empty commit that says so (`git commit --allow-empty`), and name that one: the check reads the description as it is then. After the last round nobody reads more: each changed PR then ends with a commit that an answer names, and the last one of a further PR goes in full into `change`.\n\n");
            asks.push_str(&form(&wanted.due));
            keep(&dir, &wanted_file(&id), record.as_bytes())?;
            keep(&dir, &format!("request-{id}.md"), asks.as_bytes())?;
        }
        Ok(Request {
            id,
            evidence,
            repairs: true,
            round,
        })
    }

    /// Take the owner's answer to the request that `args` names, for good. The
    /// same answer again changes nothing.
    ///
    /// # Errors
    /// An answer in another form, one that differs from the one on record, and one
    /// to a request that isn't open any more.
    pub(super) fn accept(
        &self,
        args: &ReviewFirstArgs,
        inputs: &Inputs,
        (id, file): (&str, &Path),
    ) -> Result<Vec<String>, String> {
        // It is posted, so it is taken in its public form.
        let answer = redact_issue_text_outbound(&read_file(file)?).map_err(|_| {
            format!(
                "{}: a secret in it can't be taken out: write it without",
                file.display()
            )
        })?;
        let child = Child::load(&self.dir, &self.place)?;
        match named(id) {
            Some(Named::Discussion(round, exchange, digest)) => {
                self.answer_discussion(&child, id, (round, exchange, digest), &answer)?;
                Ok(Vec::new())
            }
            Some(Named::Repair(round)) => {
                self.answer_repair(&child, (args, inputs), (id, round), &answer)
            }
            None => Err(format!("`{id}` is no request's name")),
        }
    }

    fn answer_discussion(
        &self,
        child: &Child,
        id: &str,
        (round, exchange, digest): (u8, Option<u8>, &str),
        answer: &str,
    ) -> Result<(), String> {
        let unknown =
            || format!("nothing on record asked `{id}`: call without --request for what is open");
        let of = usize::from(round).checked_sub(1);
        let records = of
            .and_then(|of| child.rounds().get(of))
            .ok_or_else(unknown)?;
        let inventory = records.claims.as_ref().ok_or_else(unknown)?;
        self.discussed(inventory, |held| {
            let asks = text(&held.request(exchange))?.ok_or_else(unknown)?;
            if short(&asks) != digest {
                return Err(unknown());
            }
            exchange.map_or_else(
                || held.lead_chooses(answer).map(drop),
                |exchange| held.lead_answers(exchange, answer),
            )
        })
    }

    fn answer_repair(
        &self,
        child: &Child,
        (args, inputs): (&ReviewFirstArgs, &Inputs),
        (id, round): (&str, u8),
        answer: &str,
    ) -> Result<Vec<String>, String> {
        let unknown =
            || format!("nothing on record asked `{id}`: call without --request for what is open");
        let record = text(&folder(&self.dir, round).join(wanted_file(id)))?.ok_or_else(unknown)?;
        let wanted: Wanted =
            serde_json::from_str(&record).map_err(|error| format!("{id}: {error}"))?;
        let records = child
            .rounds()
            .get(usize::from(round) - 1)
            .ok_or_else(unknown)?;
        // Each push went from where the one before it stood.
        let stood = |push: usize| stands(records, push);
        for (number, push) in records.repairs.iter().enumerate() {
            let known = &push.repairs;
            if known.due == wanted.due && stood(number) == Some(&wanted.revisions) {
                let again = answered(
                    (&known.place, &known.revisions),
                    &known.due,
                    answer,
                    &|_| true,
                );
                return if again.as_ref() == Ok(known) {
                    // The first call may have been cut off before it.
                    self.settle_reds(&answered_reds(&self.dir, &wanted.revisions, known)?)?;
                    Ok(Vec::new())
                } else {
                    Err(format!("{id} has already been answered otherwise"))
                };
            }
        }
        let open = || {
            let outside = self.outside(child)?;
            Ok::<_, String>(match child.history(|it| it.next(&outside))? {
                Next::Repair { round: now, due } if now == round => due,
                _ => Vec::new(),
            })
        };
        if open()?.is_empty() || stood(records.repairs.len()) != Some(&wanted.revisions) {
            return Err(format!(
                "{id} isn't open any more: call without --request for what is"
            ));
        }
        let (revisions, early) = with_forge(&self.run.epic(), async |forge, pace| {
            let now = heads_of(forge, self.run, args, inputs, &wanted.revisions).await?;
            // A push before the run has ended costs what it would still show.
            let mut early = Vec::new();
            for (before, now) in wanted.revisions.iter().zip(&now) {
                if before.head != now.head {
                    let of = (before.of.as_str(), before.head.as_str());
                    early.extend(ended((forge, pace), (self.run, self.step), of).await?);
                }
            }
            Ok((now, early))
        })?;
        let open = open()?;
        // Also where the PR was pushed since: its new head may show it late, or never.
        let still = self.alike(&wanted.revisions)?;
        let still: Vec<&str> = still.iter().map(String::as_str).collect();
        // One that the check of its repair met again is due as it was asked before.
        let told = |all: &[Due], one: &Fault| all.iter().any(|due| tells(due, one));
        let more: BTreeSet<String> = (self.unanswered(child, &still)?.iter())
            .filter(|one| told(&open, one) && !told(&wanted.due, one))
            .map(|one| Cause::job(&one.name).to_string())
            .collect();
        if !more.is_empty() {
            let request = self.wanted(child, round, open)?;
            return Err(format!(
                "since then {} failed, at a head that was reviewed: answer {} instead, in {}",
                more.into_iter().collect::<Vec<_>>().join(", "),
                request.id,
                request.evidence.display()
            ));
        }
        let commits = Commits::of(&inputs.commits)?;
        let pushed = |commit: &Commit| commits.pushed(commit, &wanted.revisions, &revisions);
        let place = (&wanted.place, revisions.as_slice());
        let repairs: Repairs =
            answered(place, &wanted.due, answer, &pushed).map_err(|faults| refusal(&faults))?;
        let reds = answered_reds(&self.dir, &wanted.revisions, &repairs)?;
        let runtime = larch_adapters::runtime::LarchRuntime::current_thread()
            .map_err(|error| error.to_string())?;
        let runner = programs();
        let clone = ReviewClone::new(&inputs.commits, &runner);
        runtime.block_on(keep_repairs(&self.dir, &clone, &repairs))?;
        self.settle_reds(&reds)?;
        Ok(early)
    }

    /// Keep the red rounds `reds` with their answers.
    fn settle_reds(&self, reds: &[RedRound]) -> Result<(), String> {
        reds.iter().try_for_each(|red| save(&self.dir, red))
    }
}

/// Where the PRs stood before push `push` of a round.
pub(super) fn stands(of: &Records, push: usize) -> Option<&Vec<Revision>> {
    push.checked_sub(1).map_or_else(
        || of.claims.as_ref().map(|it| &it.revisions),
        |before| of.repairs.get(before).map(|it| &it.repairs.revisions),
    )
}

/// The failure as a request tells it.
fn seen(one: &Fault) -> String {
    // What a program printed is posted with the request.
    let told = redact_issue_text_outbound(&one.told);
    let told = told.unwrap_or_else(|_| "what it told holds a secret".to_owned());
    format!("it failed at {}: {told}", one.head)
}

/// Whether `due` told its owner of this failure, by its head and its record.
fn tells(due: &Due, one: &Fault) -> bool {
    due.cause == Cause::job(&one.name) && due.failure.contains(&seen(one))
}

/// Whether the owner left all that fails at `heads` to others: its target fails the same.
///
/// # Errors
/// Names a record that can't be read.
pub(in super::super) fn left_to_target(
    dir: &Path,
    child: &Child,
    heads: &[&str],
) -> Result<bool, String> {
    let found = failures(dir, heads)?;
    let pushes: Vec<_> = (child.rounds().iter())
        .flat_map(|round| &round.repairs)
        .collect();
    let left = |one: &Fault| {
        let mut answers = { pushes.iter().rev() }
            .flat_map(|push| push.repairs.due.iter().zip(&push.repairs.answers));
        let last = answers.find(|(due, _)| tells(due, one));
        last.is_some_and(|(_, answer)| {
            matches!(
                answer,
                Answer::Left {
                    because: Because::Target,
                    ..
                }
            )
        })
    };
    Ok(!found.is_empty() && found.iter().all(left))
}

/// The commits of the review.
pub(super) struct Commits(GixRepository);

impl Commits {
    pub(super) fn of(clone: &Path) -> Result<Self, String> {
        let failed = |error| format!("{}: {error}", clone.display());
        GixRepository::open(clone).map(Self).map_err(failed)
    }

    /// Whether `head` is a later commit that `before` leads to. Not if either isn't here.
    pub(super) fn goes_on(&self, before: &str, head: &str) -> bool {
        let id = |it: &str| self.0.resolve_revision(&GitRevision::new(it)).ok();
        let (Some(first), Some(last)) = (id(before), id(head)) else {
            return false;
        };
        before != head && self.0.is_ancestor(&first, &last).unwrap_or(false)
    }

    /// Whether `commit` came after a head of `before`, and is in one of `now`.
    fn pushed(&self, commit: &Commit, before: &[Revision], now: &[Revision]) -> bool {
        let below = |head: &Commit| {
            let id = |it: &Commit| self.0.resolve_revision(&GitRevision::new(it.as_str())).ok();
            let (Some(commit), Some(head)) = (id(commit), id(head)) else {
                return false;
            };
            self.0.is_ancestor(&commit, &head).unwrap_or(false)
        };
        now.iter().any(|it| below(&it.head)) && !before.iter().any(|it| below(&it.head))
    }
}
