//! `init`, `config` and what `clone` shares with them: a new repository with
//! few files.

use std::{fmt::Write as _, fs, path::Path};

use git2::{Config, ConfigLevel};

use super::{Answer, Call, failed, parse, said, unsupported};

/// Lay out a new repository as `git init` does, without its samples: hooks,
/// a description and an empty list of excludes. Each file costs time.
///
/// `more` follows the settings that every repository has.
pub fn lay_out(git_directory: &Path, bare: bool, branch: &str, more: &str) -> Result<(), String> {
    if git_directory.join("HEAD").exists() {
        unsupported("init of an existing repository");
    }
    for folder in ["objects/pack", "refs/heads", "refs/tags", "info"] {
        fs::create_dir_all(git_directory.join(folder)).map_err(failed)?;
    }
    fs::write(
        git_directory.join("HEAD"),
        format!("ref: refs/heads/{branch}\n"),
    )
    .map_err(failed)?;
    let mut config =
        format!("[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = {bare}\n");
    if !bare {
        config.push_str("\tlogallrefupdates = true\n");
    }
    // As `git` finds it out: whether another spelling is the same file.
    if git_directory.join("hEaD").exists() {
        config.push_str("\tignorecase = true\n");
    }
    if cfg!(target_os = "macos") {
        config.push_str("\tprecomposeunicode = true\n");
    }
    let _ = write!(config, "{more}");
    fs::write(git_directory.join("config"), config).map_err(failed)
}

/// `value` as a config file holds it.
pub fn quoted(value: &str) -> String {
    if value.contains(['"', '\\', '#', ';']) || value.trim() != value {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value.to_owned()
    }
}

/// Drop the sections without a setting, which libgit2 leaves and `git` doesn't.
pub fn drop_empty_sections(config: &Path) -> Result<(), String> {
    let text = fs::read_to_string(config).map_err(failed)?;
    let mut lines = text.lines().peekable();
    let mut kept = String::new();
    while let Some(line) = lines.next() {
        let empty = lines.peek().is_none_or(|next| next.starts_with('['));
        if !(line.starts_with('[') && empty) {
            let _ = writeln!(kept, "{line}");
        }
    }
    fs::write(config, kept).map_err(failed)
}

impl Call<'_> {
    pub fn init(&self, rest: &[&str]) -> Answer {
        let parsed = parse("init", rest, &["-q", "--bare"], &["-b"]);
        let directory = match parsed.all()[..] {
            [] => self.directory.clone(),
            [directory] => self.directory.join(directory),
            _ => unsupported("init of several folders"),
        };
        let bare = parsed.has("--bare");
        let git_directory = if bare {
            directory
        } else {
            directory.join(".git")
        };
        let branch = parsed
            .value("-b")
            .or_else(|| self.setting("init.defaultbranch"))
            .unwrap_or("main");
        lay_out(&git_directory, bare, branch, "")?;
        Ok(String::new())
    }

    pub fn config(&self, rest: &[&str]) -> Answer {
        let parsed = parse("config", rest, &["--local", "--unset", "--get"], &[]);
        // The file alone, since a command here never reads another.
        let file = self.open_unchecked()?.commondir().join("config");
        let mut config = Config::new().map_err(said)?;
        config
            .add_file(&file, ConfigLevel::Local, false)
            .map_err(said)?;
        match parsed.all()[..] {
            [key] if parsed.has("--unset") => {
                config.remove(key).map_err(said)?;
                drop_empty_sections(&file)?;
                Ok(String::new())
            }
            [key] => config.get_string(key).map_err(said),
            [key, value] if !parsed.has("--unset") && !parsed.has("--get") => {
                config.set_str(key, value).map_err(said)?;
                Ok(String::new())
            }
            _ => unsupported("config with these arguments"),
        }
    }
}
