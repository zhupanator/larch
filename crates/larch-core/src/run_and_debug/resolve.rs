//! Which skill `/run-and-debug`'s first argument loads.
//!
//! Measured with Claude Code 2.1.358 (#9914): a personal skill or command of
//! the same name loads instead of the project's, a skill answers to its
//! folder's name and to its frontmatter `name:`, and the session's list shows
//! a name once, without its source. So a tracked file with the name proves
//! nothing until no other place holds that name.

use std::{
    fs,
    path::{Path, PathBuf},
};

/// Skills the debugger never runs, under any name.
const REFUSED: [&str; 2] = ["run-and-debug", "upgrade-larch"];

/// Where skills load from.
pub struct Places<'a> {
    /// The installed larch.
    pub plugin: &'a Path,
    /// The checkout's `.claude` directories the session loads.
    pub project: Vec<PathBuf>,
    /// The checkout, links resolved.
    pub root: &'a Path,
    /// Personal and managed `.claude` directories.
    pub personal: Vec<PathBuf>,
}

/// The skill a name loads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    /// The name to give the Skill tool.
    pub skill: String,
    pub file: PathBuf,
    /// Whether it is a shipped larch skill.
    pub larch: bool,
    /// Only the operator can start it.
    pub operator_only: bool,
    /// It takes the shared lifecycle's parent context.
    pub lifecycle: bool,
}

/// The value of `key` in a skill's frontmatter.
fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.strip_prefix("---\n")?
        .lines()
        .take_while(|line| *line != "---")
        .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
        .map(|value| value.trim().trim_matches(['"', '\'']))
}

/// The files under `claude` that answer to `name`: a skill by its folder or
/// its `name:`, and a command by its file.
fn answering(claude: &Path, name: &str) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    let skills = claude.join("skills");
    let entries = match fs::read_dir(&skills) {
        Ok(entries) => entries.collect::<Result<Vec<_>, _>>(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
    .map_err(|error| format!("{}: {error}", skills.display()))?;
    for entry in entries {
        let file = entry.path().join("SKILL.md");
        if !file.is_file() {
            continue;
        }
        let text =
            fs::read_to_string(&file).map_err(|error| format!("{}: {error}", file.display()))?;
        if entry.file_name() == name || field(&text, "name") == Some(name) {
            found.push(file);
        }
    }
    let command = claude.join("commands").join(format!("{name}.md"));
    if command.is_file() {
        found.push(command);
    }
    found.sort();
    Ok(found)
}

/// Resolve `given`, the debugger's first argument, `/` or not.
///
/// # Errors
/// Refuses the debugger, `/upgrade-larch`, another plugin's skill, a personal
/// one, a name more than one place holds, and a file `tracked` denies.
pub fn resolve(
    given: &str,
    places: &Places<'_>,
    tracked: impl Fn(&Path) -> Result<bool, String>,
) -> Result<Target, String> {
    let asked = given.strip_prefix('/').unwrap_or(given);
    let (larch, name) = match asked.split_once(':') {
        Some(("larch", name)) => (true, name),
        Some(_) => return Err(format!("`{asked}` is another plugin's skill")),
        None => (false, asked),
    };
    if name.is_empty()
        || !name
            .chars()
            .all(|letter| letter.is_ascii_alphanumeric() || "-_".contains(letter))
    {
        return Err(format!("`{asked}` is no skill's name"));
    }
    let refused = |name: &str| REFUSED.contains(&name);
    let shipped = places.plugin.join("skills").join(name).join("SKILL.md");
    let shipped = shipped.is_file().then_some(shipped);
    let mut project = Vec::new();
    if !larch {
        let mut personal = Vec::new();
        for claude in &places.personal {
            personal.extend(answering(claude, name)?);
        }
        for claude in &places.project {
            project.extend(answering(claude, name)?);
        }
        if let Some(file) = personal.first() {
            return Err(if project.is_empty() && shipped.is_none() {
                format!(
                    "`{name}` is a personal or managed skill: {}",
                    file.display()
                )
            } else {
                format!(
                    "`{name}` is ambiguous: {} loads in its place; rename or remove it, or name a shipped skill `larch:{name}`",
                    file.display()
                )
            });
        }
    }
    let file = match (project.as_slice(), shipped) {
        ([], Some(file)) => {
            if refused(name) {
                return Err(format!("`{name}` is not run by the debugger"));
            }
            return read(format!("larch:{name}"), file, true);
        }
        ([], None) => {
            return Err(format!(
                "no shipped larch skill and no skill of this checkout is named `{name}`"
            ));
        }
        ([file], None) => file.clone(),
        ([file, ..], _) => {
            return Err(format!(
                "`{name}` is ambiguous: {} is not the only skill of that name; rename one, or name a shipped skill `larch:{name}`",
                file.display()
            ));
        }
    };
    let real = file
        .canonicalize()
        .map_err(|error| format!("{}: {error}", file.display()))?;
    let inside = real
        .strip_prefix(places.root)
        .map_err(|_| format!("{} leads out of this checkout", file.display()))?;
    if !file.ends_with("SKILL.md") || !tracked(inside)? {
        return Err(format!(
            "{} is no tracked skill of this checkout",
            file.display()
        ));
    }
    let target = read(name.to_owned(), file, false)?;
    let text = fs::read_to_string(&real).map_err(|error| error.to_string())?;
    let folder = real.parent().and_then(Path::file_name);
    if refused(name)
        || field(&text, "name").is_some_and(refused)
        || folder.is_some_and(|folder| folder.to_str().is_some_and(refused))
    {
        return Err(format!("`{name}` is not run by the debugger"));
    }
    Ok(target)
}

fn read(skill: String, file: PathBuf, larch: bool) -> Result<Target, String> {
    let text = fs::read_to_string(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    Ok(Target {
        skill,
        larch,
        operator_only: field(&text, "disable-model-invocation") == Some("true"),
        lifecycle: text.contains("\n# larch-run-lifecycle: shared-v1 skill="),
        file,
    })
}

#[cfg(test)]
mod tests {
    use super::{Places, resolve};
    use std::{fs, path::Path};

    fn skill(claude: &Path, folder: &str, front: &str) {
        let dir = claude.join("skills").join(folder);
        fs::create_dir_all(&dir).expect("dir");
        fs::write(dir.join("SKILL.md"), format!("---\n{front}\n---\nbody\n")).expect("skill");
    }

    #[test]
    fn each_kind_of_name_is_run_or_refused() {
        let dir = tempfile::tempdir().expect("dir");
        let base = dir.path().canonicalize().expect("base");
        let (plugin, root, home) = (base.join("larch"), base.join("repo"), base.join("home"));
        let claude = root.join(".claude");
        for name in ["implement", "run-and-debug", "upgrade-larch", "both"] {
            skill(
                &plugin,
                name,
                &format!("# larch-run-lifecycle: shared-v1 skill={name}\nname: {name}"),
            );
        }
        skill(
            &claude,
            "deploy",
            "name: deploy\ndisable-model-invocation: true",
        );
        skill(&claude, "both", "name: both");
        skill(&claude, "shadowed", "name: shadowed");
        skill(&claude, "loose", "name: loose");
        skill(&claude, "handy", "name: upgrade-larch");
        skill(&home, "mine", "name: mine");
        skill(&home, "other-folder", "name: shadowed");
        let places = Places {
            plugin: &plugin,
            project: vec![claude],
            root: &root,
            personal: vec![home],
        };
        let find = |name: &str| {
            resolve(name, &places, |file| {
                Ok(!file.to_string_lossy().contains("loose"))
            })
        };

        let larch = find("/larch:implement").expect("larch");
        assert!(larch.larch && larch.lifecycle && !larch.operator_only);
        assert_eq!(find("implement").expect("bare").skill, "larch:implement");
        let project = find("/deploy").expect("project");
        assert_eq!(project.skill, "deploy");
        assert!(project.operator_only && !project.larch && !project.lifecycle);
        for (name, why) in [
            ("/both", "ambiguous"),
            ("/shadowed", "loads in its place"),
            ("/mine", "personal or managed"),
            ("/other:thing", "another plugin's"),
            ("/loose", "no tracked skill"),
            ("/absent", "no shipped larch skill"),
            ("/handy", "not run by the debugger"),
            ("/larch:run-and-debug", "not run by the debugger"),
            ("/upgrade-larch", "ambiguous"),
            ("/larch:upgrade-larch", "not run by the debugger"),
            ("/../x", "no skill's name"),
        ] {
            let refusal = find(name).expect_err(name);
            assert!(refusal.contains(why), "{name}: {refusal}");
        }
    }
}
