//! The answers of `git` for the whole runs, kept in
//! `test_data/git/whole-run.txt` (#10146), so that a scenario starts no `git`,
//! also when it asks something new: then it fails with its request. `make
//! store-whole-run-git` runs the scenarios with the installed `git` and writes
//! the file, and `make check-whole-run-git` compares it with what `git` answers
//! now.
//!
//! A line is a name, a blank and what has it: `<key> <JSON>`, the answer to the
//! request that [`Request::key`] names, or `<path of an object> <hex>`, the
//! bytes of a file of git's object store that an answer wrote. The lines are
//! sorted, so two branches that both add answers merge as text.
use super::recorded::{Change, Did, Said, Tree, is_object};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::LazyLock,
    thread,
};

/// Names the file that the answers of the installed `git` are added to; unset,
/// they are the stored ones.
const COLLECT: &str = "LARCH_COLLECT_GIT";

/// The file that the answers go to while they are collected.
pub fn collecting() -> Option<&'static Path> {
    static FILE: LazyLock<Option<PathBuf>> =
        LazyLock::new(|| std::env::var_os(COLLECT).map(PathBuf::from));
    FILE.as_deref()
}

/// What `git` is asked: the words, what they read of the repository, the other
/// repositories, and the objects that git finds in each.
pub struct Request {
    pub words: Vec<String>,
    pub repository: Tree,
    pub others: Vec<Tree>,
    pub objects: Vec<BTreeSet<String>>,
}

impl Request {
    /// The digest of every word, file and object, each after its length. An
    /// object counts by its name, not by the file that holds it.
    pub fn key(&self) -> String {
        fn put(digest: &mut Sha256, bytes: &[u8]) {
            digest.update((bytes.len() as u64).to_le_bytes());
            digest.update(bytes);
        }
        let mut digest = Sha256::new();
        digest.update((self.words.len() as u64).to_le_bytes());
        for word in &self.words {
            put(&mut digest, word.as_bytes());
        }
        for tree in std::iter::once(&self.repository).chain(&self.others) {
            let kept = || tree.iter().filter(|(path, _)| !in_store(path));
            digest.update((kept().count() as u64).to_le_bytes());
            for (path, file) in kept() {
                put(&mut digest, path.as_bytes());
                match file {
                    None => digest.update([0]),
                    Some((mode, bytes)) => {
                        digest.update([1]);
                        digest.update(mode.to_le_bytes());
                        put(&mut digest, bytes);
                    }
                }
            }
        }
        for objects in &self.objects {
            digest.update((objects.len() as u64).to_le_bytes());
            for object in objects {
                put(&mut digest, object.as_bytes());
            }
        }
        hex(&digest.finalize())
    }
}

/// Whether `path` is in git's object store, but for the list of the stores it
/// borrows from.
fn in_store(path: &str) -> bool {
    let name = path.strip_prefix(".git/").unwrap_or(path);
    name.starts_with("objects/") && name != "objects/info/alternates"
}

/// The stored answer to `request`. One that isn't stored ends the test with
/// what was asked: no scenario starts `git`.
pub fn answer(request: &Request) -> Did {
    let line = stored().get(request.key().as_str()).unwrap_or_else(|| {
        panic!(
            "{}: no stored answer for `git {}` in a repository of this content. If the \
             scenario or larch asks something new on purpose, run `make store-whole-run-git` \
             (docs/rust-testing.md)",
            thread::current().name().unwrap_or("a thread"),
            request.words.join(" ")
        )
    });
    parse(line).expect("a well-formed stored answer; run `make store-whole-run-git`")
}

/// Add the answer `did` to `request` to the `file` that collects them.
pub fn collect(file: &Path, request: &Request, did: &Did) {
    let mut lines = String::new();
    let changes: Vec<Value> = std::iter::once(&did.repository)
        .chain(&did.others)
        .map(|change| {
            let written: Map<String, Value> = change
                .written
                .iter()
                .map(|(path, file)| (path.clone(), written(path, file.as_ref(), &mut lines)))
                .collect();
            json!({"removed": change.removed, "written": written})
        })
        .collect();
    let answer = json!({
        "git": request.words,
        "code": did.said.code,
        "stdout": content(&did.said.stdout),
        "stderr": content(&did.said.stderr),
        "changes": changes,
    });
    writeln!(lines, "{} {answer}", request.key()).expect("text");
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .and_then(|mut file| file.write_all(lines.as_bytes()))
        .expect("collected answer");
}

/// A new file as it stands in an answer: null for a folder, else the mode and
/// the content, which for an object is in a line of its own, added to `lines`.
fn written(path: &str, file: Option<&(u32, Vec<u8>)>, lines: &mut String) -> Value {
    let Some((mode, bytes)) = file else {
        return Value::Null;
    };
    if is_object(path) {
        writeln!(lines, "{} {}", object(path), hex(bytes)).expect("text");
        json!([mode])
    } else {
        json!([mode, content(bytes)])
    }
}

/// The path of an object below any repository's `objects/`.
fn object(path: &str) -> &str {
    path.rsplit_once("objects/")
        .map_or(path, |(_, object)| object)
}

/// Text as it is, other bytes as an array of their hexadecimal digits.
fn content(bytes: &[u8]) -> Value {
    std::str::from_utf8(bytes).map_or_else(|_| json!([hex(bytes)]), Value::from)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").expect("text");
        text
    })
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let (digits, _) = text.as_bytes().as_chunks::<2>();
    digits
        .iter()
        .map(|two| u8::from_str_radix(std::str::from_utf8(two).ok()?, 16).ok())
        .collect()
}

/// What each name stands for, in the stored file.
fn stored() -> &'static HashMap<&'static str, &'static str> {
    static LINES: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_data/git/whole-run.txt");
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
            .leak();
        let mut lines = HashMap::new();
        for (name, value) in text.lines().filter_map(|line| line.split_once(' ')) {
            let twice = lines.insert(name, value).is_some();
            assert!(
                !twice,
                "{name} is stored twice: run `make store-whole-run-git`"
            );
        }
        lines
    });
    &LINES
}

fn parse(line: &str) -> Option<Did> {
    let answer: Value = serde_json::from_str(line).ok()?;
    let bytes = |value: &Value| match value {
        Value::String(text) => Some(text.clone().into_bytes()),
        value => unhex(value.get(0)?.as_str()?),
    };
    let mut changes = answer.get("changes")?.as_array()?.iter().map(|change| {
        let removed = change.get("removed")?.as_array()?.iter();
        let written = change.get("written")?.as_object()?.iter();
        Some(Change {
            removed: removed
                .map(|path| path.as_str().map(str::to_owned))
                .collect::<Option<_>>()?,
            written: written
                .map(|(path, file)| {
                    if file.is_null() {
                        return Some((path.clone(), None));
                    }
                    let mode = u32::try_from(file.get(0)?.as_u64()?).ok()?;
                    let bytes = match file.get(1) {
                        Some(content) => bytes(content)?,
                        None => unhex(stored().get(object(path))?)?,
                    };
                    Some((path.clone(), Some((mode, bytes))))
                })
                .collect::<Option<Tree>>()?,
        })
    });
    Some(Did {
        repository: changes.next()??,
        others: changes.collect::<Option<_>>()?,
        said: Said {
            code: answer
                .get("code")?
                .as_i64()
                .and_then(|code| code.try_into().ok()),
            stdout: bytes(answer.get("stdout")?)?,
            stderr: bytes(answer.get("stderr")?)?,
        },
    })
}

#[cfg(test)]
mod stored_answers_tests {
    use super::{Request, answer};
    use crate::implement_epic_commands::tests::whole_run::recorded::Tree;
    use std::collections::BTreeSet;

    fn request(path: &str, bytes: &[u8], object: &str) -> Request {
        Request {
            words: vec!["fetch".to_owned(), "a new remote".to_owned()],
            repository: Tree::from([(path.to_owned(), Some((0o644, bytes.to_vec())))]),
            others: Vec::new(),
            objects: vec![BTreeSet::from([object.to_owned()])],
        }
    }

    #[test]
    #[should_panic(expected = "no stored answer for `git fetch a new remote`")]
    fn a_request_without_a_stored_answer_fails_with_its_words() {
        drop(answer(&request("HEAD", b"", "12ab")));
    }

    #[test]
    fn a_key_names_each_file_and_object_but_not_what_holds_it() {
        let key = request("HEAD", b"one", "12ab").key();
        assert_ne!(key, request("HEAD", b"two", "12ab").key());
        assert_ne!(key, request("config", b"one", "12ab").key());
        assert_ne!(key, request("HEAD", b"one", "34cd").key());
        let stored_in = |path: &str| request(path, b"", "12ab").key();
        assert_eq!(
            stored_in(".git/objects/pack/pack-56.pack"),
            stored_in(".git/objects/12/ab")
        );
        assert_ne!(
            stored_in(".git/objects/info/alternates"),
            stored_in(".git/objects/12/ab")
        );
    }
}
