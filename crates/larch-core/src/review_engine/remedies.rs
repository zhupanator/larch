//! What a team does with a serious harm that is left after the last cycle of an
//! epic's review (#9568): what its three negotiators are asked, and what follows
//! from their answers.
//!
//! The choices have one order, and each is judged by all three at the same time,
//! without seeing the others' answers. The first one that two of them call less
//! harmful than leaving the harm is taken. Nobody is asked to count.

use super::{
    asking::{Fields, Request, cited, labelled, one_line, severity},
    grouping::Lines,
    localizing::Audience,
    subject::{ItemId, Party, distinct, filled},
};
use crate::implement_epic::{
    brief::section,
    epic_snapshot::TreePath,
    fell_short::said,
    grand_review::Finding,
    panel_answer::{CLOSE, Fault, OPEN, no_key_mark, quoted},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fmt::{self, Write as _},
};

const DRIVER: &str =
    include_str!("../../../../skills/implement-epic/references/v3/grand-driver.md");
/// So many of the three make a choice.
const ENOUGH: usize = 2;

/// What can be done about a harm.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Choice {
    Repair,
    /// A smaller repair, that takes away the material harm.
    Smaller,
    /// Switch the part off and keep the rest.
    Off,
    /// Revert the responsible change with what can't stand without it.
    Revert,
    /// Take a remedy back that did serious harm.
    Undo,
    /// Switch off what of a remedy does the harm.
    Disable,
    /// Leave the harm, and say so.
    Document,
}

impl Choice {
    /// The remedies, in their order. After them the harm is documented.
    pub const REMEDIES: [Self; 4] = [Self::Repair, Self::Smaller, Self::Off, Self::Revert];
    /// What may follow a remedy that did serious harm: one of them, once.
    pub const RECOVERIES: [Self; 2] = [Self::Undo, Self::Disable];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Repair => "repair",
            Self::Smaller => "smaller",
            Self::Off => "off",
            Self::Revert => "revert",
            Self::Undo => "undo",
            Self::Disable => "disable",
            Self::Document => "document",
        }
    }

    #[must_use]
    pub const fn is_recovery(self) -> bool {
        matches!(self, Self::Undo | Self::Disable)
    }
}

impl fmt::Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.word())
    }
}

/// How one negotiator judges a choice, against leaving the harm.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Judgment {
    /// It can be done and does less harm.
    Better,
    /// It would do as much harm or more.
    Worse,
    /// It would not take the harm away.
    Ineffective,
    /// A rule, a protection or a missing approval bars it.
    Unavailable,
}

impl Judgment {
    const ALL: [Self; 4] = [
        Self::Better,
        Self::Worse,
        Self::Ineffective,
        Self::Unavailable,
    ];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Better => "better",
            Self::Worse => "worse",
            Self::Ineffective => "ineffective",
            Self::Unavailable => "unavailable",
        }
    }
}

/// What one project changes for a choice.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub project: String,
    pub title: String,
    pub what: String,
    pub changes: Vec<Lines>,
    /// The PRs that it takes back, dependents included.
    pub reverts: Vec<String>,
    /// The projects whose changes have to land before this one, each with what this
    /// one needs from it.
    pub needs: Vec<(String, String)>,
}

/// One negotiator's view of one choice.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Opinion {
    pub choice: Choice,
    pub judgment: Judgment,
    pub why: String,
    /// What it would break, unmet exit criteria included.
    pub breaks: String,
    /// For a revert: the PRs that build on it and can stand without it, and why.
    pub stands: Vec<(String, String)>,
    /// One for each project that changes. Only of one that is better.
    pub plans: Vec<Plan>,
}

/// What people in one project are told of a harm that is left.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub project: String,
    pub title: String,
    pub effect: String,
    pub mitigation: String,
    /// Where its users would look.
    pub changes: Vec<Lines>,
}

/// What it means to leave the harm.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Leaving {
    /// The state that remains, and why it does the least harm of those that can be
    /// had without another change.
    pub remains: String,
    /// The exit criteria that stay unmet, by their ids.
    pub unmet: Vec<String>,
    pub notes: Vec<Note>,
}

/// One negotiator's answer.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Weighed {
    pub by: Party,
    pub opinions: Vec<Opinion>,
    /// None in a recovery, which decides on no disposition.
    pub leaving: Option<Leaving>,
}

impl Weighed {
    fn on(&self, choice: Choice) -> Option<&Opinion> {
        self.opinions.iter().find(|it| it.choice == choice)
    }
}

/// The first of `options` that two of `all` call better, `None` when there is
/// none.
#[must_use]
pub fn chosen(all: &[Weighed], options: &[Choice]) -> Option<Choice> {
    let is_better = |choice: Choice| {
        let better = all.iter().filter_map(|it| it.on(choice));
        better.filter(|it| it.judgment == Judgment::Better).count() >= ENOUGH
    };
    options.iter().copied().find(|it| is_better(*it))
}

/// How `choice` is carried out: as the first of `all` that wants it says.
#[must_use]
pub fn plans(all: &[Weighed], choice: Choice) -> &[Plan] {
    let wanted = all.iter().filter_map(|it| it.on(choice));
    let mut wanted = wanted.filter(|it| it.judgment == Judgment::Better);
    wanted.next().map_or(&[], |it| &it.plans)
}

/// A defect as one project was told it. It is still open there.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub project: String,
    pub finding: Finding,
    /// Its words are for the whole epic, and no project may be told them.
    pub unworded: bool,
}

impl Open {
    /// What tells it from every other.
    #[must_use]
    pub fn key(&self) -> (&ItemId, &str) {
        (self.finding.known_as(), &self.project)
    }

    /// Whether it says more than `open` do: that is private counts too.
    pub(crate) fn is_news(&self, open: &[&Self]) -> bool {
        let same = |it: &&&Self| it.key() == self.key();
        let mut same = open.iter().filter(same);
        !same.any(|it| it.finding.private || !self.finding.private)
    }

    /// Whether no post has what some check said of it.
    pub(crate) fn is_untold(&self) -> bool {
        let told = self.finding.told.as_ref();
        told.is_some_and(|it| it.fell_short.iter().any(|one| one.untold))
    }

    fn write(&self, body: &mut String) {
        let name = self.finding.known_as();
        let grade = severity(self.finding.severity);
        let _ = writeln!(body, "## {name} in {}, {grade}\n", self.project);
        let Some(told) = &self.finding.told else {
            body.push_str("Its text is private and isn't on this machine.\n\n");
            return;
        };
        let mut text = one_line(&told.title);
        let _ = write!(
            text,
            "\n\nfailure: {}\nrequired: {}\nproof: {}\n",
            told.due.failure, told.due.required, told.due.proof
        );
        for case in &told.due.cases {
            let _ = writeln!(text, "case: {case}");
        }
        for one in &told.due.evidence {
            let _ = writeln!(text, "evidence: {}: {}", one.reference, one.shows);
        }
        let _ = writeln!(body, "{}", cited(&text));
        if !told.fell_short.is_empty() {
            let _ = writeln!(body, "{}", said(&told.fell_short));
        }
        if self.is_untold() {
            body.push_str("Not everyone in the project can read what a check was given. So put nothing of its words into a text for a project.\n\n");
        }
    }
}

/// A PR of the epic that landed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Landed {
    pub pr: String,
    pub project: String,
    pub step: String,
    /// The PRs that were built on it.
    pub below: Vec<String>,
}

/// What the three are asked about one harm.
pub struct Question<'a> {
    /// Such as `h1`.
    pub harm: &'a str,
    /// What has to go: the harm or, in a recovery, what the remedy did.
    pub open: &'a [Open],
    /// What is left as well, and that no remedy is for: it is told of.
    pub also: &'a [Open],
    /// The PR that brought the harm, where that is known.
    pub change: Option<&'a str>,
    /// In their order.
    pub options: &'a [Choice],
    /// Whether the answer says too what leaving the harm means.
    pub leaving: bool,
    /// What was tried and passed over, and how each check ended.
    pub before: &'a str,
    /// Every project that the epic lands in, and what not everyone there can read.
    pub audience: Audience<'a>,
    pub landed: &'a [Landed],
    /// The epic's exit criteria: id and text.
    pub criteria: &'a [(String, String)],
}

const LABELS: [&str; 14] = [
    "judgment",
    "breaks",
    "stands",
    "title",
    "do",
    "changes",
    "reverts",
    "needs",
    "remains",
    "unmet",
    "effect",
    "mitigation",
    "harm",
    "path",
];

/// `<name>: <text>`.
fn pair(text: &str) -> Option<(String, String)> {
    let (name, text) = text.split_once(": ")?;
    let (name, text) = (name.trim().to_owned(), text.trim().to_owned());
    (!name.is_empty() && !text.is_empty()).then_some((name, text))
}

/// Fault each line of `fields` whose label isn't in `labels`.
fn only(fields: &Fields, labels: &[&str], what: &str, faults: &mut Vec<String>) {
    for (label, _) in &fields.0 {
        if !labels.contains(&label.as_str()) {
            faults.push(format!("{what} takes no `{label}:` line"));
        }
    }
}

fn lines(fields: &Fields, what: &str, faults: &mut Vec<String>) -> Vec<Lines> {
    let mut all = Vec::new();
    for one in fields.all("changes") {
        match Lines::new(one) {
            Ok(one) => all.push(one),
            Err(why) => faults.push(format!("{what}: {why}")),
        }
    }
    if all.is_empty() {
        faults.push(format!("{what} needs a `changes:` line"));
    }
    all
}

impl Question<'_> {
    /// The question to `role`.
    ///
    /// # Errors
    /// The shared text lacks its section.
    pub fn request(&self, role: &Party) -> Result<Request, String> {
        let text = section(DRIVER, "What is done about a harm that is left")?;
        let mut body = format!(
            "# The harm `{}`\n\nYou speak as `{role}`.\n\n{}\n\n# What has to go\n\n",
            self.harm,
            text.replace("{{open}}", OPEN).replace("{{close}}", CLOSE)
        );
        self.open.iter().for_each(|it| it.write(&mut body));
        if let Some(change) = self.change {
            let _ = writeln!(body, "{change} brought it. A revert takes that one back.\n");
        }
        if !self.also.is_empty() {
            body.push_str("# What else is left\n\nNo remedy is for it.\n\n");
            self.also.iter().for_each(|it| it.write(&mut body));
        }
        body.push_str("# What was done before\n\n");
        let nothing = self.before.trim().is_empty();
        let _ = writeln!(body, "{}", if nothing { "Nothing.\n" } else { self.before });
        body.push_str("# What you judge now\n\n");
        for choice in self.options {
            let _ = writeln!(body, "- `{choice}`");
        }
        if self.leaving {
            let _ = writeln!(body, "- `{}`, always", Choice::Document);
        }
        body.push_str("\n# The PRs that landed\n\n");
        for one in self.landed {
            let below = if one.below.is_empty() {
                "nothing".to_owned()
            } else {
                one.below.join(", ")
            };
            let _ = writeln!(
                body,
                "- {} in {}, for {}. Built on it: {below}",
                one.pr, one.project, one.step
            );
        }
        body.push_str("\n# The exit criteria\n\n");
        for (id, text) in self.criteria {
            let _ = writeln!(body, "- `{id}`: {}", one_line(text));
        }
        self.audience.note_closed(&mut body);
        Ok(Request::new(role.clone(), Vec::new(), &body))
    }

    /// The `answer` to `request`, checked.
    ///
    /// # Errors
    /// Every fault, in words for whoever answered.
    pub fn take(&self, request: &Request, answer: &str) -> Result<Weighed, Fault> {
        no_key_mark(answer)?;
        let (sections, mut faults) = labelled(request, answer, &|label| LABELS.contains(&label))?;
        let mut opinions: Vec<Opinion> = Vec::new();
        let mut leaving: Option<Leaving> = None;
        for (heading, fields) in &sections {
            let (word, project) = (heading.split_once(" in "))
                .map_or((*heading, None), |(word, project)| (word, Some(project)));
            let document = self.leaving.then_some(&Choice::Document);
            let mut asked = self.options.iter().chain(document);
            let Some(&choice) = asked.find(|it| it.word() == word.trim()) else {
                faults.push(format!("{} is not asked", quoted(heading)));
                continue;
            };
            let project = project.map(str::trim);
            if let Some(other) =
                project.filter(|it| !self.audience.projects.iter().any(|own| own == it))
            {
                faults.push(format!("{} is no project of the epic", quoted(other)));
                continue;
            }
            match (choice, project) {
                (Choice::Document, None) => {
                    if leaving.is_some() {
                        faults.push(format!("`{word}` is there twice"));
                    }
                    leaving = Some(self.leaving(fields, &mut faults));
                }
                (Choice::Document, Some(project)) => match &mut leaving {
                    Some(it) => it.notes.push(note(fields, project, &mut faults)),
                    None => faults.push(format!("`{word}` comes before {}", quoted(heading))),
                },
                (_, None) => opinions.push(opinion(fields, choice, &mut faults)),
                (_, Some(project)) => match opinions.iter_mut().find(|it| it.choice == choice) {
                    Some(it) => it.plans.push(plan(fields, choice, project, &mut faults)),
                    None => faults.push(format!("`{word}` comes before {}", quoted(heading))),
                },
            }
        }
        if faults.is_empty() {
            self.fit(&opinions, leaving.as_ref(), &mut faults);
        }
        if !faults.is_empty() {
            return Err(Fault::new(faults.join("; ")));
        }
        // In the order of the question, whatever that of the answer.
        opinions.sort_by_key(|it| it.choice);
        Ok(Weighed {
            by: request.role.clone(),
            opinions,
            leaving,
        })
    }

    fn leaving(&self, fields: &Fields, faults: &mut Vec<String>) -> Leaving {
        let what = "`document`";
        only(fields, &["remains", "unmet"], what, faults);
        let unmet: Vec<String> = fields.all("unmet").map(str::to_owned).collect();
        for id in &unmet {
            if !self.criteria.iter().any(|(own, _)| own == id) {
                faults.push(format!("{} is no exit criterion's id", quoted(id)));
            }
        }
        Leaving {
            remains: fields.needed("remains", what, faults),
            unmet,
            notes: Vec::new(),
        }
    }

    /// What the parts of an answer must have together.
    fn fit(&self, opinions: &[Opinion], leaving: Option<&Leaving>, faults: &mut Vec<String>) {
        for choice in self.options {
            let count = opinions.iter().filter(|it| it.choice == *choice).count();
            if count != 1 {
                faults.push(format!("`{choice}` is judged {count} times, not once"));
            }
        }
        for one in opinions {
            let what = format!("`{}`", one.choice);
            faults.extend(distinct(&what, one.plans.iter().map(|it| &it.project)).err());
            let better = one.judgment == Judgment::Better;
            if better == one.plans.is_empty() {
                faults.push(if better {
                    format!(
                        "{what} is better, and needs a `{} in <project>` part",
                        one.choice
                    )
                } else {
                    format!("{what} isn't better, and takes no part for a project")
                });
            }
            for plan in &one.plans {
                let what = format!("{what} in {}", plan.project);
                let texts = [&*plan.title, &plan.what];
                self.stays((&what, &plan.project), &texts, &plan.changes, faults);
            }
            let is_ordered = needs(one, &what, faults);
            if better && one.choice == Choice::Revert {
                self.reverts(one, is_ordered, faults);
            }
        }
        match leaving {
            None if self.leaving => faults.push("`document` is missing".to_owned()),
            None => {}
            Some(it) => {
                let own = self.open.iter().chain(self.also);
                let own: BTreeSet<&str> = own.map(|it| &*it.project).collect();
                let told = it.notes.iter().map(|it| &it.project);
                faults.extend(distinct("`document`", told).err());
                for project in &own {
                    if !it.notes.iter().any(|it| it.project == *project) {
                        faults.push(format!("`document in {project}` is missing"));
                    }
                }
                for one in &it.notes {
                    let what = format!("`document in {}`", one.project);
                    if !own.contains(&*one.project) {
                        faults.push(format!("{what}: nothing is left there"));
                    }
                    let texts = [&*one.title, &one.effect, &one.mitigation];
                    self.stays((&what, &one.project), &texts, &one.changes, faults);
                }
            }
        }
    }

    /// Refuse `texts` and `changes` for `project` that belong to another one.
    fn stays(
        &self,
        (what, project): (&str, &str),
        texts: &[&str],
        changes: &[Lines],
        faults: &mut Vec<String>,
    ) {
        let paths: Vec<String> = changes.iter().map(ToString::to_string).collect();
        let mut texts = texts.to_vec();
        texts.extend(paths.iter().map(String::as_str));
        faults.extend(self.audience.admits(what, project, (&texts, &[])).err());
    }

    /// Refuse a revert that leaves out the harm's own change, or what was built on
    /// a change that it takes back.
    fn reverts(&self, one: &Opinion, is_ordered: bool, faults: &mut Vec<String>) {
        let mut gone: BTreeSet<&str> = BTreeSet::new();
        for plan in &one.plans {
            if plan.reverts.is_empty() {
                faults.push(format!(
                    "`revert in {}` needs a `reverts:` line",
                    plan.project
                ));
            }
            for pr in &plan.reverts {
                match self.landed.iter().find(|it| it.pr == *pr) {
                    Some(it) if it.project == plan.project => {
                        gone.insert(pr);
                    }
                    _ => faults.push(format!(
                        "{} is no PR of the epic that landed in {}",
                        quoted(pr),
                        plan.project
                    )),
                }
            }
        }
        if let Some(change) = self.change.filter(|it| !gone.contains(it)) {
            faults.push(format!(
                "`revert` leaves out {change}, which brought the harm"
            ));
        }
        let below = self.landed.iter().filter(|it| gone.contains(&*it.pr));
        let below: BTreeSet<&str> = below.flat_map(|it| &it.below).map(String::as_str).collect();
        for pr in below.difference(&gone) {
            if !one.stands.iter().any(|(it, _)| it == pr) {
                faults.push(format!(
                    "{pr} was built on a PR that is reverted: revert it too, or say in a `stands:` line why it stands without"
                ));
            }
        }
        // What was built on a PR goes first.
        let is_below = |own: &Plan, other: &Plan| {
            let mut landed = self.landed.iter().filter(|it| own.reverts.contains(&it.pr));
            landed.any(|it| it.below.iter().any(|pr| other.reverts.contains(pr)))
        };
        for own in one.plans.iter().filter(|_| is_ordered) {
            for other in one.plans.iter().filter(|it| it.project != own.project) {
                if !is_below(own, other) {
                    continue;
                }
                if is_below(other, own) {
                    faults.push(format!(
                        "`revert in {}` and that in {} were built on each other, so no order of the two works: leave one out, or judge `revert` as unavailable",
                        own.project, other.project
                    ));
                } else if !waits_for(&one.plans, &own.project).contains(&*other.project) {
                    faults.push(format!(
                        "`revert in {}` takes back a PR on which one in {} was built, and needs a `needs:` line for that project",
                        own.project, other.project
                    ));
                }
            }
        }
    }
}

/// The projects that the one of `project` waits for among `plans`, through others too.
fn waits_for<'a>(plans: &'a [Plan], project: &str) -> BTreeSet<&'a str> {
    let mut all = BTreeSet::new();
    let mut open = vec![project];
    while let Some(project) = open.pop() {
        let own = plans.iter().filter(|it| it.project == project);
        for (on, _) in own.flat_map(|it| &it.needs) {
            if all.insert(on.as_str()) {
                open.push(on);
            }
        }
    }
    all
}

/// Refuse an order of the plans of `one` that no landing can follow. Whether there is
/// none.
fn needs(one: &Opinion, what: &str, faults: &mut Vec<String>) -> bool {
    let before = faults.len();
    for plan in &one.plans {
        let own = format!("a project that {what} in {} needs", plan.project);
        faults.extend(distinct(&own, plan.needs.iter().map(|(on, _)| on)).err());
        for (on, _) in &plan.needs {
            if !one.plans.iter().any(|it| it.project == *on) {
                let on = quoted(on);
                faults.push(format!(
                    "{what} in {} needs {on}, which it doesn't change",
                    plan.project
                ));
            }
        }
        if waits_for(&one.plans, &plan.project).contains(&*plan.project) {
            faults.push(format!("{what} in {} needs itself", plan.project));
        }
    }
    before == faults.len()
}

fn opinion(fields: &Fields, choice: Choice, faults: &mut Vec<String>) -> Opinion {
    let what = format!("`{choice}`");
    let labels: &[&str] = if choice == Choice::Revert {
        &["judgment", "breaks", "stands"]
    } else {
        &["judgment", "breaks"]
    };
    only(fields, labels, &what, faults);
    let said = fields.needed("judgment", &what, faults);
    let read = pair(&said).and_then(|(word, why)| {
        let judgment = Judgment::ALL.into_iter().find(|it| it.word() == word)?;
        Some((judgment, why))
    });
    if read.is_none() {
        faults.push(format!(
            "{what}: {} is no `<better, worse, ineffective or unavailable>: <why>`",
            quoted(&said)
        ));
    }
    let (judgment, why) = read.unwrap_or((Judgment::Unavailable, said));
    let mut stands = Vec::new();
    for one in fields.all("stands") {
        match pair(one) {
            Some(one) => stands.push(one),
            None => faults.push(format!("{what}: {} is no `<PR>: <why>`", quoted(one))),
        }
    }
    Opinion {
        choice,
        judgment,
        why,
        breaks: fields.needed("breaks", &what, faults),
        stands,
        plans: Vec::new(),
    }
}

fn plan(fields: &Fields, choice: Choice, project: &str, faults: &mut Vec<String>) -> Plan {
    let what = format!("`{choice} in {project}`");
    let labels: &[&str] = if matches!(choice, Choice::Revert) {
        &["title", "do", "changes", "needs", "reverts"]
    } else {
        &["title", "do", "changes", "needs"]
    };
    only(fields, labels, &what, faults);
    let mut needs = Vec::new();
    for one in fields.all("needs") {
        match pair(one) {
            Some(one) => needs.push(one),
            None => faults.push(format!("{what}: {} is no `<project>: <what>`", quoted(one))),
        }
    }
    Plan {
        project: project.to_owned(),
        title: title(fields, &what, faults),
        what: fields.needed("do", &what, faults),
        changes: lines(fields, &what, faults),
        reverts: fields.all("reverts").map(str::to_owned).collect(),
        needs,
    }
}

fn note(fields: &Fields, project: &str, faults: &mut Vec<String>) -> Note {
    let what = format!("`document in {project}`");
    only(
        fields,
        &["title", "effect", "mitigation", "changes"],
        &what,
        faults,
    );
    Note {
        project: project.to_owned(),
        title: title(fields, &what, faults),
        effect: fields.needed("effect", &what, faults),
        mitigation: fields.needed("mitigation", &what, faults),
        changes: lines(fields, &what, faults),
    }
}

/// The title of an issue, which is also a cell of the plan.
fn title(fields: &Fields, what: &str, faults: &mut Vec<String>) -> String {
    let title = one_line(&fields.needed("title", what, faults));
    if title.contains(['|', '\t']) {
        faults.push(format!("{what}: the title holds a `|` or a tab"));
    }
    title
}

/// Defects that one series of choices is for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Related {
    pub defects: Vec<ItemId>,
    /// Where they lie. None when nobody can tell.
    pub paths: Vec<TreePath>,
}

/// Which of the defects that are left belong together, asked of the driver.
pub struct Inventory<'a> {
    pub open: &'a [Open],
    /// Whether a path is in the trees that were read.
    pub is_there: &'a dyn Fn(&TreePath) -> bool,
}

impl Inventory<'_> {
    /// # Errors
    /// The shared text lacks its section.
    pub fn request(&self) -> Result<Request, String> {
        let text = section(DRIVER, "The harms that are left")?;
        let mut body = format!(
            "# What is still serious after the last cycle\n\n{}\n\n# The harms\n\n",
            text.replace("{{open}}", OPEN).replace("{{close}}", CLOSE)
        );
        self.open.iter().for_each(|it| it.write(&mut body));
        Ok(Request::new(Party::new("driver")?, Vec::new(), &body))
    }

    /// The driver's `answer` to `request`, checked.
    ///
    /// # Errors
    /// Every fault, in words for the driver.
    pub fn take(&self, request: &Request, answer: &str) -> Result<Vec<Related>, Fault> {
        no_key_mark(answer)?;
        let (sections, mut faults) = labelled(request, answer, &|label| LABELS.contains(&label))?;
        let mut left: BTreeSet<&ItemId> = self.open.iter().map(|it| it.key().0).collect();
        let mut all = Vec::new();
        for (heading, fields) in &sections {
            let what = quoted(heading);
            only(fields, &["harm", "path"], &what, &mut faults);
            let mut defects = Vec::new();
            for name in fields.all("harm") {
                match left.iter().find(|it| it.as_str() == name).copied() {
                    Some(id) => {
                        left.remove(id);
                        defects.push(id.clone());
                    }
                    None => faults.push(format!(
                        "{what}: {} is no harm that is left, or is there twice",
                        quoted(name)
                    )),
                }
            }
            if defects.is_empty() {
                faults.push(format!("{what} needs a `harm:` line"));
            }
            let mut paths = Vec::new();
            let said: Vec<&str> = fields.all("path").collect();
            if said.is_empty() {
                faults.push(format!("{what} needs a `path:` line, or `path: unknown`"));
            }
            for one in said.into_iter().filter(|it| *it != "unknown") {
                match TreePath::new(one) {
                    Ok(path) if (self.is_there)(&path) => paths.push(path),
                    Ok(_) => faults.push(format!("{what}: {} is in no tree", quoted(one))),
                    Err(why) => faults.push(format!("{what}: {why}")),
                }
            }
            if fields.all("path").any(|it| it == "unknown") {
                paths.clear();
            }
            all.push(Related { defects, paths });
        }
        faults.extend(left.iter().map(|it| format!("{it} is in no group")));
        if faults.is_empty() {
            Ok(all)
        } else {
            Err(Fault::new(faults.join("; ")))
        }
    }
}

impl Weighed {
    /// Refuse what [`Question::take`] never gives.
    pub(crate) fn check(&self) -> Result<(), String> {
        distinct("a choice", self.opinions.iter().map(|it| it.choice))?;
        for one in &self.opinions {
            filled(one.choice.word(), "reason", &one.why)?;
            if (one.judgment == Judgment::Better) == one.plans.is_empty() {
                return Err(format!("`{}` has not the parts it needs", one.choice));
            }
        }
        Ok(())
    }
}
