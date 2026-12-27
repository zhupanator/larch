//! Which skill `/run-and-debug`'s first argument loads.
//!
//! Measured with Claude Code 2.1.358 (#9914): a personal skill or command of
//! the same name loads instead of the project's, a skill answers to its
//! folder's name and to its frontmatter `name:`, and the session's list shows
//! a name once, without its source. So a tracked file with the name proves
//! nothing until no other place holds that name.

use std::{
    fs,
    path::{Component, Path, PathBuf},
};
use yaml_rust2::{Yaml, YamlLoader};

/// Skills the debugger never runs, under any name.
const REFUSED: [&str; 2] = ["run-and-debug", "upgrade-larch"];
/// The frontmatter line that declares the shared lifecycle, before the
/// skill's name.
const LIFECYCLE: &str = "# larch-run-lifecycle: shared-v1 skill=";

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

/// What a skill's frontmatter says.
#[derive(Default)]
struct Front {
    name: Option<String>,
    operator_only: bool,
    /// The skill its lifecycle marker names, a comment to YAML.
    lifecycle: Option<String>,
}

/// Read the frontmatter of the skill `file`, as YAML.
///
/// # Errors
/// Refuses one that can't be read, whose skill may answer to any name.
fn front(file: &Path) -> Result<Front, String> {
    let text = fs::read_to_string(file).map_err(|error| format!("{}: {error}", file.display()))?;
    parsed(&text).map_err(|why| {
        format!(
            "the frontmatter of {} can't be read, so what it loads as is uncertain: {why}",
            file.display()
        )
    })
}

fn parsed(text: &str) -> Result<Front, String> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Ok(Front::default());
    }
    let lines: Vec<&str> = lines.map(str::trim_end).collect();
    let end = lines
        .iter()
        .position(|line| *line == "---")
        .ok_or("it has no closing `---`")?;
    let lines = &lines[..end];
    let documents =
        YamlLoader::load_from_str(&lines.join("\n")).map_err(|error| error.to_string())?;
    let fields = match documents.as_slice() {
        [] | [Yaml::Null] => None,
        [Yaml::Hash(fields)] => Some(fields),
        _ => return Err("it is no list of fields".to_owned()),
    };
    let field = |key: &str| fields?.get(&Yaml::String(key.to_owned()));
    Ok(Front {
        name: match field("name") {
            None | Some(Yaml::Null) => None,
            Some(Yaml::String(name)) => Some(name.clone()),
            Some(_) => return Err("its `name` is no text".to_owned()),
        },
        operator_only: match field("disable-model-invocation") {
            None | Some(Yaml::Null | Yaml::Boolean(false)) => false,
            Some(Yaml::Boolean(true)) => true,
            Some(Yaml::String(text)) if text == "true" => true,
            Some(Yaml::String(text)) if text == "false" => false,
            Some(_) => {
                return Err("its `disable-model-invocation` is neither true nor false".to_owned());
            }
        },
        lifecycle: lines
            .iter()
            .find_map(|line| line.strip_prefix(LIFECYCLE))
            .map(str::to_owned),
    })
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
        let front = front(&file)?;
        if entry.file_name() == name || front.name.as_deref() == Some(name) {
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
    let inside = |file: &Path| {
        file.strip_prefix(places.root)
            .map(Path::to_path_buf)
            .map_err(|_| format!("{} leads out of this checkout", file.display()))
    };
    let (found, loaded) = (inside(&file)?, inside(&real)?);
    // A link is tracked by its own path, and what it loads by another.
    if !file.ends_with("SKILL.md")
        || !among_skills(&loaded)
        || !tracked(&found)?
        || !tracked(&loaded)?
    {
        return Err(format!(
            "{} is no tracked skill of this checkout",
            file.display()
        ));
    }
    let own = front(&file)?.name;
    let folder = real.parent().and_then(Path::file_name);
    if refused(name)
        || own.as_deref().is_some_and(refused)
        || folder.is_some_and(|folder| folder.to_str().is_some_and(refused))
    {
        return Err(format!("`{name}` is not run by the debugger"));
    }
    read(name.to_owned(), file, false)
}

/// Whether `file` is below a `.claude/skills` directory.
fn among_skills(file: &Path) -> bool {
    let folders: Vec<_> = file.components().map(Component::as_os_str).collect();
    folders
        .windows(2)
        .any(|pair| pair[0] == ".claude" && pair[1] == "skills")
}

fn read(skill: String, file: PathBuf, larch: bool) -> Result<Target, String> {
    let front = front(&file)?;
    let folder = file.parent().and_then(Path::file_name);
    Ok(Target {
        skill,
        larch,
        operator_only: front.operator_only,
        lifecycle: front.lifecycle.is_some_and(|declared| {
            front.name.as_ref() == Some(&declared)
                || folder.is_some_and(|folder| folder == declared.as_str())
        }),
        file,
    })
}

#[cfg(test)]
mod tests {
    use super::{Places, Target, parsed, resolve};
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

    /// `/deploy` of a checkout whose own `deploy` is `text`, with the personal
    /// skill `other` beside it. Every file is tracked but those of `loose`.
    fn deploy(text: &str, personal: Option<&str>) -> Result<Target, String> {
        let dir = tempfile::tempdir().expect("dir");
        let base = dir.path().canonicalize().expect("base");
        let (root, home) = (base.join("repo"), base.join("home"));
        for (claude, folder, text) in [
            (root.join(".claude"), "deploy", Some(text)),
            (home.clone(), "other", personal),
        ] {
            let dir = claude.join("skills").join(folder);
            fs::create_dir_all(&dir).expect("dir");
            if let Some(text) = text {
                fs::write(dir.join("SKILL.md"), text).expect("skill");
            }
        }
        let places = Places {
            plugin: &base,
            project: vec![root.join(".claude")],
            root: &root,
            personal: vec![home],
        };
        resolve("/deploy", &places, |_| Ok(true))
    }

    #[test]
    fn frontmatter_is_read_as_yaml() {
        const PLAIN: &str = "---\nname: deploy\n---\n";
        for name in [
            "name: deploy # local",
            "name: \"deploy\" # local",
            "'name': 'deploy'",
            "name:\n  deploy",
            "name: \"de\\x70loy\"",
        ] {
            for text in [
                format!("---\n{name}\n---\nbody\n"),
                format!("\u{feff}---\r\n{name}\r\n---\r\nbody\r\n"),
            ] {
                let refusal = deploy(PLAIN, Some(&text)).expect_err(&text);
                assert!(refusal.contains("loads in its place"), "{text}: {refusal}");
            }
        }
        for (value, only) in [
            ("true # operator only", true),
            ("\"true\"", true),
            ("True\r", true),
            ("false # anyone", false),
            ("", false),
        ] {
            let text = format!("---\ndisable-model-invocation: {value}\n---\n");
            let target = deploy(&text, None).expect(&text);
            assert_eq!(target.operator_only, only, "{text}");
        }
        // One that can't be read may answer to any name, or be the operator's.
        for text in [
            "---\nname: [deploy\n---\n",
            "---\nname: other\nname: deploy\n---\n",
            "---\nname: other\n",
            "---\nname: [deploy]\n---\n",
            "---\ndeploy\n---\n",
            "---\ndisable-model-invocation: maybe\n---\n",
        ] {
            for given in [deploy(PLAIN, Some(text)), deploy(text, None)] {
                let refusal = given.expect_err(text);
                assert!(refusal.contains("can't be read"), "{text}: {refusal}");
            }
        }
        assert!(deploy(PLAIN, Some("no frontmatter\n---\nname: deploy\n")).is_ok());
    }

    #[test]
    fn only_a_skills_own_frontmatter_line_declares_the_lifecycle() {
        let marker = "# larch-run-lifecycle: shared-v1 skill=";
        for (text, declared) in [
            (format!("---\n{marker}deploy\nname: deploy\n---\n"), true),
            (format!("---\r\n{marker}deploy\r\n---\r\n"), true),
            (format!("---\n{marker}other\nname: deploy\n---\n"), false),
            (
                format!("---\nname: deploy\n---\n```yaml\n---\n{marker}deploy\n---\n```\n"),
                false,
            ),
            (
                format!("---\ndescription: |\n  {marker}deploy\n---\n"),
                false,
            ),
        ] {
            let target = deploy(&text, None).expect(&text);
            assert_eq!(target.lifecycle, declared, "{text}");
        }
    }

    #[test]
    fn larchs_own_skills_can_all_be_read() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut read = 0;
        for skills in ["skills", ".claude/skills"] {
            for entry in fs::read_dir(root.join(skills)).expect("skills") {
                let file = entry.expect("entry").path().join("SKILL.md");
                if let Ok(text) = fs::read_to_string(&file) {
                    let front =
                        parsed(&text).unwrap_or_else(|why| panic!("{}: {why}", file.display()));
                    assert!(front.name.is_some(), "{}", file.display());
                    read += 1;
                }
            }
        }
        assert!(read > 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_must_be_tracked_and_stay_among_the_skills() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path().canonicalize().expect("root");
        let claude = root.join(".claude");
        skill(&claude, "real", "name: real");
        fs::create_dir_all(root.join("examples")).expect("dir");
        fs::write(root.join("examples/deploy.md"), "body\n").expect("file");
        for (folder, to) in [
            ("loose", "../../../examples/deploy.md"),
            ("outside", "../../../examples/deploy.md"),
            ("loose-inside", "../real/SKILL.md"),
            ("inside", "../real/SKILL.md"),
        ] {
            let dir = claude.join("skills").join(folder);
            fs::create_dir_all(&dir).expect("dir");
            std::os::unix::fs::symlink(to, dir.join("SKILL.md")).expect("link");
        }
        let places = Places {
            plugin: &root.join("no-plugin"),
            project: vec![claude],
            root: &root,
            personal: vec![],
        };
        for (name, runs) in [
            ("loose", false),
            ("outside", false),
            ("loose-inside", false),
            ("inside", true),
            ("real", false),
        ] {
            let found = resolve(name, &places, |file| {
                assert!(file.is_relative(), "{}", file.display());
                Ok(!file.to_string_lossy().contains("loose"))
            });
            assert_eq!(found.is_ok(), runs, "{name}: {found:?}");
        }
    }
}
