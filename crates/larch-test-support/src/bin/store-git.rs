//! Writes the prepared git repositories of `test_data/git/` with the installed
//! `git`, or compares them with new ones, and does the same with the answers
//! of `git` that the whole runs collected. See `docs/rust-testing.md`.

use std::{env, fs, path::Path, process::ExitCode};

use larch_test_support::{StoredAnswers, StoredGit, archive_differences};

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let check = match arguments
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["write"] => false,
        ["check"] => true,
        ["whole-run", action @ ("write" | "check"), collected] => {
            return whole_run(*action == "check", Path::new(collected)).unwrap_or_else(|why| {
                eprintln!("{why}");
                ExitCode::FAILURE
            });
        }
        _ => {
            eprintln!(
                "usage: store-git write|check\n       store-git whole-run write|check <collected answers>"
            );
            return ExitCode::from(2);
        }
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_data/git");
    let mut differs = false;
    for scenario in StoredGit::ALL {
        let generated = match scenario.generate() {
            Ok(generated) => generated,
            Err(error) => {
                eprintln!("{}: {error}", scenario.name());
                return ExitCode::FAILURE;
            }
        };
        let folder = root.join(scenario.name());
        for (file, new) in &generated {
            let path = folder.join(file);
            let stored = fs::read(&path).unwrap_or_default();
            if stored == *new {
                continue;
            }
            println!("test_data/git/{}/{file} differs", scenario.name());
            if *file == "repository.tar" {
                // An unreadable stored archive has no entries to compare.
                for line in archive_differences(&stored, new).unwrap_or_default() {
                    println!("  {line}");
                }
            }
            differs = true;
            if !check
                && let Err(error) = fs::create_dir_all(&folder).and_then(|()| fs::write(&path, new))
            {
                eprintln!("{}: {error}", path.display());
                return ExitCode::FAILURE;
            }
        }
    }
    if check && differs {
        eprintln!("run `make store-git`, and read what changed in the manifests");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Store the `collected` answers of the whole runs, or compare them.
fn whole_run(check: bool, collected: &Path) -> Result<ExitCode, String> {
    const PATH: &str = "test_data/git/whole-run.txt";
    let read = |path: &Path| {
        fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
    };
    let whole = |answers: StoredAnswers| {
        // Beside the collected answers, whose folder the caller chose.
        let beside = collected.parent().filter(|folder| folder.is_dir());
        let folder = tempfile::tempdir_in(beside.unwrap_or_else(|| Path::new(".")))
            .map_err(|error| error.to_string())?;
        answers.verify_packs(folder.path()).map(|()| answers)
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(PATH);
    let new = StoredAnswers::collected(&read(collected)?).and_then(whole)?;
    if !check {
        let text = new.text();
        StoredAnswers::stored(&text)?;
        fs::write(&path, text).map_err(|error| format!("{PATH}: {error}"))?;
        return Ok(ExitCode::SUCCESS);
    }
    let again = "run `make store-whole-run-git`";
    let lines = StoredAnswers::stored(&read(&path)?)
        .and_then(whole)
        .map_err(|why| format!("{PATH}: {why}\n{again}"))?
        .differences(&new);
    for line in &lines {
        println!("{line}");
    }
    if lines.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }
    Err(format!("{PATH} differs: {again}"))
}
