//! The pinned tools, in a directory named for their versions. The Makefile
//! passes it as `LARCH_VALIDATE_TOOLS` and puts its `bin` first on the PATH.

use std::fs;
use std::path::{Path, PathBuf};

use crate::host::{Host, Step};
use crate::pins::{RELEASES, REQUIREMENTS, Release};

pub fn directory() -> Result<PathBuf, String> {
    std::env::var_os("LARCH_VALIDATE_TOOLS")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| "LARCH_VALIDATE_TOOLS is not set; start this through `make`".to_owned())
}

/// Every pinned tool that is missing or has another version, by name.
pub fn missing(host: &dyn Host, tools: &Path, root: &Path) -> Result<Vec<String>, String> {
    let mut missing = Vec::new();
    for release in &RELEASES {
        if !has_version(host, tools, release) {
            missing.push(format!("{} {}", release.name, release.version));
        }
    }
    for requirement in requirements(root)? {
        let (name, version) = requirement
            .split_once("==")
            .ok_or_else(|| format!("{requirement} has no exact version"))?;
        // A library has no program; pip installed it with the others or not at all.
        if name != "pyyaml" && !tools.join("bin").join(name).exists() {
            missing.push(format!("{name} {version}"));
        }
    }
    Ok(missing)
}

pub fn refuse_missing(host: &dyn Host, tools: &Path, root: &Path) -> Result<(), String> {
    let missing = missing(host, tools, root)?;
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "missing pinned tools: {}. Run `make validate-tools` once.",
        missing.join(", ")
    ))
}

fn has_version(host: &dyn Host, tools: &Path, release: &Release) -> bool {
    let program = tools.join("bin").join(release.name);
    let mut step = Step::new(release.name, Path::new("/"), &[]);
    step.argv.push(program.display().to_string());
    step.argv.extend(
        release
            .version_arguments
            .iter()
            .map(|word| (*word).to_owned()),
    );
    host.capture(&step).is_ok_and(|(code, text)| {
        code == Some(0) && text.split_whitespace().any(|word| word == release.version)
    })
}

fn requirements(root: &Path) -> Result<Vec<String>, String> {
    let mut all = Vec::new();
    for file in REQUIREMENTS {
        let text =
            fs::read_to_string(root.join(file)).map_err(|error| format!("{file}: {error}"))?;
        all.extend(
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(ToOwned::to_owned),
        );
    }
    Ok(all)
}

/// Download what is missing, check it against its pin, and only then put it in
/// its place.
pub fn install(host: &dyn Host, tools: &Path, root: &Path) -> Result<(), String> {
    if std::env::consts::OS != "macos" || std::env::consts::ARCH != "aarch64" {
        return Err("the tools are pinned for macOS on Apple silicon only".to_owned());
    }
    let new = tools.join("new");
    if new.exists() {
        fs::remove_dir_all(&new).map_err(|error| error.to_string())?;
    }
    for directory in [&tools.join("bin"), &new] {
        fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    }
    let run = |name: &str, argv: &[&str]| -> Result<String, String> {
        match host.capture(&Step::new(name, &new, argv))? {
            (Some(0), text) => Ok(text),
            (_, text) => Err(format!("{name}: {} failed: {}", argv[0], text.trim())),
        }
    };
    for release in &RELEASES {
        if has_version(host, tools, release) {
            continue;
        }
        println!("installing {} {}", release.name, release.version);
        let archive = format!("{}.tar.gz", release.name);
        run(
            release.name,
            &[
                "curl",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--retry",
                "3",
                "--output",
                &archive,
                release.url,
            ],
        )?;
        let sum = run(release.name, &["shasum", "-a", "256", &archive])?;
        if sum.split_whitespace().next() != Some(release.sha256) {
            return Err(format!(
                "{}: the download has another checksum",
                release.name
            ));
        }
        run(release.name, &["tar", "-xzf", &archive, release.member])?;
        fs::rename(
            new.join(release.member),
            tools.join("bin").join(release.name),
        )
        .map_err(|error| format!("{}: {error}", release.name))?;
    }
    let python = tools.join("python");
    let (python, pip) = (
        python.display().to_string(),
        python.join("bin/pip").display().to_string(),
    );
    println!("installing {}", requirements(root)?.join(", "));
    run("python", &["python3", "-m", "venv", "--clear", &python])?;
    let mut install = vec![
        pip.as_str(),
        "install",
        "--quiet",
        "--disable-pip-version-check",
    ];
    let files: Vec<String> = REQUIREMENTS
        .iter()
        .map(|file| root.join(file).display().to_string())
        .collect();
    for file in &files {
        install.extend(["--requirement", file]);
    }
    run("pip", &install)?;
    for name in ["pre-commit", "lintlang"] {
        let link = tools.join("bin").join(name);
        if link.symlink_metadata().is_ok() {
            fs::remove_file(&link).map_err(|error| error.to_string())?;
        }
        std::os::unix::fs::symlink(tools.join("python/bin").join(name), &link)
            .map_err(|error| error.to_string())?;
    }
    fs::remove_dir_all(&new).map_err(|error| error.to_string())?;
    refuse_missing(host, tools, root)
}
