//! Writes the prepared git repositories of `test_data/git/` with the installed
//! `git`, or compares them with new ones. See `docs/rust-testing.md`.

use std::{env, fs, path::Path, process::ExitCode};

use larch_test_support::StoredGit;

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
        _ => {
            eprintln!("usage: store-git write|check");
            return ExitCode::from(2);
        }
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_data/git");
    let mut differs = false;
    for scenario in StoredGit::ALL {
        let (archive, manifest) = match scenario.generate() {
            Ok(generated) => generated,
            Err(error) => {
                eprintln!("{}: {error}", scenario.name());
                return ExitCode::FAILURE;
            }
        };
        let folder = root.join(scenario.name());
        for (file, new) in [
            ("repository.tar", archive.as_slice()),
            ("manifest.txt", manifest.as_bytes()),
        ] {
            let path = folder.join(file);
            if fs::read(&path).is_ok_and(|stored| stored == new) {
                continue;
            }
            println!("test_data/git/{}/{file} differs", scenario.name());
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
