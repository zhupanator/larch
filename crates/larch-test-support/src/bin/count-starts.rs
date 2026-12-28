//! Counts the programs that a test run starts, on macOS. See
//! `docs/test-program-starts.md`.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
    process::{Command, ExitCode},
};

/// The recorder, built for each run: the shims must lie beside its library.
const RECORDER: &str = include_str!("../../starts/record.c");

/// Programs and test families with fewer starts share one row.
const ROW_OF_ITS_OWN: usize = 20;

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let result = match arguments
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["run", folder, "--", program, rest @ ..] => run(Path::new(folder), program, rest),
        ["summary", file] => summary(Path::new(file)).map(|()| ExitCode::SUCCESS),
        _ => {
            Err("usage: count-starts run <new folder> -- <command>...\n       count-starts summary <starts.tsv>".to_owned())
        }
    };
    result.unwrap_or_else(|why| {
        eprintln!("count-starts: {why}");
        ExitCode::from(2)
    })
}

/// Run the command with the recorder in every test, and print what was started.
fn run(folder: &Path, program: &str, arguments: &[&str]) -> Result<ExitCode, String> {
    if !cfg!(target_os = "macos") {
        return Err("only macOS has the library that records the starts".to_owned());
    }
    let failed = |error: std::io::Error| format!("{}: {error}", folder.display());
    fs::create_dir(folder).map_err(failed)?;
    let folder = &folder.canonicalize().map_err(failed)?;
    prepare(folder)?;
    let status = Command::new(program) // lint-subprocess-via-runner: ok a development tool runs the operator's command
        .args(arguments)
        .env("LARCH_COUNT_STARTS", folder)
        .status()
        .map_err(|error| format!("{program}: {error}"))?;
    summary(&folder.join("starts.tsv"))?;
    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Build the library and link the shim under the name of each program on `PATH`.
fn prepare(folder: &Path) -> Result<(), String> {
    let source = folder.join("record.c");
    fs::write(&source, RECORDER).map_err(|error| format!("record.c: {error}"))?;
    for (kind, name) in [("-dynamiclib", "record.dylib"), ("-DSHIM", "shim")] {
        let status = Command::new("cc") // lint-subprocess-via-runner: ok a development tool builds its recorder
            .args(["-O2", "-Wall", "-Wextra", "-Werror", kind, "-o"])
            .arg(folder.join(name))
            .arg(&source)
            .status()
            .map_err(|error| format!("cc: {error}"))?;
        if !status.success() {
            return Err(format!("cc could not build {name}"));
        }
    }
    let [shims, real] = ["bin", "real"].map(|name| folder.join(name));
    for directory in [&shims, &real] {
        fs::create_dir(directory).map_err(|error| format!("{}: {error}", directory.display()))?;
    }
    let path = env::var_os("PATH").ok_or("PATH is not set")?;
    let programs = env::split_paths(&path)
        // A run inside a counted run looks past the stand-ins of that one.
        .filter(|directory| !directory.with_file_name("record.dylib").exists())
        .filter_map(|directory| fs::read_dir(directory).ok())
        .flatten()
        .filter_map(Result::ok);
    let mut linked = BTreeSet::new();
    for program in programs {
        let name = program.file_name();
        // The first one on PATH is the one that a caller starts.
        if !is_program(&program.path()) || !linked.insert(name.clone()) {
            continue;
        }
        fs::hard_link(folder.join("shim"), shims.join(&name))
            .and_then(|()| std::os::unix::fs::symlink(program.path(), real.join(&name)))
            .map_err(|error| format!("{}: {error}", name.display()))?;
    }
    Ok(())
}

fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
}

/// Print the starts by who asked, by program and by family of tests.
fn summary(file: &Path) -> Result<(), String> {
    let recorded =
        fs::read_to_string(file).map_err(|error| format!("{}: {error}", file.display()))?;
    let mut kinds: [(&str, BTreeMap<String, usize>); 3] = [
        ("asked by", BTreeMap::new()),
        ("program", BTreeMap::new()),
        ("family", BTreeMap::new()),
    ];
    for line in recorded.lines() {
        let [by, test, program, _] = line.split('\t').collect::<Vec<_>>()[..] else {
            return Err(format!("not a record: {line}"));
        };
        for ((_, counts), key) in kinds.iter_mut().zip([
            asker(by).to_owned(),
            without_hash(program).to_owned(),
            family(test),
        ]) {
            *counts.entry(key).or_default() += 1;
        }
    }
    println!("total\tall\t{}", recorded.lines().count());
    for (kind, counts) in kinds {
        let mut rows: Vec<_> = counts.into_iter().collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let small = rows.partition_point(|(_, count)| *count >= ROW_OF_ITS_OWN);
        for (name, count) in &rows[..small] {
            println!("{kind}\t{name}\t{count}");
        }
        if small < rows.len() {
            let rest: usize = rows[small..].iter().map(|(_, count)| count).sum();
            println!("{kind}\t({} others)\t{rest}", rows.len() - small);
        }
    }
    Ok(())
}

/// Cargo ends the name of a test program with `-` and sixteen digits.
fn without_hash(program: &str) -> &str {
    match program.rsplit_once('-') {
        Some((name, hash)) if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) => {
            name
        }
        _ => program,
    }
}

/// The kind of the program that asked for a start.
fn asker(program: &str) -> &'static str {
    match program {
        "larch" => "larch",
        "sh" | "bash" | "zsh" | "dash" => "shells",
        name if name.starts_with("git") => "git",
        name if without_hash(name) != name => "tests",
        _ => "other programs",
    }
}

/// The first two modules of a test, without `tests`.
fn family(test: &str) -> String {
    let mut modules: Vec<&str> = test.split("::").collect();
    if modules.len() == 1 {
        return "(no test known)".to_owned();
    }
    modules.pop();
    modules.retain(|module| *module != "tests");
    modules.truncate(2);
    modules.join("::")
}
