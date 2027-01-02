//! Whom the epic's text is for: which steps' projects all its readers can
//! read, and the marks that stand on the epic for the words of the others.
//!
//! What is withheld, and how, is [`withheld_words`]'s alone.

use super::{
    Run, lasting,
    repair_children::{is_one_kept_private, private_steps},
    review_first::child_inputs,
};
use larch_core::implement_epic::{
    blocks::{self, DurableState},
    epic_snapshot::is_group_epic,
    forge::{ForgeKind, RunForge},
    table::{Step, StepKind, StepState, WaitingKind, is_issue_ref, project_of},
    withheld_words::{self, Hidden, Marks},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    os::unix::fs::OpenOptionsExt as _,
    path::Path,
};

/// The run's file with the key of its marks, which only its owner may read.
const KEY: &str = "words.key";
/// The file with what a run published and withheld, where [`lasting::words`] says. It
/// never leaves this machine, and only its owner may read it.
pub(super) const PUBLISHED: &str = "as-published.json";
/// The blocks of a description that marks stand in.
const BLOCKS: [&str; 2] = ["state", "continuation"];

/// Whether all of the epic's readers can read a project's files, issues and
/// PRs, asked of the forge once for each: its own project's they can, and those that anyone can
/// read. One that the forge doesn't call so is not.
pub(super) struct Readers<'a> {
    forge: &'a dyn RunForge,
    epic: String,
    home: Option<String>,
    asked: BTreeMap<String, bool>,
    /// Issues that the forge knows nothing of, as they aren't filed yet, and whether each
    /// repairs a finding that is kept private.
    pub(super) unfiled: BTreeMap<String, bool>,
}

impl<'a> Readers<'a> {
    /// Those of `epic`.
    pub(super) fn new(forge: &'a dyn RunForge, epic: &str) -> Self {
        Self::of(forge, epic.to_owned(), project_of(epic).map(str::to_owned))
    }

    /// Those of the project `home`, of what belongs to `epic`.
    const fn of(forge: &'a dyn RunForge, epic: String, home: Option<String>) -> Self {
        Self {
            forge,
            epic,
            home,
            asked: BTreeMap::new(),
            unfiled: BTreeMap::new(),
        }
    }

    /// Whether everyone who reads the project `home` can read `reference` too. Where
    /// nobody knows that, as of a group's epic, they can't.
    pub(super) async fn reads_from(&mut self, home: &str, reference: &str) -> bool {
        self.home = Some(home.to_owned());
        let is_here = project_of(reference).is_some_and(|it| it.eq_ignore_ascii_case(home));
        self.read_named(reference).await
            && (!is_here || !is_issue_ref(reference) || self.read_issues_of(home).await)
    }

    /// Whether they can read `reference`, an issue or a PR by the name that somebody gave
    /// it. Where that name doesn't tell its project, they can't.
    pub(super) async fn read_named(&mut self, reference: &str) -> bool {
        let project = reference.split(['#', '!']).next().unwrap_or_default();
        // A project of GitHub can be called `.github`.
        let is_known = project_of(reference).is_some()
            || self.forge.kind() == ForgeKind::GitHub && project.contains('/');
        is_known
            && !reference.contains('&')
            && self.read_all(&BTreeSet::from([project.to_owned()])).await
            && self.reads_item(reference).await
    }

    /// Whether whoever can read the files and PRs of `project` can read its issues too: a
    /// public project can keep these to its members.
    async fn read_issues_of(&mut self, project: &str) -> bool {
        let name = format!("{project} issues");
        if let Some(open) = self.asked.get(&name) {
            return *open;
        }
        let settings = self.forge.settings(project).await;
        let open = settings.is_ok_and(|it| it.open_issues);
        self.asked.insert(name, open);
        open
    }

    /// Whether they can read each of `projects`, of which there is one.
    pub(super) async fn read_all(&mut self, projects: &BTreeSet<String>) -> bool {
        for project in projects {
            if (self.home.as_ref()).is_some_and(|home| home.eq_ignore_ascii_case(project)) {
                continue;
            }
            let public = if let Some(public) = self.asked.get(project) {
                *public
            } else {
                let settings = self.forge.settings(project).await;
                let public =
                    settings.is_ok_and(|settings| settings.public_files && settings.public_items);
                self.asked.insert(project.clone(), public);
                public
            };
            if !public {
                return false;
            }
        }
        !projects.is_empty()
    }

    /// Whether they can read `reference`, an issue or a PR whose project they
    /// can: GitLab can keep one issue to the project's members.
    async fn reads_item(&mut self, reference: &str) -> bool {
        if self.forge.kind() != ForgeKind::GitLab
            || !is_issue_ref(reference)
            || self.unfiled.contains_key(reference)
        {
            return true;
        }
        if let Some(open) = self.asked.get(reference) {
            return *open;
        }
        let issue = self.forge.read_issue(reference).await;
        let open = issue.is_ok_and(|issue| !issue.members_only);
        self.asked.insert(reference.to_owned(), open);
        open
    }

    /// Those of `references` that they can't read, and the projects of these.
    pub(super) async fn closed<'r>(
        &mut self,
        references: impl IntoIterator<Item = &'r String>,
    ) -> BTreeSet<String> {
        let mut closed = BTreeSet::new();
        for reference in references {
            let projects = projects_of(std::iter::once(reference));
            if projects.is_empty() {
                continue;
            }
            if !self.read_all(&projects).await {
                closed.extend(projects);
                closed.insert(reference.clone());
            } else if !self.reads_item(reference).await {
                closed.insert(reference.clone());
            }
        }
        closed
    }

    /// Whose words of `state` the epic doesn't show: those of a step whose projects they
    /// can't all read, and of one that repairs a private finding. The logs of its `run`
    /// name what the state no longer has.
    pub(super) async fn hidden(&mut self, state: &DurableState, run: Option<&Run>) -> Hidden {
        let mut closed = self
            .closed(state.waiting.iter().map(|row| &row.reference))
            .await;
        closed.extend(self.closed(state.found.iter().map(|row| &row.issue)).await);
        for row in &state.moved {
            closed.extend(
                self.closed(std::iter::once(&row.issue).chain(&row.to))
                    .await,
            );
        }
        let logs = run.map_or_default(super::checkpoint::step_logs);
        closed.extend(self.closed(&withheld_words::held_refs(&logs)).await);
        let mut works_in_closed = false;
        if let Some(landed) = &state.landed {
            let landings = landed.landings.iter();
            closed.extend(self.closed(landings.map(|landing| &landing.pr)).await);
            // A step can start in a project before it has a PR there.
            let targets = landed.targets.iter().map(|it| &it.project);
            for project in targets.chain(landed.later.iter().map(|it| &it.project)) {
                if !self.read_all(&BTreeSet::from([project.clone()])).await {
                    closed.insert(project.clone());
                    works_in_closed = true;
                }
            }
        }
        let mut steps = Vec::new();
        let (mut kept, mut of_closed) = (BTreeSet::new(), BTreeSet::new());
        let files = run.map_or_else(|| Ok(BTreeSet::new()), private_steps);
        for step in &state.table.steps {
            let own: Vec<&String> = step.mr.iter().chain(&step.issue).collect();
            let names_project = !projects_of(own.iter().copied()).is_empty();
            let unread = self.closed(own).await;
            // Nobody is to read what is said of a private finding's repair.
            let new = step.issue.as_ref().and_then(|it| self.unfiled.get(it));
            let private = match &files {
                // Where the files can't be read, its words are withheld once it is filed.
                _ if new.is_some() => Ok(new == Some(&true) || files.is_err()),
                Ok(files) => {
                    let of = (self.epic.as_str(), run, files);
                    is_one_kept_private(self.forge, of, (&state.table, step)).await
                }
                Err(why) => Err(why.clone()),
            };
            let private = private.unwrap_or_else(|why| {
                eprintln!(
                    "{}: its words are withheld, since nobody can tell whether it repairs a private finding: {why}",
                    step.name
                );
                true
            });
            if private {
                kept.insert(step.name.clone());
            }
            // A skill's work can be in any project that a step started in.
            let elsewhere =
                works_in_closed && step.kind == StepKind::Skill && step.state != StepState::Todo;
            // Of a closed project `unread` has the name too, and of a closed issue none.
            if elsewhere || unread.iter().any(|it| project_of(it).is_none()) {
                of_closed.insert(step.name.clone());
            }
            steps.push((
                step.name.as_str(),
                (names_project || elsewhere || private)
                    .then_some(unread.is_empty() && !elsewhere && !private),
            ));
            closed.extend(unread);
        }
        Hidden::of(steps, closed)
            .with_private(kept)
            .with_closed(of_closed)
    }
}

/// Whether everyone who reads `target`, the PR where the review of `step` is posted,
/// can read all that its reviewers were given: each of its `prs`, its issue, those that
/// this one names, and the epic. The forge doesn't say it of a group's epic, which
/// is not counted. Where nobody knows what they were given, they can't.
///
/// # Errors
/// What the reviewers were given can't be read.
pub(super) async fn reads_review(
    forge: &dyn RunForge,
    run: &Run,
    (step, prs): (&Step, &[String]),
    target: &str,
) -> Result<bool, String> {
    let (epic, home) = (run.epic(), project_of(target));
    let (Some(home), Some(named)) = (home, child_inputs::given(&run.step_dir(&step.name)?)?) else {
        return Ok(false);
    };
    let given = prs.iter().chain(&step.issue).chain(&named).chain([&epic]);
    let given = given.filter(|it| !is_group_epic(it));
    Ok(read_from(forge, &epic, home, given).await)
}

/// Whether everyone who reads the project `home` can read each of `references`. Of a
/// group's epic the forge doesn't say it, so they can't.
pub(super) async fn read_from<'r>(
    forge: &dyn RunForge,
    epic: &str,
    home: &str,
    references: impl IntoIterator<Item = &'r String>,
) -> bool {
    let mut readers = Readers::of(forge, epic.to_owned(), None);
    for it in references {
        if !readers.reads_from(home, it).await {
            return false;
        }
    }
    true
}

/// Those of `references` that not everyone who reads the project `home` can read.
pub(super) async fn closed_to(
    forge: &dyn RunForge,
    epic: &str,
    home: &str,
    references: &[String],
) -> Vec<String> {
    let mut readers = Readers::of(forge, epic.to_owned(), None);
    let mut closed = Vec::new();
    for it in references {
        if !readers.reads_from(home, it).await {
            closed.push(it.clone());
        }
    }
    closed
}

/// The records of `run` that name issues and PRs.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn named(run: &Run) -> Result<DurableState, String> {
    Ok(DurableState {
        table: run.table()?,
        waiting: run.waiting()?,
        found: run.found()?,
        moved: run.moved()?,
        landed: super::landed::of_run(run)?,
        ..DurableState::default()
    })
}

/// The mark that stands for `words` of `run` in an issue of the project
/// `repo`, unless all its readers can read each project that the run names.
/// What names no project can't be told, so it isn't one that they can.
///
/// # Errors
/// Names a record or a key that can't be read.
pub(super) async fn mark_outside(
    run: &Run,
    forge: &dyn RunForge,
    repo: &str,
    words: &str,
) -> Result<Option<String>, String> {
    let state = named(run)?;
    let mut readers = Readers::of(forge, run.epic(), Some(repo.to_owned()));
    let mut others = vec![run.epic()];
    others.extend(state.found.iter().map(|row| row.issue.clone()));
    for row in &state.moved {
        others.push(row.issue.clone());
        others.extend(row.to.clone());
    }
    let own = |step: &Step| step.mr.is_empty() && step.issue.is_none();
    let told = others.iter().all(|it| project_of(it).is_some())
        && !state.table.steps.iter().any(own)
        && readers.closed(&others).await.is_empty()
        && !readers.hidden(&state, Some(run)).await.any();
    if told {
        return Ok(None);
    }
    let all = Hidden::of([("", Some(false))], BTreeSet::new());
    Ok(Some(marks(run, &all)?.words(words)))
}

/// The projects of `references`.
pub(super) fn projects_of<'a>(references: impl Iterator<Item = &'a String>) -> BTreeSet<String> {
    references
        .filter_map(|reference| project_of(reference))
        .map(str::to_owned)
        .collect()
}

/// The marks of `run`, whose key is made once any words are `hidden`.
///
/// # Errors
/// Names a key that can't be read or made.
pub(super) fn marks(run: &Run, hidden: &Hidden) -> Result<Marks, String> {
    if !hidden.any() {
        return Ok(Marks::new(String::new()));
    }
    let path = run.dir.join(KEY);
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    let made = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path);
    match made {
        Ok(mut file) => {
            let key = uuid::Uuid::new_v4().simple().to_string();
            file.write_all(key.as_bytes()).map_err(failed)?;
            larch_core::durable::flush(&file).map_err(failed)?;
            Ok(Marks::new(key))
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let key = fs::read_to_string(&path).map_err(failed)?;
            if key.is_empty() {
                return Err(format!("{}: it is empty", path.display()));
            }
            Ok(Marks::new(key))
        }
        Err(error) => Err(failed(error)),
    }
}

/// The state and the continuation of `body`, as a description that holds
/// nothing else.
///
/// # Errors
/// Names a block that can't stand in a description.
fn blocks_of(body: &str) -> Result<String, String> {
    let mut text = String::new();
    for name in BLOCKS {
        if let Some(content) = blocks::read_block(body, name) {
            let content = content.replace("\r\n", "\n");
            text = blocks::write_block(&text, name, Some(content.trim_end()))?;
        }
    }
    Ok(text)
}

/// What a run published with words withheld: the blocks as the epic has them,
/// and as the run does. The last confirmed ones, and those of a write whose
/// outcome isn't known yet.
type Published = Vec<(String, String)>;

/// What `run` published. A damaged record of it is named, and kept beside the new one.
///
/// # Errors
/// One that can't be read or put aside.
fn published(run: &Run) -> Result<Published, String> {
    let words = lasting::words(run);
    let text = words.read_kept(PUBLISHED)?;
    parsed(&words, &text).or_else(|why| {
        let aside = words.path(&format!("{PUBLISHED}.damaged"));
        let moved = fs::rename(words.path(PUBLISHED), &aside);
        moved.map_err(|error| format!("{why}; {}: {error}", aside.display()))?;
        eprintln!("{why}: it is kept as {}", aside.display());
        Ok(Published::new())
    })
}

/// What `text`, the record in the directory of `words`, says was published.
fn parsed(words: &Run, text: &str) -> Result<Published, String> {
    // One that was cut to nothing is damaged.
    if text.is_empty() && !words.exists(PUBLISHED) {
        return Ok(Published::new());
    }
    serde_json::from_str(text)
        .map_err(|error| format!("{}: {error}", words.path(PUBLISHED).display()))
}

/// What the runs in `root` published, each in its directory. A record that is there and
/// can't be read is named: its words count as missing, and nobody takes it for none.
fn all_published(root: &Path) -> Vec<(String, String)> {
    let named = |why: &str| eprintln!("the words that a run withheld can't be read: {why}");
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            named(&format!("{}: {error}", root.display()));
            return Vec::new();
        }
    };
    let mut all = Vec::new();
    for entry in entries {
        let read = entry.map_err(|error| format!("{}: {error}", root.display()));
        let read = read.and_then(|entry| {
            let words = Run { dir: entry.path() };
            if !words.dir.is_dir() {
                return Ok(Vec::new());
            }
            parsed(&words, &words.read_kept(PUBLISHED)?)
        });
        match read {
            Ok(own) => all.extend(own),
            Err(why) => named(&why),
        }
    }
    all
}

/// Keep in `run` what the write of `body` over `before` withholds from
/// `whole`, before it is sent. What the epic had stays until [`confirmed`].
///
/// # Errors
/// Names a file that can't be written.
pub(super) fn publishing(run: &Run, before: &str, body: &str, whole: &str) -> Result<(), String> {
    let (before, now, whole) = (blocks_of(before)?, blocks_of(body)?, blocks_of(whole)?);
    let mut kept = published(run)?;
    kept.retain(|(shown, _)| *shown == before && *shown != now);
    if now != whole {
        kept.push((now, whole));
    }
    keep(run, &kept)
}

/// The epic holds `body` now: what the run published before goes.
///
/// # Errors
/// Names a file that can't be written.
pub(super) fn confirmed(run: &Run, body: &str) -> Result<(), String> {
    let now = blocks_of(body)?;
    let mut kept = published(run)?;
    kept.retain(|(shown, _)| *shown == now);
    keep(run, &kept)
}

fn keep(run: &Run, kept: &Published) -> Result<(), String> {
    let words = lasting::words(run);
    if kept.is_empty() && !words.exists(PUBLISHED) {
        return Ok(());
    }
    let text = serde_json::to_string(kept).map_err(|error| error.to_string())?;
    fs::create_dir_all(&words.dir).map_err(|error| format!("{}: {error}", words.dir.display()))?;
    super::round_files::write_durable(&words.dir, PUBLISHED, text.as_bytes(), None)
}

/// `text`, a run's [`PUBLISHED`], with `change` made in each description of it.
pub(super) fn changed(text: &str, change: impl Fn(&str) -> String) -> String {
    let kept = match serde_json::from_str::<Published>(text) {
        Ok(kept) => kept,
        Err(error) => {
            eprintln!("a {PUBLISHED} keeps the old name, since it is damaged: {error}");
            return text.to_owned();
        }
    };
    let kept: Published = kept
        .iter()
        .map(|(shown, whole)| (change(shown), change(whole)))
        .collect();
    serde_json::to_string(&kept).unwrap_or_else(|_| text.to_owned())
}

/// `body`, an epic's whole description, with the words back in its state and
/// continuation, when both are what a run of this machine published: one in `root`,
/// the directory of the runs, or an earlier one of the loop in `looped`, whose own
/// may be gone. Any others stay as they are: a mark says nothing of where it belongs.
pub(super) fn whole(root: Option<&Path>, looped: Option<&Path>, body: &str) -> String {
    let own = || {
        let shown = blocks_of(body).ok()?;
        if !shown.contains(withheld_words::HELD) {
            return None;
        }
        let roots = [
            root.map(Path::to_owned),
            looped.and_then(lasting::all_words),
        ];
        let all = roots.iter().flatten().flat_map(|root| all_published(root));
        let whole = { all }.find(|(had, _)| *had == shown)?.1;
        let mut body = body.to_owned();
        for name in BLOCKS {
            if let Some(content) = blocks::read_block(&whole, name) {
                body = blocks::write_block(&body, name, Some(&content)).ok()?;
            }
        }
        Some(body)
    };
    own().unwrap_or_else(|| body.to_owned())
}

/// The line that names what of `body` this machine lacks the words of, once
/// [`whole`] put back what it has.
pub(super) fn missing_line(state: Option<&DurableState>, continuation: bool) -> Option<String> {
    let mut named: Vec<String> = Vec::new();
    let has = |text: &str| !withheld_words::marks_in(text).is_empty();
    if let Some(state) = state {
        let notes = state.table.steps.iter().filter(|step| has(&step.note));
        named.extend(notes.map(|step| format!("the note of {}", step.name)));
        let rows = state.waiting.iter().filter(|row| has(&row.why));
        named.extend(rows.map(|row| format!("why {} waits", row.reference)));
        let branches = state.landed.iter().flat_map(withheld_words::branches);
        named.extend(branches.map(|(project, _)| format!("a branch of {project}")));
    }
    if continuation {
        named.push("the continuation".to_owned());
    }
    let asks = state.is_some_and(|state| {
        let mut asked = state.waiting.iter();
        asked.any(|row| row.kind == WaitingKind::Question && has(&row.why))
    });
    let again = if asks {
        "; nobody can answer a question among them: find out yourself whether what it was about still holds, and take it back with `waiting-settle --withdrawn <why>`. Ask anew, in words of your own, only where nobody but the operator can help"
    } else {
        ""
    };
    (!named.is_empty()).then(|| {
        format!(
            "words-missing {}: this machine has no record of them that fits the epic as it is, only that of the run that withheld them, which the epic doesn't name; go on from the state, the issues and the PRs{again}",
            named.join(", ")
        )
    })
}
