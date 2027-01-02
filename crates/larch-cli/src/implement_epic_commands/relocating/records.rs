//! The records of the reviews of a relocated loop's steps (B710 of #10465).
//!
//! A record says itself which epic, step and changes it is of, and is refused
//! under any other name. Another names it by the digest of its text. So all of
//! them are changed together: the names in each, and then each digest of one
//! whose text became another.

use super::{Change, names_in, text_of, unfinished::RECORDING, write_atomic, wrote};
use crate::{
    implement_epic_commands::{
        lasting, red_round::PASSED, review_first::child_panel::WHOLE_REVIEW,
    },
    review_engine_commands::{
        child_rounds::folders,
        confirming::{DEMANDED, DEMANDED_MERGE},
        driving::{ASKED, STAGE},
        keeping::{CUT, Cut, POSTED, REVIEWS},
        settling::MATERIAL,
    },
};
use larch_core::{
    implement_epic::{
        advance::ADVANCE_FILE,
        handback::recording::digest,
        relocation::{rename_project, rename_values},
    },
    review_engine::{
        claims::{Inventory, Sorting},
        confirmed::ASKED as ASKED_BESIDE,
        record::{take, write},
        repairs::Push,
        subject::Digest,
    },
};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
};

/// One record.
struct File {
    path: PathBuf,
    /// Its name in the whole review at `path`, which holds several.
    part: Option<String>,
    was: String,
    now: String,
    /// The pass that changed it last: one that names another is changed after it.
    pass: usize,
}

impl Change {
    /// The operation in the step directory `dir` whose hand-back, not recorded yet, gets
    /// the new name: it knows that text by its digest.
    pub(super) fn operation(&mut self, dir: &Path) -> Result<(), String> {
        let (path, handback) = (dir.join(ADVANCE_FILE), dir.join("handback.md"));
        if !path.is_file() {
            return Ok(());
        }
        let there = fs::read_to_string(&handback)
            .map_err(|error| format!("{}: {error}", handback.display()))?;
        self.file(&path, |own, text| {
            let Ok(mut all) = serde_json::from_str::<serde_json::Value>(text) else {
                return text.to_owned();
            };
            if all["end"]["digest"] != digest(there.as_bytes()) {
                return text.to_owned();
            }
            let now = own.renamed(&there);
            all["end"]["digest"] = digest(now.as_bytes()).into();
            all["end"]["handback"] = now.into();
            serde_json::to_string_pretty(&all).map_or_else(|_| text.to_owned(), |now| now + "\n")
        })
    }

    /// The records of the reviews in the runs `roots`, and those that the loop's
    /// lasting `place` has of its steps.
    pub(super) fn reviews(&mut self, roots: &[PathBuf], place: &Path) -> Result<(), String> {
        let (mut files, mut reviews) = (Vec::new(), Vec::new());
        for root in roots {
            for step in names_in(&root.join("steps"))? {
                let dir = root.join("steps").join(&step);
                if dir.join(PASSED).is_file() {
                    self.file(&dir.join(PASSED), Self::renamed)?;
                }
                in_step(&dir, &mut files)?;
                let answers = root.join(REVIEWS).join(&step);
                below(&answers, &mut files)?;
                reviews.push(answers);
            }
        }
        if let Some(steps) = lasting::all_steps(place) {
            below(&steps, &mut files)?;
        }
        for file in &mut files {
            // The one text among them names the epic within its words.
            file.now = if file.path.ends_with(MATERIAL) {
                rename_project(&file.was, &self.one.from, &self.one.to)
            } else {
                rename_values(&file.was, &self.one.from, &self.one.to)
            };
        }
        settle(&mut files);
        // First of all: what the changes have of these is from before now.
        for answers in reviews {
            let is_of = |file: &File| file.was != file.now && file.path.starts_with(&answers);
            if self.write && files.iter().any(is_of) {
                let text = serde_json::to_string(&Cut::default());
                let text = text.map_err(|error| error.to_string())?;
                write_atomic(&answers.join(CUT), &text)?;
                wrote()?;
            }
        }
        let mut files = together(files)?;
        // One that names another is written before it. So after a break the other still
        // has the text whose digest tells what its name becomes.
        files.sort_by_key(|file| std::cmp::Reverse(file.pass));
        for File { path, now, .. } in files {
            self.file(&path, |_, _| now.clone())?;
        }
        Ok(())
    }
}

/// The records of a step in its directory `dir`. Its recording is changed by itself, and
/// its lists of demanded checks are the owner's words.
fn in_step(dir: &Path, files: &mut Vec<File>) -> Result<(), String> {
    for round in folders(dir)? {
        for file in names_in(&round)? {
            record(&round.join(file), files)?;
        }
    }
    for name in names_in(dir)? {
        if ![RECORDING, DEMANDED, DEMANDED_MERGE].contains(&name.as_str()) {
            record(&dir.join(name), files)?;
        }
    }
    Ok(())
}

/// The records in `dir` and the folders below it. What the changes have under their old
/// names stays noted so: under the new ones it is posted again, and can be read there.
fn below(dir: &Path, files: &mut Vec<File>) -> Result<(), String> {
    for name in names_in(dir)? {
        let path = dir.join(&name);
        if name == STAGE {
            // Of what a call was given, only what it was asked beside its own work.
            let asked = path.join(ASKED_BESIDE);
            if asked.is_file() {
                record(&asked, files)?;
            }
        } else if path.is_dir() && !path.is_symlink() {
            below(&path, files)?;
        } else if ![POSTED, CUT].contains(&name.as_str()) {
            record(&path, files)?;
        }
    }
    Ok(())
}

/// Take the file at `path` if it is a record: all of them are JSON, whatever the name, but
/// for what a call is bound to and the text of what the claims are settled by.
fn record(path: &Path, files: &mut Vec<File>) -> Result<(), String> {
    let Some(was) = text_of(path)? else {
        return Ok(());
    };
    if path.ends_with(WHOLE_REVIEW) {
        let parts: Vec<(String, String)> =
            serde_json::from_str(&was).map_err(|why| format!("{}: {why}", path.display()))?;
        files.extend(parts.into_iter().map(|(name, was)| File {
            path: path.to_owned(),
            part: Some(name),
            now: was.clone(),
            was,
            pass: 0,
        }));
        return Ok(());
    }
    let is_text = [ASKED, ASKED_BESIDE, MATERIAL]
        .iter()
        .any(|name| path.ends_with(name));
    if was.starts_with(['{', '[']) || is_text {
        files.push(File {
            path: path.to_owned(),
            part: None,
            now: was.clone(),
            was,
            pass: 0,
        });
    }
    Ok(())
}

/// `files` with the parts of each whole review as one again. It is written as early as its
/// part that is first. One that changed says that what its change shows is from before.
fn together(files: Vec<File>) -> Result<Vec<File>, String> {
    let mut wholes: BTreeMap<PathBuf, Vec<File>> = BTreeMap::new();
    let mut all = Vec::new();
    for file in files {
        if file.part.is_some() {
            wholes.entry(file.path.clone()).or_default().push(file);
        } else {
            all.push(file);
        }
    }
    for (path, files) in wholes {
        let pass = files.iter().map(|it| it.pass).max().unwrap_or_default();
        let is_changed = files.iter().any(|it| it.was != it.now);
        let parts = (files.into_iter()).filter_map(|it| it.part.map(|name| (name, it.now)));
        let mut parts: Vec<(String, String)> = parts.collect();
        if is_changed {
            let cut = serde_json::to_string(&Cut::default()).map_err(|error| error.to_string())?;
            parts.retain(|(name, _)| name != CUT);
            parts.push((CUT.to_owned(), cut));
        }
        let now = serde_json::to_string(&parts).map_err(|error| error.to_string())?;
        all.push(File {
            path,
            part: None,
            was: String::new(),
            now,
            pass,
        });
    }
    Ok(all)
}

/// Change each digest of a file whose text became another, until none is left: that
/// changes the text of the file that holds it in its turn.
fn settle(files: &mut [File]) {
    let based: Vec<String> = files.iter().map(|file| file.now.clone()).collect();
    for pass in 1..=files.len() {
        let mut became = HashMap::new();
        for file in files.iter().filter(|file| file.was != file.now) {
            became.insert(Digest::of(&file.was), Digest::of(&file.now));
            // The reviewer's record names the repairs of a push, which are in no file of
            // their own.
            if let (Some(was), Some(now)) = (repairs(&file.was), repairs(&file.now)) {
                became.insert(was, now);
            }
            // A plan names the claims as they were before they were settled, which a
            // review from another machine doesn't have.
            if let (Some(was), Some(now)) = (pending(&file.was), pending(&file.now)) {
                became.insert(was, now);
            }
        }
        let mut is_settled = true;
        for (file, based) in files.iter_mut().zip(&based) {
            let now = with_digests(based, &became);
            if now != file.now {
                file.now = now;
                file.pass = pass;
                is_settled = false;
            }
        }
        if is_settled {
            return;
        }
    }
}

/// The digest of the repairs in the push `text`.
fn repairs(text: &str) -> Option<Digest> {
    let push: Push = take("a push", text).ok()?;
    Some(Digest::of(&write(&push.repairs).ok()?))
}

/// The digest of the settled claims in `text` as they were before.
fn pending(text: &str) -> Option<Digest> {
    let claims: Inventory = take("the claims", text).ok()?;
    let sorting = Sorting::Pending;
    Some(Digest::of(&write(&Inventory { sorting, ..claims }).ok()?))
}

fn with_digests(text: &str, became: &HashMap<Digest, Digest>) -> String {
    let now: HashMap<&str, &str> = (became.iter())
        .map(|(was, now)| (was.as_str(), now.as_str()))
        .collect();
    (text.split_inclusive(|it: char| !it.is_ascii_hexdigit()))
        .map(|part| {
            let value = part.trim_end_matches(|it: char| !it.is_ascii_hexdigit());
            now.get(value)
                .map_or_else(|| part.to_owned(), |now| part.replacen(value, now, 1))
        })
        .collect()
}
