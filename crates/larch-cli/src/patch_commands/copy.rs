//! What a patched copy is on disk, and the proof that it is unchanged.
//!
//! `<patches>/<id>/runtime` is the plugin root: the projected files,
//! `bin/larch` and `patch.json`. `<patches>/<id>/receipt` lies beside it.
//! `scripts/larch.sh` compares that receipt before each call and reads no
//! JSON, so its format is fixed there and in [`receipt`].

use crate::{implement_epic_commands::bindings, release_assets::sha256_bytes};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

pub const RUNTIME: &str = "runtime";
pub const RECEIPT: &str = "receipt";
pub const MANIFEST: &str = "patch.json";
pub const EXECUTABLE: &str = "bin/larch";
const SCHEMA: u32 = 1;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Base {
    pub version: String,
    /// The release's tagged projection commit, which the local commits follow.
    pub projection: String,
    /// The projection's first parent: the release commit on `main`.
    pub source: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Fix {
    /// The merged commit on larch's default branch.
    pub merged: String,
    /// The local commits that adapt it, oldest first.
    pub commits: Vec<String>,
    /// What to run on a later release before leaving the copy.
    pub regression_test: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeFile {
    pub mode: u32,
    pub sha256: String,
}

/// How a projected file differs from the base release's.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    /// The session can read the new text itself.
    Read,
    /// Claude Code loads it only at a start: a hook, an agent, the plugin
    /// manifest, a new or removed skill, or a skill's frontmatter.
    Restart,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    /// Derived from every other field.
    pub id: String,
    pub base: Base,
    /// The local commit the executable and the files were made from.
    pub source: String,
    pub fixes: Vec<Fix>,
    pub target: String,
    /// Every file of the copy but this manifest.
    pub files: BTreeMap<String, RuntimeFile>,
    pub changed: BTreeMap<String, Change>,
}

impl Manifest {
    pub fn new(
        base: Base,
        source: String,
        adapted: Vec<Fix>,
        target: String,
        files: BTreeMap<String, RuntimeFile>,
        changed: BTreeMap<String, Change>,
    ) -> Result<Self, String> {
        let mut manifest = Self {
            schema_version: SCHEMA,
            id: String::new(),
            base,
            source,
            fixes: adapted,
            target,
            files,
            changed,
        };
        manifest.id = manifest.derived_id()?;
        Ok(manifest)
    }

    fn derived_id(&self) -> Result<String, String> {
        let mut unnamed = self.clone();
        unnamed.id = String::new();
        let bytes = serde_json::to_vec(&unnamed).map_err(|error| error.to_string())?;
        Ok(format!("patch-{}", &sha256_bytes(&bytes)[..16]))
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let mut bytes = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

/// The verified copy at `folder`.
#[derive(Debug)]
pub struct Copy {
    pub folder: PathBuf,
    pub manifest: Manifest,
}

/// Where this machine keeps its patched copies.
pub fn patches_dir() -> Result<PathBuf, String> {
    Ok(bindings::larch_state_dir()?.join("patches"))
}

/// The receipt of a copy at `folder`, byte for byte.
pub fn receipt(folder: &Path, manifest: &str, executable: &str) -> Result<String, String> {
    let folder = folder
        .to_str()
        .filter(|path| !path.contains(['\n', '\r']))
        .ok_or("the patches directory has no plain UTF-8 path")?;
    Ok(format!(
        "larch-patch-receipt 1\nroot {folder}\n{manifest}  {MANIFEST}\n{executable}  {EXECUTABLE}\n"
    ))
}

/// Every file below `root` with its mode and digest, and every directory.
/// Anything that is neither is refused.
pub fn inventory(root: &Path) -> Result<(BTreeMap<String, RuntimeFile>, BTreeSet<String>), String> {
    let mut files = BTreeMap::new();
    let mut directories = BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = fs::read_dir(&directory)
            .map_err(|error| format!("{}: {error}", directory.display()))?;
        for entry in entries {
            let path = entry.map_err(|error| error.to_string())?.path();
            let name = path
                .strip_prefix(root)
                .ok()
                .and_then(Path::to_str)
                .ok_or_else(|| format!("{}: its name is not UTF-8", path.display()))?
                .to_owned();
            let failed = |error: std::io::Error| format!("{name}: {error}");
            let metadata = fs::symlink_metadata(&path).map_err(failed)?;
            if metadata.is_dir() {
                directories.insert(name);
                pending.push(path);
            } else if metadata.is_file() && metadata.nlink() == 1 {
                let file = RuntimeFile {
                    mode: metadata.mode() & 0o7777,
                    sha256: sha256_bytes(&fs::read(&path).map_err(failed)?),
                };
                files.insert(name, file);
            } else {
                return Err(format!("{name} is a link or no plain file"));
            }
        }
    }
    Ok((files, directories))
}

/// Whether the manifest at `folder`, which proves nothing, says that the copy
/// was made from `base` and `source`.
pub fn claims(folder: &Path, base: &Base, source: &str) -> bool {
    let path = folder.join(MANIFEST);
    fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file())
        && fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Manifest>(&bytes).ok())
            .is_some_and(|manifest| manifest.base == *base && manifest.source == source)
}

/// Prove that the copy at `actual` is complete, unchanged and meant for
/// `folder`, which is the same place once it is published.
pub fn verify(actual: &Path, folder: &Path) -> Result<Copy, String> {
    let manifest_path = actual.join(MANIFEST);
    let plain = |path: &Path| {
        fs::symlink_metadata(path)
            .ok()
            .filter(|metadata| metadata.is_file() && metadata.nlink() == 1)
            .ok_or_else(|| format!("{} is missing or no plain file", path.display()))
    };
    plain(&manifest_path)?;
    let bytes = fs::read(&manifest_path).map_err(|error| format!("{MANIFEST}: {error}"))?;
    let manifest: Manifest =
        serde_json::from_slice(&bytes).map_err(|error| format!("{MANIFEST}: {error}"))?;
    if manifest.schema_version != SCHEMA || manifest.id != manifest.derived_id()? {
        return Err(format!("{MANIFEST} does not match its own identifier"));
    }
    let named = folder.parent().and_then(Path::file_name);
    if named != Some(manifest.id.as_ref()) {
        return Err(format!("{MANIFEST} belongs to the copy {}", manifest.id));
    }
    let executable = manifest
        .files
        .get(EXECUTABLE)
        .ok_or_else(|| format!("{MANIFEST} names no {EXECUTABLE}"))?;
    let receipt_path = actual.with_file_name(RECEIPT);
    if plain(&receipt_path)?.mode() & 0o777 != 0o600
        || fs::read(&receipt_path).map_err(|error| format!("{RECEIPT}: {error}"))?
            != receipt(folder, &sha256_bytes(&bytes), &executable.sha256)?.into_bytes()
    {
        return Err(format!("its {RECEIPT} is not the one of this copy"));
    }
    let (mut files, directories) = inventory(actual)?;
    files.remove(MANIFEST);
    for (name, wanted) in &manifest.files {
        match files.remove(name) {
            None => return Err(format!("{name} is missing")),
            Some(found) if found != *wanted => return Err(format!("{name} has changed")),
            Some(_) => {}
        }
    }
    if let Some(extra) = files.keys().next() {
        return Err(format!("{extra} is no file of this copy"));
    }
    if let Some(extra) = directories.iter().find(|name| {
        !manifest
            .files
            .keys()
            .any(|file| Path::new(file).starts_with(name))
    }) {
        return Err(format!("{extra} is no directory of this copy"));
    }
    Ok(Copy {
        folder: folder.to_path_buf(),
        manifest,
    })
}
