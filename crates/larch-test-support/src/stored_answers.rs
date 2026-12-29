//! The stored answers of `git` to the whole runs of `/implement-epic`: the text
//! that `store-git` makes of collected ones, and how two of them differ. The
//! file's lines are described at its reader, `whole_run/stored_answers.rs` of
//! `larch-cli`.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    io::Read as _,
    path::Path,
    process::Command,
};

use flate2::read::ZlibDecoder;
use larch_core::report::sha256_hex;
use serde_json::Value;

/// The start of a pack's name, which goes on with a digest of its bytes.
const PACK: &str = "pack-";

/// What a file of answers holds.
#[derive(Debug)]
pub struct StoredAnswers {
    /// Each line as it is, by its name.
    lines: BTreeMap<String, String>,
    /// Each answer by the key of its request, with every pack named by the
    /// objects in it.
    answers: BTreeMap<String, Value>,
    /// The bytes of each file of git's object store, by its path there.
    objects: BTreeMap<String, Vec<u8>>,
    /// The objects that only a repeated answer wrote, in packs of its own: they
    /// are checked, and not stored.
    spare: BTreeSet<String>,
}

impl StoredAnswers {
    /// Read the file to store: each name once, in order.
    ///
    /// # Errors
    /// Names what is wrong with the file, or with an object in it.
    pub fn stored(text: &str) -> Result<Self, String> {
        let names: Vec<&str> = text.lines().map(name_of).collect();
        for (one, next) in names.iter().zip(names.iter().skip(1)) {
            if one >= next {
                return Err(format!("{next} is stored twice or out of order"));
            }
        }
        Self::read(text)
    }

    /// Read collected lines, in which a name comes as often as it was asked.
    ///
    /// # Errors
    /// As [`Self::stored`], and names two answers to one request.
    pub fn collected(text: &str) -> Result<Self, String> {
        Self::read(text)
    }

    fn read(text: &str) -> Result<Self, String> {
        let mut read = Self {
            lines: BTreeMap::new(),
            answers: BTreeMap::new(),
            objects: BTreeMap::new(),
            spare: BTreeSet::new(),
        };
        let mut said = Vec::new();
        for line in text.lines() {
            let (name, value) = line
                .split_once(' ')
                .ok_or_else(|| format!("no name in `{line}`"))?;
            if value.starts_with('{') {
                said.push((name, value));
            } else {
                let bytes = unhex(value).ok_or_else(|| format!("{name} is no hexadecimal text"))?;
                let same = read.objects.get(name).is_none_or(|kept| {
                    *kept == bytes
                        || content(kept).is_some_and(|kept| content(&bytes) == Some(kept))
                });
                if !same {
                    return Err(format!("{name} has two contents"));
                }
                read.objects.entry(name.to_owned()).or_insert(bytes);
            }
            read.lines
                .entry(name.to_owned())
                .or_insert_with(|| value.to_owned());
        }
        let packs = read.packs()?;
        let (mut used, mut kept_objects) = (BTreeSet::new(), BTreeSet::new());
        for (key, value) in said {
            let answer: Value =
                serde_json::from_str(value).map_err(|error| format!("{key}: {error}"))?;
            read.note_objects(&answer, &mut used)?;
            let named = with_packs(&answer, &packs);
            match read.answers.get(key) {
                // Its line is the one that is kept, with its own packs.
                None => {
                    read.note_objects(&answer, &mut kept_objects)?;
                    read.answers.insert(key.to_owned(), named);
                }
                Some(kept) if *kept == named => {}
                Some(kept) => {
                    return Err(format!("two answers to one request:\n{kept}\n{named}"));
                }
            }
        }
        if let Some(name) = read.objects.keys().find(|name| !used.contains(*name)) {
            return Err(format!("no answer wrote {name}"));
        }
        used.retain(|name| !kept_objects.contains(name));
        read.spare = used;
        Ok(read)
    }

    /// The name of each pack here, and one that its objects give it.
    fn packs(&self) -> Result<BTreeMap<String, String>, String> {
        let indexes = self.objects.iter().filter_map(|(path, bytes)| {
            let name = path.strip_prefix("pack/")?.strip_suffix(".idx")?;
            Some((name, bytes))
        });
        indexes
            .map(|(name, bytes)| {
                let objects = packed_objects(bytes)
                    .ok_or_else(|| format!("{name} has no index of version 2"))?;
                let objects: Vec<String> = objects.into_iter().collect();
                let logical = format!("{PACK}{}", &sha256_hex(&objects.join("\n"))[..40]);
                Ok((name.to_owned(), logical))
            })
            .collect()
    }

    /// Add the paths of the objects that `answer` wrote to `used`.
    fn note_objects(&self, answer: &Value, used: &mut BTreeSet<String>) -> Result<(), String> {
        let changes = answer["changes"].as_array().into_iter().flatten();
        for (path, file) in changes
            .filter_map(|change| change["written"].as_object())
            .flatten()
        {
            // An object is written as its mode alone.
            if file.as_array().is_some_and(|file| file.len() == 1) {
                let name = path
                    .rsplit_once("objects/")
                    .map_or(path.as_str(), |(_, name)| name);
                if !self.objects.contains_key(name) {
                    return Err(format!("the object {name} is not there"));
                }
                used.insert(name.to_owned());
            }
        }
        Ok(())
    }

    /// The file to store.
    #[must_use]
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .filter(|(name, _)| !self.spare.contains(*name))
            .flat_map(|(name, value)| [name, " ", value, "\n"])
            .collect()
    }

    /// Have the installed `git` check that each pack is whole, below `folder`.
    ///
    /// # Errors
    /// Returns what `git` says of a damaged pack, and filesystem errors.
    pub fn verify_packs(&self, folder: &Path) -> Result<(), String> {
        let mut indexes = Vec::new();
        for (path, bytes) in &self.objects {
            if let Some(name) = path.strip_prefix("pack/") {
                let file = folder.join(name);
                fs::write(&file, bytes).map_err(|error| format!("{name}: {error}"))?;
                if name.strip_suffix(".idx").is_some() {
                    indexes.push(file);
                }
            }
        }
        let output = Command::new("git") // lint-subprocess-via-runner: ok a development tool asks the installed git about stored packs
            .arg("verify-pack")
            .args(indexes)
            .output()
            .map_err(|error| format!("git verify-pack: {error}"))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }

    /// A line for each answer or object that only one of the two has, or both,
    /// but otherwise. How git packed or compressed an object depends on its
    /// version, so it doesn't count.
    #[must_use]
    pub fn differences(&self, new: &Self) -> Vec<String> {
        let mut lines = Vec::new();
        for (key, answer) in &self.answers {
            match new.answers.get(key) {
                None => lines.push(format!("no scenario asks now: {}", asked(answer))),
                Some(now) if now != answer => lines.push(format!(
                    "another answer: {}\n  stored {answer}\n  now    {now}",
                    asked(answer)
                )),
                Some(_) => {}
            }
        }
        for (key, answer) in &new.answers {
            if !self.answers.contains_key(key) {
                lines.push(format!("not stored: {}", asked(answer)));
            }
        }
        // The answers name them, so those of only one side are listed already.
        for (name, bytes) in self
            .objects
            .iter()
            .filter(|(name, _)| !name.starts_with("pack/"))
        {
            if let Some(now) = new.objects.get(name)
                && content(bytes).is_none_or(|kept| content(now) != Some(kept))
            {
                lines.push(format!("another content: the object {name}"));
            }
        }
        lines
    }
}

fn name_of(line: &str) -> &str {
    line.split_once(' ').map_or(line, |(name, _)| name)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").expect("text");
        text
    })
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let (digits, []) = text.as_bytes().as_chunks::<2>() else {
        return None;
    };
    digits
        .iter()
        .map(|two| u8::from_str_radix(std::str::from_utf8(two).ok()?, 16).ok())
        .collect()
}

/// What the file of a loose object holds, `None` for a damaged one.
fn content(file: &[u8]) -> Option<Vec<u8>> {
    let mut content = Vec::new();
    ZlibDecoder::new(file).read_to_end(&mut content).ok()?;
    Some(content)
}

/// `value` with each pack that it names by its new name in `packs`.
fn with_packs(value: &Value, packs: &BTreeMap<String, String>) -> Value {
    let named = |text: &str| {
        let mut text = text.to_owned();
        if text.contains(PACK) {
            for (name, logical) in packs {
                text = text.replace(name, logical);
            }
        }
        text
    };
    match value {
        Value::String(text) => Value::String(named(text)),
        Value::Array(values) => values
            .iter()
            .map(|value| with_packs(value, packs))
            .collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| (named(name), with_packs(value, packs)))
            .collect(),
        value => value.clone(),
    }
}

/// The command line that `answer` is to.
fn asked(answer: &Value) -> String {
    let words = answer["git"].as_array().into_iter().flatten();
    std::iter::once("git")
        .chain(words.filter_map(Value::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The names of the objects that the pack of `index` holds; `None` for an index
/// that isn't of version 2 with SHA-1 names.
#[must_use]
pub fn packed_objects(index: &[u8]) -> Option<BTreeSet<String>> {
    const NAMES: usize = 8 + 256 * 4;
    if index.get(..8)? != b"\xfftOc\x00\x00\x00\x02" {
        return None;
    }
    let count = u32::from_be_bytes(index.get(NAMES - 4..NAMES)?.try_into().ok()?);
    let end = NAMES + usize::try_from(count).ok()?.checked_mul(20)?;
    let (names, _) = index.get(NAMES..end)?.as_chunks::<20>();
    Some(names.iter().map(|name| hex(name)).collect())
}

#[cfg(test)]
mod tests {
    use super::{StoredAnswers, hex, packed_objects};
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write as _;

    fn loose(content: &str, level: u32) -> String {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(level));
        encoder.write_all(content.as_bytes()).expect("content");
        hex(&encoder.finish().expect("content"))
    }

    fn index(object: u8) -> Vec<u8> {
        let mut index = b"\xfftOc\x00\x00\x00\x02".to_vec();
        for first in 0..=255_u8 {
            index.extend(u32::from(first >= object).to_be_bytes());
        }
        index.extend([object; 20]);
        index
    }

    /// The answer to `git <command>`, which wrote the object file `path`.
    fn answer(command: &str, code: u8, path: &str) -> String {
        format!(
            r#"{{"changes":[{{"written":{{".git/objects/{path}":[292]}}}}],"code":{code},"git":["{command}"]}}"#
        )
    }

    fn differences(stored: &str, new: &str) -> Vec<String> {
        let stored = StoredAnswers::stored(stored).expect("stored");
        stored.differences(&StoredAnswers::collected(new).expect("collected"))
    }

    #[test]
    fn collected_lines_are_kept_once_and_in_order() {
        let (one, two) = (answer("fetch", 0, "01/ab"), answer("push", 0, "01/ab"));
        let (object, other) = (loose("text", 0), loose("text", 9));
        let collected = format!("bb {two}\n01/ab {object}\naa {one}\n01/ab {other}\nbb {two}\n");
        let read = StoredAnswers::collected(&collected).expect("collected");
        let text = format!("01/ab {object}\naa {one}\nbb {two}\n");
        assert_eq!(read.text(), text);
        assert_eq!(differences(&text, &collected), Vec::<String>::new());
    }

    #[test]
    fn what_contradicts_itself_is_refused() {
        let (one, two) = (answer("fetch", 0, "01/ab"), answer("fetch", 1, "01/ab"));
        let object = format!("01/ab {}\n", loose("text", 0));
        let refused = |text: String| StoredAnswers::collected(&text).expect_err("refused");
        let why = refused(format!("{object}aa {one}\naa {two}\n"));
        assert!(why.starts_with("two answers to one request"), "{why}");
        let other = loose("other", 0);
        let why = refused(format!("{object}01/ab {other}\naa {one}\n"));
        assert_eq!(why, "01/ab has two contents");
        assert_eq!(
            refused(format!("aa {one}\n")),
            "the object 01/ab is not there"
        );
        assert_eq!(refused(object.clone()), "no answer wrote 01/ab");
        let why = StoredAnswers::stored(&format!("{object}aa {one}\naa {one}\n"));
        assert_eq!(
            why.expect_err("refused"),
            "aa is stored twice or out of order"
        );
    }

    #[test]
    fn a_missing_a_changed_and_an_unused_answer_differ() {
        let object = format!("01/ab {}\n", loose("text", 0));
        let [fetch, push, clone] =
            ["fetch", "push", "clone"].map(|command| answer(command, 0, "01/ab"));
        let stored = format!("{object}aa {fetch}\nbb {push}\n");
        let changed = answer("fetch", 1, "01/ab");
        let lines = differences(&stored, &format!("{object}aa {changed}\ncc {clone}\n"));
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].starts_with("another answer: git fetch\n"));
        assert_eq!(lines[1], "no scenario asks now: git push");
        assert_eq!(lines[2], "not stored: git clone");
    }

    #[test]
    fn a_changed_or_damaged_object_differs() {
        let fetch = answer("fetch", 0, "01/ab");
        let with = |object: &str| format!("01/ab {object}\naa {fetch}\n");
        let new = with(&loose("text", 0));
        for stored in [loose("other", 0), "00".to_owned()] {
            assert_eq!(
                differences(&with(&stored), &new),
                ["another content: the object 01/ab"]
            );
        }
    }

    #[test]
    fn of_two_packs_of_the_same_objects_the_first_is_kept() {
        let clone = |pack: &str| answer("clone", 0, &format!("pack/pack-{pack}.idx"));
        let index = hex(&index(7));
        let (one, two) = (clone("1a"), clone("2b"));
        let collected =
            format!("pack/pack-1a.idx {index}\naa {one}\npack/pack-2b.idx {index}\naa {two}\n");
        let read = StoredAnswers::collected(&collected).expect("collected");
        assert!(
            read.objects.contains_key("pack/pack-2b.idx"),
            "left unchecked"
        );
        let text = read.text();
        assert_eq!(text, format!("aa {one}\npack/pack-1a.idx {index}\n"));
        StoredAnswers::stored(&text).expect("a file that can be read again");
    }

    #[test]
    fn a_pack_counts_by_its_objects() {
        let with = |name: &str, object: u8| {
            let clone = answer("clone", 0, &format!("pack/pack-{name}.idx"));
            format!("aa {clone}\npack/pack-{name}.idx {}\n", hex(&index(object)))
        };
        let stored = with("1a", 7);
        assert_eq!(differences(&stored, &with("2b", 7)), Vec::<String>::new());
        assert_eq!(differences(&stored, &with("2b", 8)).len(), 1);
        let objects = packed_objects(&index(7)).expect("index");
        assert_eq!(objects.into_iter().collect::<Vec<_>>(), ["07".repeat(20)]);
        assert_eq!(packed_objects(b"no index"), None);
    }
}
