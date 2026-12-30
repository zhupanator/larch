//! The two steps of the signing workflow that read and write the draft, against a
//! `gh` that answers from files.

use std::{fs, path::Path, process::Command};

use larch_test_support::write_program;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

const WORKFLOW: &str = include_str!("../../../.github/workflows/rust-release-assets.yaml");
const WAIT: &str = "Wait for the archive in the draft Release and download it";
const UPLOAD: &str = "Upload the manifest and checksums to the draft Release";
const ARCHIVE: &str = "larch-v1.2.3-aarch64-apple-darwin.tar.gz";

/// Each read of the release by its tag answers with the next `state.*` file, and the
/// last one stays. An empty one is a failed read. A read by the id then answers with
/// the assets of the same file.
const GH: &str = r#"#!/bin/bash
echo "$*" >> calls
case "$1 $2" in
  "api repos/o/r/releases/42") cat now ;;
  "release view"|"release upload")
    states=(state.*)
    cat "${states[0]}" > now
    [ "${#states[@]}" -eq 1 ] || rm "${states[0]}"
    [ -s now ] || exit 1
    [ "$2" = upload ] || cat now ;;
  "release download") printf archive > "incoming/$7" ;;
  *) exit 9 ;;
esac
"#;

struct Step {
    root: TempDir,
}

impl Step {
    fn new(states: &[Value]) -> Self {
        let root = TempDir::new().expect("directory");
        fs::create_dir(root.path().join("bin")).expect("bin");
        write_program(&root.path().join("bin/gh"), GH);
        write_program(&root.path().join("bin/sleep"), "#!/bin/bash\necho sleep >> calls\n");
        for (index, state) in states.iter().enumerate() {
            let text = if state.is_null() { String::new() } else { state.to_string() };
            fs::write(root.path().join(format!("state.{index:02}")), text).expect("state");
        }
        Self { root }
    }

    fn path(&self) -> &Path {
        self.root.path()
    }

    /// Run the step called `name`, with 9 reads in place of 200, and give its success
    /// and the calls it made.
    fn run(&self, name: &str, fragment: &Value) -> (bool, Vec<String>) {
        let step = WORKFLOW
            .split("\n      - name: ")
            .find(|step| step.starts_with(name))
            .expect("step");
        let script: Vec<_> = step
            .split_once("        run: |\n")
            .expect("script")
            .1
            .lines()
            .map_while(|line| line.strip_prefix("          "))
            .collect();
        let path = std::env::var_os("PATH").expect("PATH");
        let paths = std::iter::once(self.path().join("bin")).chain(std::env::split_paths(&path));
        let status = Command::new("bash")
            .args(["-c", &script.join("\n").replace("poll < 200;", "poll < 9;")])
            .current_dir(self.path())
            .env("PATH", std::env::join_paths(paths).expect("PATH"))
            .env("GITHUB_REPOSITORY", "o/r")
            .env("GITHUB_REF_NAME", "v1.2.3")
            .env("VERSION", "1.2.3")
            .env("RELEASE_ID", "42")
            .env("FRAGMENT", fragment.to_string())
            .status()
            .expect("run step");
        let calls = fs::read_to_string(self.path().join("calls")).unwrap_or_default();
        (status.success(), calls.lines().map(str::to_owned).collect())
    }
}

fn digest(content: &[u8]) -> String {
    larch_core::hex_lower(&Sha256::digest(content))
}

fn asset(id: u64, name: &str, content: &[u8]) -> Value {
    json!({"id": id, "name": name, "state": "uploaded", "digest": format!("sha256:{}", digest(content))})
}

fn draft(assets: &[Value]) -> Value {
    json!({"databaseId": 42, "isDraft": true, "isImmutable": false, "tagName": "v1.2.3", "assets": assets})
}

fn fragment() -> Value {
    json!({"asset": {"sha256": digest(b"archive")}})
}

#[test]
fn only_the_archive_with_the_dispatched_digest_is_downloaded() {
    let mut starting = asset(6, ARCHIVE, b"archive");
    starting["state"] = "starter".into();
    let step = Step::new(&[
        draft(&[]),
        Value::Null,
        draft(&[asset(5, ARCHIVE, b"earlier")]),
        draft(&[starting]),
        draft(&[asset(7, ARCHIVE, b"archive")]),
    ]);
    let (success, calls) = step.run(WAIT, &fragment());
    assert!(success);
    assert_eq!(calls.iter().filter(|call| *call == "sleep").count(), 4);
    assert_eq!(
        calls.last().expect("calls"),
        "release download v1.2.3 --repo o/r --pattern larch-v1.2.3-aarch64-apple-darwin.tar.gz --dir incoming"
    );
    let incoming = step.path().join("incoming");
    assert_eq!(fs::read(incoming.join(ARCHIVE)).expect("archive"), b"archive");
    let kept = fs::read(incoming.join("larch-v1.2.3-aarch64-apple-darwin.asset.json"));
    assert_eq!(kept.expect("fragment"), fragment().to_string().as_bytes());
}

#[test]
fn an_archive_that_never_comes_ends_the_wait() {
    let step = Step::new(&[draft(&[asset(5, ARCHIVE, b"earlier")])]);
    let (success, calls) = step.run(WAIT, &fragment());
    assert!(!success);
    assert_eq!(calls.iter().filter(|call| *call == "sleep").count(), 9);
    assert!(!step.path().join("incoming").exists());
}

#[test]
fn the_wait_ends_at_once_without_the_draft_or_a_digest() {
    let there = asset(7, ARCHIVE, b"archive");
    for (key, value) in [
        ("databaseId", json!(43)),
        ("isDraft", json!(false)),
        ("isImmutable", json!(true)),
        ("tagName", json!("v1.2.4")),
    ] {
        let mut state = draft(std::slice::from_ref(&there));
        state[key] = value;
        let (success, calls) = Step::new(&[state]).run(WAIT, &fragment());
        assert!(!success, "{key}");
        assert_eq!(calls.len(), 1, "{key}");
    }
    let step = Step::new(&[draft(&[there])]);
    let (success, calls) = step.run(WAIT, &json!({"asset": {"sha256": "."}}));
    assert!(!success);
    assert_eq!(calls, Vec::<String>::new());
}

#[test]
fn the_archive_of_another_attempt_is_never_written_over() {
    let manifest = asset(8, "larch-v1.2.3-manifest.json", b"manifest");
    let sums = asset(9, "larch-v1.2.3-SHA256SUMS", b"sums");
    let archive = asset(7, ARCHIVE, b"archive");
    let other = asset(10, ARCHIVE, b"later");
    let mut starter = asset(12, "unfinished", b"");
    starter["state"] = "starter".into();
    let run = |before: &[Value], after: &[Value]| {
        let step = Step::new(&[draft(before), draft(after)]);
        let dist = step.path().join("dist");
        fs::create_dir(&dist).expect("dist");
        fs::write(dist.join(ARCHIVE), "archive").expect("archive");
        fs::write(dist.join("larch-v1.2.3-manifest.json"), "manifest").expect("manifest");
        fs::write(dist.join("larch-v1.2.3-SHA256SUMS"), "sums").expect("sums");
        let (success, calls) = step.run(UPLOAD, &fragment());
        let written = calls.iter().filter(|call| call.starts_with("release upload"));
        (success, written.cloned().collect::<Vec<_>>())
    };
    let complete = [archive, manifest.clone(), sums.clone()];
    let written = "release upload v1.2.3 dist/larch-v1.2.3-manifest.json dist/larch-v1.2.3-SHA256SUMS --repo o/r --clobber";
    assert_eq!(run(&complete[..1], &complete), (true, vec![written.into()]));

    for before in [&[][..], &[other.clone(), manifest.clone(), sums.clone()]] {
        assert_eq!(run(before, &complete), (false, Vec::new()));
    }
    // What another writer changed meanwhile, or put there, fails the run.
    for after in [
        vec![other, manifest, sums],
        [&complete[..], &[asset(11, "foreign", b"")]].concat(),
        [&complete[..], &[starter]].concat(),
    ] {
        assert!(!run(&complete[..1], &after).0);
    }
}
