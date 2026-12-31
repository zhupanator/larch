//! The confirmed findings of an epic's final review, filed as children of the
//! epic that repair them (#9566).
//!
//! Which step repairs a finding stands in the step's note, which is part of the
//! epic's state. So everything here can be done again after a stop: a finding
//! that a step names is done, and each write outside is looked for before it is
//! made. The driver's groups are kept on this machine before the first filing.
//! On another machine what no step names yet is grouped anew.

use super::{
    FoundArgs, Repairs, Run,
    checkpoint::marked_by_run,
    finding::file_found,
    recording::StateLock,
    room::{self, unfiled},
    splitting::outsider,
    write_atomic,
};
use crate::{
    review_engine_commands::driving::{load, save},
    run_and_debug_commands::review::held_in_turn,
};
use larch_core::{
    implement_epic::{
        forge::{FailureKind, Issue, Parent, RunForge},
        found::{AGAINST_NONE, FoundKind, NewStep, new_step, step_name},
        grand_review::{Finding, Findings, Reference},
        ops::add_step,
        protocol,
        repair_children::{Beside, Left, Repaired, left, marked, noted, repaired_by, unmerged},
        table::{StateTable, Step, StepState, project_of},
    },
    review_engine::{
        asking::Request,
        grouping::{Group, Grouping, MOST, On, Ordered, Ungrouped, order},
        subject::{Place, Severity, Unit},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    time::Duration,
};

const REQUEST: &str = "request.md";
const GROUPS: &str = "groups.json";
/// How long an issue may be missing from the forge's list after it was made.
const LATE: Duration = Duration::from_mins(10);

/// The findings of a settled round, whole, with those of all rounds before it.
pub struct Reviewed<'a> {
    pub place: &'a Place,
    pub all: &'a [Findings],
    /// Every project that the epic lands in.
    pub projects: &'a [String],
}

/// What the findings of a round need next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Next {
    /// The driver groups what is left, in answer to this request.
    Group(PathBuf),
    /// Nobody knows yet whether an issue was made: the same again in a while.
    Wait,
    /// Every finding that can be repaired has its step.
    Filed,
}

/// Say what is next for the findings of a round, once what was begun is done, and
/// the lines that tell of it.
///
/// # Errors
/// What the forge or `found` refuses. The same again goes on from there.
pub async fn next(
    forge: &dyn RunForge,
    run: &Run,
    reviewed: &Reviewed<'_>,
) -> Result<(Next, Vec<String>), String> {
    let mut work = Work::open(forge, run, reviewed)?;
    let _held = held_in_turn(&work.dir)?;
    work.go_on().await
}

/// Take the driver's `answer` to [`Next::Group`], and file its groups.
///
/// # Errors
/// An answer that is refused, in words for the driver, and steps that the epic's
/// description has no room for: nothing is filed then. Else as [`next`].
pub async fn answered(
    forge: &dyn RunForge,
    run: &Run,
    reviewed: &Reviewed<'_>,
    answer: &str,
) -> Result<(Next, Vec<String>), String> {
    let mut work = Work::open(forge, run, reviewed)?;
    let _held = held_in_turn(&work.dir)?;
    let grouping = work.taken(answer).await?;
    work.room(&grouping).await?;
    save(&work.dir, GROUPS, &grouping)?;
    work.go_on().await
}

struct Work<'a> {
    forge: &'a dyn RunForge,
    run: &'a Run,
    reviewed: &'a Reviewed<'a>,
    dir: PathBuf,
    lines: Vec<String>,
}

/// Whether an issue that the driver names can be used.
enum Usable {
    Yes(Box<Issue>),
    /// It can't, for a reason that its project may read.
    No(&'static str),
    /// Nothing is said of it.
    Unread,
}

impl<'a> Work<'a> {
    fn open(
        forge: &'a dyn RunForge,
        run: &'a Run,
        reviewed: &'a Reviewed<'a>,
    ) -> Result<Self, String> {
        if !protocol::keeps_remainders(run.protocol()?) {
            return Err("only a review of protocol 3 has repair children".to_owned());
        }
        let place = reviewed.place;
        let Unit::Epic { cycle } = place.unit else {
            return Err(format!("{place} is no round of an epic's review"));
        };
        if place.subject != run.epic() {
            return Err(format!("the findings are of {place}"));
        }
        let dir = run
            .path("repairs")
            .join(format!("C{cycle}-R{}", place.round));
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(Self {
            forge,
            run,
            reviewed,
            dir,
            lines: Vec::new(),
        })
    }

    async fn go_on(&mut self) -> Result<(Next, Vec<String>), String> {
        let grouping = load::<Grouping>(&self.dir, GROUPS, self.reviewed.place)?;
        let done = match &grouping {
            Some(grouping) => self.file(grouping).await?,
            None => self.recover().await?,
        };
        let next = if done {
            self.repeated().await?;
            self.ask().await?
        } else {
            Next::Wait
        };
        Ok((next, std::mem::take(&mut self.lines)))
    }

    fn left(&self, table: &StateTable) -> Vec<Left<'a>> {
        left(self.reviewed.all, self.reviewed.place, table)
    }

    fn finding(&self, reference: &Reference) -> Option<&'a Finding> {
        let of = |it: &&Findings| it.project == reference.project;
        (self.reviewed.all.iter().filter(of)).find_map(|record| {
            (record.findings.iter()).find(|it| record.reference(it.number) == *reference)
        })
    }

    fn is_critical(&self, reference: &Reference) -> bool {
        self.finding(reference)
            .is_none_or(|it| it.severity == Severity::Critical)
    }

    async fn issue(&self, reference: &str) -> Result<Issue, String> {
        let read = self.forge.read_issue(reference).await;
        read.map_err(|why| format!("{reference}: {why}"))
    }

    /// Ask `then` something about what is left to group.
    async fn ungrouped<T>(&self, then: impl FnOnce(&Ungrouped<'_>) -> T) -> Result<T, String> {
        let table = self.run.table()?;
        let findings = self.left(&table).into_iter().filter_map(|it| match it {
            Left::Group(reference, finding) => Some((reference, finding)),
            _ => None,
        });
        let children = unmerged(&table, &self.issues_of(&table).await?);
        Ok(then(&Ungrouped {
            place: self.reviewed.place,
            projects: self.reviewed.projects,
            findings: findings.collect(),
            children: &children,
            full: self.run.found()?.iter().any(|row| row.child_limit),
        }))
    }

    /// The issues of the repairs in `table` that aren't merged.
    async fn issues_of(&self, table: &StateTable) -> Result<Vec<Issue>, String> {
        let mut issues = Vec::new();
        for step in table.steps.iter().filter(|it| !it.state.is_finished()) {
            if let Some(issue) = &step.issue
                && !repaired_by(step).is_empty()
            {
                issues.push(self.issue(issue).await?);
            }
        }
        Ok(issues)
    }

    async fn ask(&mut self) -> Result<Next, String> {
        for one in self.left(&self.run.table()?) {
            match one {
                Left::Open(reference) => (self.lines).push(format!("open\t{reference}")),
                Left::Untold(reference) => (self.lines).push(format!("untold\t{reference}")),
                Left::Group(..) | Left::Again(..) => {}
            }
        }
        let Some(request) = self.ungrouped(requested).await?? else {
            return Ok(Next::Filed);
        };
        // An answer names the request it is to, so an older one is refused.
        let file = self.dir.join(REQUEST);
        write_atomic(&file, &request.text)?;
        Ok(Next::Group(file))
    }

    async fn taken(&self, answer: &str) -> Result<Grouping, String> {
        let taken = |asked: &Ungrouped<'_>| {
            let request: Request = asked.request()?.ok_or("no finding is left to group")?;
            (asked.take(&request, answer)).map_err(|fault| fault.to_string())
        };
        self.ungrouped(taken).await?
    }

    fn repaired<'g>(&self, epic: &'g str, group: &'g Group) -> Result<Repaired<'g>, String>
    where
        'a: 'g,
    {
        let told = |it: &Reference| {
            let finding = self
                .finding(it)
                .ok_or_else(|| format!("{it} isn't there"))?;
            Ok((it.clone(), finding))
        };
        let findings = group.findings.iter().map(told);
        Ok(Repaired {
            epic,
            group,
            findings: findings.collect::<Result<_, String>>()?,
        })
    }

    /// The groups in the order of their filing. The children that this grouping
    /// itself made are none that it waits for.
    async fn ordered<'g>(&self, grouping: &'g Grouping) -> Result<Vec<Ordered<'g>>, String> {
        let table = self.run.table()?;
        let mut children = unmerged(&table, &self.issues_of(&table).await?);
        let own: BTreeSet<&Reference> = (grouping.groups.iter())
            .flat_map(|it| &it.findings)
            .collect();
        children.retain(|it| !it.findings.iter().all(|one| own.contains(one)));
        order(&grouping.groups, &children)
            .ok_or_else(|| "the groups need each other in a circle".to_owned())
    }

    /// Refuse groups whose steps the epic's description has no room for.
    async fn room(&self, grouping: &Grouping) -> Result<(), String> {
        let mut table = self.run.table()?;
        let mut names = BTreeMap::new();
        let mut titles = BTreeMap::new();
        for (index, one) in self.ordered(grouping).await?.iter().enumerate() {
            let group = one.group;
            let issue = unfiled(&group.project, index);
            let name = step_name(FoundKind::Bug, &issue, &table)?;
            let new = NewStep {
                name: None,
                blocked_by: steps_of(&one.blocked_by, &names)?,
                merge_after: steps_of(&one.merge_after, &names)?,
                note: noted("", &group.findings),
            };
            add_step(
                &mut table,
                new_step(FoundKind::Bug, Some(&issue), &name, &new),
                true,
            )?;
            titles.insert(issue, group.title.clone());
            names.insert(group.number, name);
        }
        room::check(self.forge, self.run, &table, &titles).await
    }

    /// File each group that has no step yet. `false` when nobody knows whether an
    /// issue was made.
    async fn file(&mut self, grouping: &Grouping) -> Result<bool, String> {
        let epic = self.run.epic();
        let mut names = BTreeMap::new();
        for one in self.ordered(grouping).await? {
            let group = one.group;
            let repaired = self.repaired(&epic, group)?;
            let held =
                |step: &&Step| (repaired_by(step).iter()).any(|it| group.findings.contains(it));
            let table = self.run.table()?;
            if let Some(step) = table.steps.iter().find(held) {
                let (name, issue) = (step.name.clone(), step.issue.clone());
                self.keep_back(&name, &repaired)?;
                let issue = issue.ok_or_else(|| format!("step {name} has no issue"))?;
                if !self.run.found()?.iter().any(|row| row.issue == issue) {
                    // The last filing stopped before its row was there.
                    self.found(
                        &repaired,
                        Some(&issue),
                        &NewStep::default(),
                        &Beside::default(),
                    )
                    .await?;
                }
                names.insert(group.number, name);
                continue;
            }
            let mut new = NewStep {
                name: None,
                blocked_by: steps_of(&one.blocked_by, &names)?,
                merge_after: steps_of(&one.merge_after, &names)?,
                note: noted("", &group.findings),
            };
            if let Some(step) = &group.joins
                && self.join(step, &repaired, &new.merge_after, true).await?
            {
                names.insert(group.number, step.clone());
                continue;
            }
            let mut beside = Self::beside(&one, &names, &table);
            let mut issue = None;
            if let Some(same) = &group.same {
                let reference = format!("{}#{}", group.project, same.number);
                let step = table.sharing(&reference).first().map(|it| it.name.clone());
                match (self.usable(&group.project, &reference).await?, step) {
                    (Usable::Yes(_), Some(step)) => {
                        if self.join(&step, &repaired, &new.merge_after, true).await? {
                            names.insert(group.number, step);
                            continue;
                        }
                        beside.related = Some((reference, "its repair has begun".to_owned()));
                        if !new.blocked_by.contains(&step) && !new.merge_after.contains(&step) {
                            new.merge_after.push(step);
                        }
                    }
                    (Usable::Yes(read), None) => issue = Some(read.reference),
                    (Usable::No(why), _) => beside.related = Some((reference, why.to_owned())),
                    (Usable::Unread, _) => {}
                }
            }
            let pending = self.pending(group);
            if issue.is_none() && pending.exists() {
                match self.arrived(&repaired).await? {
                    Some(there) => issue = Some(there),
                    None if is_recent(&pending)? => {
                        self.lines.push(format!("wait\tgroup {}", group.number));
                        return Ok(false);
                    }
                    None => {}
                }
            }
            let name = self
                .found(&repaired, issue.as_deref(), &new, &beside)
                .await?;
            names.insert(group.number, name);
        }
        Ok(true)
    }

    fn pending(&self, group: &Group) -> PathBuf {
        self.dir.join(format!("pending-{}", group.number))
    }

    /// The open issue that this run made for `repaired`, if it is listed.
    async fn arrived(&self, repaired: &Repaired<'_>) -> Result<Option<String>, String> {
        let marker = repaired.marker();
        let all = self.made(&repaired.group.project).await?;
        let own = |it: &Issue| it.body.lines().any(|line| line == marker);
        Ok(all.into_iter().find(own).map(|it| it.reference))
    }

    /// The open issues of `project` by the run's account.
    async fn made(&self, project: &str) -> Result<Vec<Issue>, String> {
        let account = self.forge.current_user().await;
        let account = account.map_err(|why| why.to_string())?;
        let mut all = (self.forge.open_issues(project).await).map_err(|why| why.to_string())?;
        all.retain(|it| {
            it.author
                .as_ref()
                .is_some_and(|by| by.login == account.login)
        });
        Ok(all)
    }

    /// What the issue of a group says of others in its own project.
    fn beside(one: &Ordered<'_>, names: &BTreeMap<u32, String>, table: &StateTable) -> Beside {
        let blocked_by = one.group.needs.iter().filter_map(|need| {
            let step = table.get(&step_of(&need.on, names).ok()?)?;
            let issue = step.issue.clone()?;
            let here = project_of(&issue) == Some(one.group.project.as_str());
            here.then(|| (issue, need.what.clone()))
        });
        Beside {
            blocked_by: blocked_by.collect(),
            related: None,
        }
    }

    async fn usable(&self, project: &str, reference: &str) -> Result<Usable, String> {
        let epic = self.run.epic();
        if reference == epic {
            return Ok(Usable::Unread);
        }
        let read = match self.forge.read_issue(reference).await {
            Ok(read) => read,
            Err(why)
                if matches!(
                    why.kind,
                    FailureKind::Timeout | FailureKind::Other | FailureKind::Conflict
                ) =>
            {
                return Err(format!("{reference}: {why}"));
            }
            Err(_) => return Ok(Usable::Unread),
        };
        if read.reference != reference {
            return Ok(Usable::Unread);
        }
        if !read.open {
            return Ok(Usable::No("it is closed"));
        }
        if outsider(self.forge, project, &read).await? {
            return Ok(Usable::No(
                "an account that can't write to the project filed it",
            ));
        }
        let parent = self.forge.parent_of(reference, &epic).await;
        match parent.map_err(|why| format!("{reference}'s parent: {why}"))? {
            Parent::Other => Ok(Usable::No("it belongs to another epic")),
            Parent::This | Parent::None => Ok(Usable::Yes(Box::new(read))),
        }
    }

    /// File `repaired` through `found`, or use `issue` for it. The step's name.
    async fn found(
        &mut self,
        repaired: &Repaired<'_>,
        issue: Option<&str>,
        new: &NewStep,
        beside: &Beside,
    ) -> Result<String, String> {
        let group = repaired.group;
        let (title, body) = match issue {
            Some(issue) => {
                let title = self.issue(issue).await?.title;
                (
                    title.replace(['|', '\t', '\r', '\n'], " "),
                    repaired.comment()?,
                )
            }
            None => repaired.issue(beside)?,
        };
        let number = match issue {
            Some(issue) => Some(number_of(issue)?),
            None => None,
        };
        let steps = |all: &[String]| (!all.is_empty()).then(|| all.join(","));
        let pending = self.pending(group);
        let args = FoundArgs {
            run: self.run.dir.clone(),
            kind: "bug".to_owned(),
            step: "-".to_owned(),
            project: group.project.clone(),
            title,
            against: Some(AGAINST_NONE.to_owned()),
            blocked_by: steps(&new.blocked_by),
            merge_after: steps(&new.merge_after),
            issue: number,
            marker: Some(repaired.marker()),
            repairs: Some(Repairs {
                note: new.note.clone(),
                pending: pending.clone(),
            }),
            ..FoundArgs::default()
        };
        let done = file_found(self.forge, self.run, &args, FoundKind::Bug, &body).await?;
        let issue = (done.lines.first())
            .and_then(|line| line.split('\t').nth(1))
            .ok_or("found named no issue")?
            .to_owned();
        self.lines.extend(done.lines);
        if pending.exists() {
            fs::remove_file(&pending).map_err(|error| error.to_string())?;
        }
        let table = self.run.table()?;
        let name = (table.sharing(&issue).first())
            .map(|it| it.name.clone())
            .ok_or_else(|| format!("{issue} has no step"))?;
        self.keep_back(&name, repaired)?;
        Ok(name)
    }

    /// Write the private texts of `repaired` for the owner of `step`.
    fn keep_back(&mut self, step: &str, repaired: &Repaired<'_>) -> Result<(), String> {
        let (Some(text), Some((first, _))) = (repaired.kept_back(), repaired.findings.first())
        else {
            return Ok(());
        };
        let name = format!("private-{}.md", first.name());
        let file = self.run.step_dir(step)?.join(name);
        if !file.exists() {
            write_atomic(&file, &text)?;
            (self.lines).push(format!("private\t{step}\t{}", file.display()));
        }
        Ok(())
    }

    /// Add `repaired` to `step`, which nobody has begun, and let it land after
    /// `merge_after`. `false` when it can't take them: a repair that has begun, a
    /// critical finding, or, where `limits` count, a ninth one.
    ///
    /// The issue is written before the step's note, both under the state's lock,
    /// so an owner that begins later finds all of it in the issue.
    async fn join(
        &mut self,
        step: &str,
        repaired: &Repaired<'_>,
        merge_after: &[String],
        limits: bool,
    ) -> Result<bool, String> {
        let lock = StateLock::take(self.run, "repairs")?;
        let mut table = self.run.table()?;
        let Some((issue, state)) =
            (table.get(step)).and_then(|it| Some((it.issue.clone()?, it.state)))
        else {
            return Ok(false);
        };
        let read = self.issue(&issue).await?;
        let mut all = table.get(step).map_or_default(repaired_by);
        let had = all.len();
        for one in &repaired.group.findings {
            if !all.contains(one) {
                all.push(one.clone());
            }
        }
        let marker = repaired.marker();
        let there = read.body.lines().any(|line| line == marker);
        let alone = all.len() > 1 && all.iter().any(|it| self.is_critical(it));
        if !there
            && (state != StepState::Todo || !read.open || limits && (all.len() > MOST || alone))
        {
            return Ok(false);
        }
        let Some(text) = repaired.added_to(&read.body, all.len())? else {
            return Ok(false);
        };
        if had == all.len() && there {
            return Ok(true);
        }
        let changed = table.get_mut(step)?;
        changed.note = noted(&changed.note, &repaired.group.findings);
        for other in merge_after.iter().filter(|it| *it != step) {
            let mut after = table.clone();
            let own = after.get_mut(step)?;
            if !own.merge_after.contains(other) && !own.blocked_by.contains(other) {
                own.merge_after.push(other.clone());
            }
            // One that waits for this step already can't land before it.
            if after.validate().is_ok() {
                table = after;
            }
        }
        room::check(self.forge, self.run, &table, &BTreeMap::new()).await?;
        if !there {
            let written = self.forge.write_issue_body(&issue, &read.body, &text).await;
            written.map_err(|why| format!("{issue}: {why}"))?;
        }
        self.run.save_table(&table)?;
        drop(lock);
        self.lines.push(format!("joined\t{step}\t{issue}"));
        self.keep_back(step, repaired)?;
        Ok(true)
    }

    /// Note the findings of defects that a step repairs already, and tell its
    /// issue what this round saw of them.
    async fn repeated(&mut self) -> Result<(), String> {
        let epic = self.run.epic();
        for one in self.left(&self.run.table()?) {
            let Left::Again(reference, finding, step) = one else {
                continue;
            };
            let title = finding.told.as_ref().map_or("", |told| told.title.as_str());
            let group = Group {
                number: 0,
                project: reference.project.clone(),
                title: title.to_owned(),
                findings: vec![reference],
                why: "The review found the same defect again.".to_owned(),
                lines: 0,
                changes: Vec::new(),
                needs: Vec::new(),
                joins: None,
                same: None,
            };
            let repaired = self.repaired(&epic, &group)?;
            if self.join(&step, &repaired, &[], false).await? {
                continue;
            }
            let table = self.run.table()?;
            let of = table.get(&step).filter(|it| !it.state.is_finished());
            if let Some(issue) = of.and_then(|it| it.issue.as_deref()) {
                let there = marked_by_run(self.forge, issue, &repaired.marker()).await;
                if !there.map_err(|why| why.to_string())? {
                    let posted = self.forge.post_comment(issue, &repaired.comment()?).await;
                    posted.map_err(|why| format!("{issue}: {why}"))?;
                }
            }
            let _lock = StateLock::take(self.run, "repairs")?;
            let mut table = self.run.table()?;
            let changed = table.get_mut(&step)?;
            changed.note = noted(&changed.note, &group.findings);
            room::check(self.forge, self.run, &table, &BTreeMap::new()).await?;
            self.run.save_table(&table)?;
            self.lines
                .push(format!("again\t{step}\t{}", group.findings[0]));
            self.keep_back(&step, &repaired)?;
        }
        Ok(())
    }

    /// Give a step to each issue that another machine made for findings of this
    /// round and recorded nowhere. What it waits for isn't known here, so it waits
    /// for every repair that isn't merged.
    async fn recover(&mut self) -> Result<bool, String> {
        let epic = self.run.epic();
        let mut unheld: BTreeSet<Reference> = BTreeSet::new();
        for one in self.left(&self.run.table()?) {
            if let Left::Group(reference, _) = one {
                unheld.insert(reference);
            }
        }
        let projects: BTreeSet<String> = unheld.iter().map(|it| it.project.clone()).collect();
        for project in projects {
            let mut made = self.made(&project).await?;
            made.sort_by_key(|it| number_of(&it.reference).unwrap_or_default());
            for issue in made {
                let findings = marked(&issue.body, &epic, &project);
                if findings.is_empty() || !findings.iter().all(|it| unheld.contains(it)) {
                    continue;
                }
                let table = self.run.table()?;
                let before = table
                    .steps
                    .iter()
                    .filter(|it| !it.state.is_finished() && !repaired_by(it).is_empty());
                let new = NewStep {
                    name: None,
                    blocked_by: before.map(|it| it.name.clone()).collect(),
                    merge_after: Vec::new(),
                    note: noted("", &findings),
                };
                for one in &findings {
                    unheld.remove(one);
                }
                let group = Group {
                    number: 0,
                    project: project.clone(),
                    title: issue.title.clone(),
                    findings,
                    why: "Another session filed it.".to_owned(),
                    lines: 0,
                    changes: Vec::new(),
                    needs: Vec::new(),
                    joins: None,
                    same: None,
                };
                let repaired = self.repaired(&epic, &group)?;
                self.found(&repaired, Some(&issue.reference), &new, &Beside::default())
                    .await?;
            }
        }
        Ok(true)
    }
}

fn step_of(on: &On, names: &BTreeMap<u32, String>) -> Result<String, String> {
    match on {
        On::Step(step) => Ok(step.clone()),
        On::Group(number) => {
            (names.get(number).cloned()).ok_or_else(|| format!("group {number} has no step yet"))
        }
    }
}

/// [`Ungrouped::request`], of findings that live as long as they like.
fn requested(asked: &Ungrouped<'_>) -> Result<Option<Request>, String> {
    asked.request()
}

/// The steps that `all` stand for, each once.
fn steps_of(all: &[On], names: &BTreeMap<u32, String>) -> Result<Vec<String>, String> {
    let mut steps = Vec::new();
    for on in all {
        let step = step_of(on, names)?;
        if !steps.contains(&step) {
            steps.push(step);
        }
    }
    Ok(steps)
}

fn number_of(issue: &str) -> Result<u64, String> {
    let number = issue.rsplit_once('#').and_then(|(_, it)| it.parse().ok());
    number.ok_or_else(|| format!("{issue} is no issue"))
}

/// Whether the creation that `pending` tells of may not be listed yet.
fn is_recent(pending: &std::path::Path) -> Result<bool, String> {
    let made = fs::metadata(pending).and_then(|it| it.modified());
    let made = made.map_err(|error| format!("{}: {error}", pending.display()))?;
    // A clock that was set back tells nothing: wait.
    Ok(made.elapsed().map_or(true, |age| age < LATE))
}
