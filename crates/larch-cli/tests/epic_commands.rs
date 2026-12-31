//! End-to-end coverage for `/epic` command discovery.

use std::process::{Command, Output};

const EPIC_VERBS: [(&str, &str); 8] = [
    ("prepare", "Usage: epic prepare "),
    ("persist-proposal", "Usage: epic persist-proposal "),
    ("mark-in-flight", "Usage: epic mark-in-flight "),
    ("record-resolved", "Usage: epic record-resolved "),
    (
        "reconcile-in-flight",
        "Usage: epic reconcile-in-flight ",
    ),
    ("mutate", "Usage: epic mutate "),
    ("verify", "Usage: epic verify "),
    ("verify-completion", "Usage: epic verify-completion "),
];

fn run(verb: &str, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_larch"))
        .args(["epic", verb])
        .args(arguments)
        .output()
        .expect("run epic command")
}

#[test]
fn every_epic_verb_prints_usage_for_help_and_usage_refusals() {
    for (verb, usage_prefix) in EPIC_VERBS {
        let refusal = run(verb, &[]);
        assert_eq!(
            refusal.status.code(),
            Some(2),
            "epic {verb} missing arguments must refuse"
        );
        assert_eq!(
            refusal.stdout, b"EPIC_FAILED=true\nREASON=usage\n",
            "epic {verb} must preserve its machine refusal envelope"
        );
        let usage = String::from_utf8(refusal.stderr).expect("usage stderr is UTF-8");
        assert!(
            usage.starts_with(usage_prefix),
            "epic {verb} usage stderr: {usage:?}"
        );

        for help in ["-h", "--help"] {
            let output = run(verb, &[help]);
            assert_eq!(
                output.status.code(),
                Some(0),
                "epic {verb} {help} must succeed"
            );
            assert!(
                output.stdout.is_empty(),
                "epic {verb} {help} must not emit machine rows"
            );
            let stderr = String::from_utf8(output.stderr).expect("help stderr is UTF-8");
            assert_eq!(
                stderr, usage,
                "epic {verb} {help} must print the usage refusal text"
            );
            if verb == "persist-proposal" {
                assert!(
                    stderr.contains("ProposalRecord JSON object"),
                    "persist-proposal help must identify its proposal shape"
                );
            }
        }
    }
}

fn larch(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_larch"))
        .args(arguments)
        .output()
        .expect("run larch")
}

#[test]
fn legacy_umbrella_commands_answer_as_the_epic_commands() {
    // An alias names the whole domain, so one verb shows it for the others.
    let current = run("prepare", &[]);
    let legacy = larch(&["umbrella", "prepare"]);
    assert_eq!(legacy.status.code(), current.status.code());
    assert_eq!(legacy.stdout, current.stdout);
    assert_eq!(legacy.stderr, current.stderr);

    let current = larch(&["audit-epic", "parse", "--arguments", "#12"]);
    let legacy = larch(&["audit-umbrella", "parse", "--arguments", "#12"]);
    assert_eq!(current.status.code(), Some(0));
    assert_eq!(current.stdout, b"AUDIT_EPIC=12\n");
    assert_eq!(legacy.status.code(), current.status.code());
    assert_eq!(legacy.stdout, current.stdout);
}

/// Bind every recorded leaf to issue 21, 22, ... and return the live rows.
fn resolve_every_leaf(proposal: &str) -> String {
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(proposal).expect("proposal"))
            .expect("proposal JSON");
    let mut rows = Vec::new();
    for (index, leaf) in record["leaves"]
        .as_array()
        .expect("leaves")
        .iter()
        .enumerate()
    {
        let identity = leaf["identity"].as_str().expect("identity");
        let number = (21 + index).to_string();
        let url = format!("https://github.com/owner/repo/issues/{number}");
        let marked = run(
            "mark-in-flight",
            &["--proposal", proposal, "--identity", identity],
        );
        assert_eq!(marked.status.code(), Some(0), "{marked:?}");
        let resolved = run(
            "record-resolved",
            &[
                "--proposal",
                proposal,
                "--identity",
                identity,
                "--number",
                &number,
                "--url",
                &url,
            ],
        );
        assert_eq!(resolved.status.code(), Some(0), "{resolved:?}");
        rows.push(serde_json::json!({
            "number": number,
            "title": leaf["title"],
            "body": leaf["body"],
        }));
    }
    serde_json::Value::Array(rows).to_string()
}

#[test]
fn verify_completion_publishes_the_epic_as_a_typed_reference() {
    let directory = tempfile::TempDir::new().expect("temporary directory");
    let root = std::fs::canonicalize(directory.path()).expect("resolve the temporary root");
    let path = |name: &str| root.join(name).to_str().expect("utf-8 path").to_owned();
    std::fs::write(
        path("snapshot.json"),
        "{\"body\": \"Shared.\", \"number\": \"12\", \"repository\": \"owner/repo\", \"state\": \"OPEN\", \"title\": \"Ship the thing\", \"updated_at\": \"2026-08-03T00:00:00Z\"}\n",
    )
    .expect("snapshot");
    std::fs::write(path("input.txt"), "### One\n\nFirst.\n\n### Two\n\nSecond.\n").expect("batch");
    std::fs::write(path("deps.tsv"), "").expect("edges");
    let persisted = run(
        "persist-proposal",
        &[
            "--snapshot",
            &path("snapshot.json"),
            "--batch-input",
            &path("input.txt"),
            "--deps",
            &path("deps.tsv"),
            "--output",
            &path("proposal.json"),
            "--issue-input-output",
            &path("issue-input.txt"),
            "--deps-output",
            &path("persisted-deps.tsv"),
        ],
    );
    assert_eq!(persisted.status.code(), Some(0), "{persisted:?}");
    std::fs::write(path("leaves.json"), resolve_every_leaf(&path("proposal.json")))
        .expect("leaves");

    let sentinel = path("complete.sentinel");
    let sentinel_root = root.to_str().expect("utf-8 path").to_owned();
    let input = path("input.txt");
    let deps = path("deps.tsv");
    let group = [
        "--sentinel-file",
        sentinel.as_str(),
        "--sentinel-root",
        sentinel_root.as_str(),
        "--prepared-input",
        input.as_str(),
        "--prepared-deps",
        deps.as_str(),
    ];
    let proposal = path("proposal.json");
    let leaves = path("leaves.json");
    let mut verify = vec!["--proposal", proposal.as_str(), "--leaves", leaves.as_str()];
    verify.extend(group);
    let verified = run("verify", &verify);
    assert_eq!(verified.stdout, b"GRAPH_VERIFIED=true\n", "{verified:?}");

    let mut completion = group.to_vec();
    completion.extend(["--repo", "owner/repo", "--issue", "12"]);
    let completed = run("verify-completion", &completion);
    assert_eq!(completed.status.code(), Some(0), "{completed:?}");
    assert_eq!(
        completed.stdout,
        b"EPIC_COMPLETION_VERIFIED=true\nEPIC_REF=owner/repo#12\n"
    );
}

/// The snapshot `verb` reads.
fn composer_snapshot(verb: &str) -> String {
    let value = if verb == "gitlab-create" {
        serde_json::json!({
            "version": 1, "forge": "gitlab", "project": "g/p", "group": "", "source": 1,
            "title": "Split", "body": "", "blocking_links": true,
        })
    } else {
        serde_json::json!({
            "repository": "owner/repo", "number": "12", "title": "Split", "body": "",
            "state": "OPEN", "updated_at": "2026-08-03T00:00:00Z",
        })
    };
    value.to_string()
}

/// Both proposal composers refuse a removed option, and `persist-proposal` a
/// drafted leaf that carries a lift section. The reason is their own, not a
/// usage error, and nothing is written (#9709). `gitlab-create` checks the
/// sections against its forge, in the forge scenarios.
#[test]
fn the_proposal_composers_refuse_a_lift_before_any_effect() {
    use larch_core::implement_epic::forge::ForgeKind;
    let owed = "approvals before merge (1)";
    let lift = larch_test_support::legacy_lift_section(ForgeKind::GitLab, owed, 1);
    let plain = "### A\n\nA.\n\n### B\n\nB.\n".to_owned();
    let lifted = format!("### A\n\nA.\n\n### B\n\nB.\n\n{lift}\n");
    let options = [["--approvals-lift", "value"], ["--approvals-lift-run", "value"]];
    for verb in ["persist-proposal", "gitlab-create"] {
        let section_reason = ("approvals-lift-section", "carries an approvals-lift section");
        let option_reason = (
            "approvals-lift-removed",
            "were removed: filing an issue gives no authority over a merge",
        );
        let mut cases = vec![
            (&plain, &options[0][..], option_reason),
            (&plain, &options[1][..], option_reason),
        ];
        if verb == "persist-proposal" {
            cases.push((&lifted, &[][..], section_reason));
        }
        for (batch, extra, (reason, why)) in cases {
            let directory = tempfile::TempDir::new().expect("temporary directory");
            let root = std::fs::canonicalize(directory.path()).expect("resolve the root");
            let path = |name: &str| root.join(name).to_str().expect("utf-8 path").to_owned();
            std::fs::write(path("snapshot.json"), composer_snapshot(verb))
                .expect("snapshot");
            std::fs::write(path("batch.md"), batch).expect("batch");
            let named = [
                ("--snapshot", "snapshot.json"),
                ("--batch-input", "batch.md"),
                ("--output", "new.json"),
                ("--issue-input-output", "input.txt"),
                ("--deps-output", "deps.tsv"),
            ]
            .map(|(flag, name)| (flag, path(name)));
            let mut line: Vec<&str> = named
                .iter()
                .flat_map(|(flag, value)| [*flag, value.as_str()])
                .collect();
            line.extend(extra);
            let refused = run(verb, &line);
            assert_eq!(refused.status.code(), Some(2), "{refused:?}");
            assert_eq!(
                String::from_utf8_lossy(&refused.stdout),
                format!("EPIC_FAILED=true\nREASON={reason}\n"),
                "{verb}"
            );
            let stderr = String::from_utf8_lossy(&refused.stderr);
            assert!(stderr.contains(why), "{verb}: {stderr}");
            assert_eq!(std::fs::read_dir(&root).expect("list").count(), 2, "{verb}");
        }
    }
}

/// A chain of ten, a diamond and three free leaves, with a reason for each
/// dependency.
fn wide_plan() -> (String, String) {
    use std::fmt::Write as _;
    let mut batch = String::new();
    for n in 1..=17 {
        let _ = writeln!(batch, "### Leaf {n}\n\nBody {n}.\n");
    }
    let mut edges: Vec<(u32, u32)> = (1..10).map(|n| (n, n + 1)).collect();
    edges.extend([(11, 12), (11, 13), (12, 14), (13, 14)]);
    let deps = edges.iter().fold(String::new(), |mut text, (from, to)| {
        let _ = writeln!(text, "{from}\t{to}\tthe type of {from}");
        text
    });
    (batch, deps)
}

/// `verb` over `batch` and `deps` in a fresh root, which it returns too.
fn compose(
    verb: &str,
    batch: &str,
    deps: &str,
    extra: &[&str],
) -> (tempfile::TempDir, std::process::Output) {
    let directory = tempfile::TempDir::new().expect("temporary directory");
    let root = std::fs::canonicalize(directory.path()).expect("resolve the root");
    let path = |name: &str| root.join(name).to_str().expect("utf-8 path").to_owned();
    for (name, text) in [
        ("snapshot.json", composer_snapshot(verb).as_str()),
        ("batch.md", batch),
        ("deps.tsv", deps),
    ] {
        std::fs::write(path(name), text).expect(name);
    }
    let named = [
        ("--snapshot", "snapshot.json"),
        ("--batch-input", "batch.md"),
        ("--deps", "deps.tsv"),
        ("--output", "new.json"),
        ("--issue-input-output", "input.txt"),
        ("--deps-output", "new-deps.tsv"),
    ]
    .map(|(flag, name)| (flag, path(name)));
    let mut line: Vec<&str> = named
        .iter()
        .flat_map(|(flag, value)| [*flag, value.as_str()])
        .collect();
    line.extend(extra);
    let output = run(verb, &line);
    (directory, output)
}

/// Both forges' composers print the plan's figures before the approval, and
/// refuse a dependency without a reason, its leaves named (#10466).
#[test]
fn the_composers_print_how_wide_a_plan_is_and_want_a_reason_for_each_dependency() {
    let (batch, deps) = wide_plan();
    let github = compose("persist-proposal", &batch, &deps, &[]);
    let gitlab = compose("gitlab-create", &batch, &deps, &["--check-only", "true"]);
    for (_, output) in [&github, &gitlab] {
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        for line in [
            "LONGEST_CHAIN=10 of 17: 1 Leaf 1 > 2 Leaf 2 > ",
            "CAN_START=5\n",
            "LAYERS=5 3 2 1 1 1 1 1 1 1\n",
            "PLAN_HINT=",
        ] {
            assert!(said.contains(line), "{line}: {said}");
        }
    }
    // The check creates and writes nothing.
    assert_eq!(std::fs::read_dir(gitlab.0.path()).expect("list").count(), 3);
    let written = |name: &str| std::fs::read_to_string(github.0.path().join(name)).expect(name);
    assert!(written("new-deps.tsv").starts_with("1\t2\n"));
    assert!(written("input.txt").contains("Body 2.\n\n## Blocked by\n\n- Leaf 1: the type of 1\n"));

    let silent = deps.replace("3\t4\tthe type of 3", "3\t4");
    for (verb, extra) in [
        ("persist-proposal", &[][..]),
        ("gitlab-create", &["--check-only", "true"][..]),
        ("gitlab-create", &[][..]),
    ] {
        let (directory, refused) = compose(verb, &batch, &silent, extra);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(
            String::from_utf8_lossy(&refused.stdout).contains("REASON=dependency-without-reason"),
            "{refused:?}"
        );
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("leaf 4 (Leaf 4) on leaf 3 (Leaf 3)"),
            "{refused:?}"
        );
        assert_eq!(std::fs::read_dir(directory.path()).expect("list").count(), 3);
    }
}
