//! Whom the epic's text is for: which steps' projects all its readers can
//! read, and the marks that stand on the epic for the words of the others.
//!
//! What is withheld, and how, is [`withheld_words`]'s alone.

use super::Run;
use larch_core::implement_epic::{
    blocks::{self, DurableState},
    forge::RunForge,
    table::{StateTable, project_of},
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

/// Whether all of the epic's readers can read a project's files, asked of the
/// forge once for each: its own project's they can, and those that anyone can
/// read. One that the forge doesn't call so is not.
pub(super) struct Readers<'a> {
    forge: &'a dyn RunForge,
    epic: String,
    asked: BTreeMap<String, bool>,
}

impl<'a> Readers<'a> {
    pub(super) const fn new(forge: &'a dyn RunForge, epic: String) -> Self {
        Self {
            forge,
            epic,
            asked: BTreeMap::new(),
        }
    }

    /// Whether they can read each of `projects`, of which there is one.
    pub(super) async fn read_all(&mut self, projects: &BTreeSet<String>) -> bool {
        for project in projects {
            if project_of(&self.epic).is_some_and(|home| home.eq_ignore_ascii_case(project)) {
                continue;
            }
            let public = if let Some(public) = self.asked.get(project) {
                *public
            } else {
                let settings = self.forge.settings(project).await;
                let public = settings.is_ok_and(|settings| settings.public_files);
                self.asked.insert(project.clone(), public);
                public
            };
            if !public {
                return false;
            }
        }
        !projects.is_empty()
    }

    /// Whose words of `table` the epic doesn't show.
    pub(super) async fn hidden(&mut self, table: &StateTable) -> Hidden {
        let mut steps = Vec::new();
        for step in &table.steps {
            let projects = projects_of(step.mr.iter().chain(&step.issue));
            let readable = if projects.is_empty() {
                None
            } else {
                Some(self.read_all(&projects).await)
            };
            steps.push((step.name.as_str(), readable));
        }
        Hidden::of(steps)
    }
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

/// The words that `run` can stand for: those of its own files, as they are now,
/// and of the questions its loop keeps, settled ones too.
fn words_of(run: &Run) -> Option<BTreeMap<String, String>> {
    let marks = Marks::new(run.read_kept(KEY).ok().filter(|key| !key.is_empty())?);
    let state = DurableState {
        table: run.table().ok()?,
        waiting: run.waiting().ok()?,
        ..DurableState::default()
    };
    let _ = withheld_words::published(&state, &Hidden::all(), &marks);
    let issued = super::lifting::loop_dir(run)
        .and_then(|dir| super::issuing::read_issued(&dir).ok())
        .unwrap_or_default();
    for asked in issued {
        let _ = marks.why(&asked.question);
    }
    for name in ["continue.md", super::carrying::EPIC_CONTINUATION] {
        let _ = marks.words(run.read(name).trim());
    }
    Some(marks.into_words())
}

/// `body`, an epic's whole description, with the words back in its state and
/// continuation that a run in `root`, the directory of this machine's runs,
/// still has. Every other mark stays.
pub(super) fn whole(root: Option<&Path>, body: &str) -> String {
    let mut left: BTreeSet<String> = ["state", "continuation"]
        .into_iter()
        .filter_map(|name| blocks::read_block(body, name))
        .flat_map(|text| withheld_words::marks_in(&text))
        .collect();
    let Some(entries) = root
        .filter(|_| !left.is_empty())
        .and_then(|root| fs::read_dir(root).ok())
    else {
        return body.to_owned();
    };
    let mut words = BTreeMap::new();
    for entry in entries.flatten() {
        if left.is_empty() {
            break;
        }
        if let Some(own) = words_of(&Run { dir: entry.path() }) {
            words.extend(own.into_iter().filter(|(id, _)| left.remove(id)));
        }
    }
    larch_core::implement_epic::shared_notes::rewritten(body, |line| {
        withheld_words::restored(line, &words)
    })
}

/// The line that names what of `body` this machine lacks the words of, once
/// [`whole`] put back what it has.
pub(super) fn missing_line(state: Option<&DurableState>, continuation: bool) -> Option<String> {
    let mut named: Vec<String> = Vec::new();
    if let Some(state) = state {
        let has = |text: &str| !withheld_words::marks_in(text).is_empty();
        let notes = state.table.steps.iter().filter(|step| has(&step.note));
        named.extend(notes.map(|step| format!("the note of {}", step.name)));
        let rows = state.waiting.iter().filter(|row| has(&row.why));
        named.extend(rows.map(|row| format!("why {} waits", row.reference)));
    }
    if continuation {
        named.push("the continuation".to_owned());
    }
    (!named.is_empty()).then(|| {
        format!(
            "words-missing {}: they are only on the machine that wrote them; go on from the state, the issues and the PRs",
            named.join(", ")
        )
    })
}
