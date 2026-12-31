use std::{collections::BTreeMap, fs, path::Path};

fn repository_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn section(source: &str, heading: &str) -> String {
    source
        .split_once(heading)
        .unwrap_or_else(|| panic!("missing workflow section {heading:?}"))
        .1
        .lines()
        .take_while(|line| line.is_empty() || line.starts_with("    "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_contains_all(source: &str, needles: &[&str]) {
    for needle in needles {
        assert!(source.contains(needle), "missing {needle:?}");
    }
}

#[test]
fn the_policy_job_owns_bootstrap_integration_without_python_checks() {
    let root = repository_root();
    let workflow =
        fs::read_to_string(root.join(".github/workflows/ci.yaml")).expect("read CI workflow");
    let action = fs::read_to_string(root.join(".github/actions/rust-coverage/action.yaml"))
        .expect("read Rust coverage action");
    let full = section(&workflow, "\n  rust-full-policy:");

    for retired in [
        "\n  python-pyright:\n",
        "\n  python-tests:\n",
        "\n  python-rust-integration:\n",
        "name: python-tests-gate",
        "python/requirements-dev.txt",
        "python/requirements-test.txt",
        "make py-typecheck",
        "make py-test",
    ] {
        assert!(!workflow.contains(retired), "retains {retired:?}");
    }

    assert_contains_all(
        &section(&workflow, "\n  rust-full-cache-candidates:"),
        &["RUST_COVERAGE_EXECUTION_ROLE: candidates"],
    );
    assert_contains_all(
        &action,
        &[
            "Run bootstrap integration with coverage executable",
            "COVERAGE_RUN_BOOTSTRAP_INTEGRATION == 'true'",
            "bash scripts/test-rust-integration-consumer.sh",
            "make test-findings-classification",
        ],
    );
    assert_contains_all(
        &full,
        &[
            "bash scripts/test-rust-integration-consumer.sh",
            "make test-findings-classification",
        ],
    );
}

#[test]
fn retired_python_ci_assets_stay_absent() {
    let root = repository_root();
    for path in [
        "python/conftest.py",
        "python/pyproject.toml",
        "python/pyrightconfig.json",
        "python/pytest_sharding.py",
        "python/requirements-dev.txt",
        "python/requirements-test.txt",
        "python/ruff.toml",
        "python/shard-assignments.json",
        "scripts/lint-harness-pytest-partition.py",
    ] {
        assert!(!root.join(path).exists(), "retains {path}");
    }

    let makefile = fs::read_to_string(root.join("Makefile")).expect("read Makefile");
    for target in ["py-lint:", "py-typecheck:", "py-test:"] {
        assert!(!makefile.lines().any(|line| line == target));
    }

    for (path, retired) in [
        (".pre-commit-config.yaml", "      - id: ruff\n"),
        (".pre-commit-config.yaml", "      - id: pyright\n"),
        (
            ".github/workflows/main-cache-publication.yaml",
            "main-cache-python",
        ),
        (".github/actions/main-cache-keys/action.yaml", "pip-python"),
        (".github/main-cache-inventory.json", "site-python"),
        (
            ".github/workflows/main-cache-publication.yaml",
            "main-cache-test-harnesses",
        ),
        (
            ".github/actions/main-cache-keys/action.yaml",
            "pip-test-harnesses",
        ),
        (".github/main-cache-inventory.json", "site-test-harnesses"),
    ] {
        let source = fs::read_to_string(root.join(path)).unwrap_or_else(|error| {
            panic!("cannot read {path}: {error}");
        });
        assert!(!source.contains(retired), "{path} retains {retired:?}");
    }

    assert!(
        !root
            .join(".github/workflows/requirements-test-harnesses.txt")
            .exists(),
        "retains requirements-test-harnesses.txt"
    );

    let ci = fs::read_to_string(root.join(".github/workflows/ci.yaml")).expect("read ci.yaml");
    let harness_job = ci
        .split("\n  test-harnesses:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n  ").next())
        .expect("test-harnesses job present");
    assert!(
        !harness_job.contains("actions/setup-python"),
        "test-harnesses job still installs Python"
    );
    assert!(
        !harness_job.contains("setup-python"),
        "test-harnesses job still references setup-python"
    );
}

/// The dependency check of a pull request runs a release that it has verified,
/// with the arguments of the check after a merge.
#[test]
fn the_dependency_check_runs_a_verified_release() {
    let script = step_script(".github/workflows/ci.yaml", "Check Rust dependency policy");
    let verified = script
        .find("\"$CARGO_DENY_ARCHIVE_SHA256\" \"$archive\" | sha256sum --check --strict -\n")
        .expect("checksum");
    let unpacked = script.find("tar -xzf \"$archive\"").expect("unpack");
    let run = script
        .find("--manifest-path ./Cargo.toml --locked --all-features check")
        .expect("check");
    assert!(verified < unpacked && unpacked < run);
    assert!(read(AFTER_MERGE).contains("arguments: --locked --all-features\n"));
}

/// The step of `gate` as a subshell of [`gate_answers`], when the jobs it needs
/// ended as `result` tells.
fn gate_case(gate: &str, event: &str, result: &dyn Fn(&str) -> String) -> String {
    let workflow = read(".github/workflows/ci.yaml");
    let job = section(&workflow, &format!("\n  {gate}:"));
    let name = match gate {
        "rust-gate" => "Require every Rust lane to pass",
        _ => "Require every Rust test job to pass",
    };
    let fill = |text: &str| {
        let mut parts = text.split("${{ ");
        let mut filled = parts.next().expect("text").to_owned();
        for part in parts {
            let (expression, rest) = part.split_once(" }}").expect("expression");
            let value = match expression {
                "github.event_name" => event.to_owned(),
                _ => result(
                    expression
                        .strip_prefix("needs.")
                        .and_then(|rest| rest.strip_suffix(".result"))
                        .unwrap_or_else(|| panic!("unknown expression {expression}")),
                ),
            };
            filled.push_str(&value);
            filled.push_str(rest);
        }
        filled
    };
    let mut case = "(\n".to_owned();
    for line in job.lines() {
        if let Some((variable, value)) = line
            .strip_prefix("          ")
            .and_then(|line| line.split_once(": ${{ "))
            .filter(|(variable, _)| {
                variable
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte == b'_')
            })
        {
            let value = fill(&format!("${{{{ {value}"));
            case.extend(["export ", variable, "='", &value, "'\n"]);
        }
    }
    case.push_str(&fill(&step_script(".github/workflows/ci.yaml", name)));
    case.push_str("\n)\n");
    case
}

/// Whether each of `cases` passes, and what it prints. One bash runs them all,
/// each in a subshell of its own: hundreds of started programs took seconds.
fn gate_answers(cases: &[String]) -> Vec<(bool, String)> {
    const ENDED: &str = "\n<<ended ";
    let directory = tempfile::tempdir().expect("directory");
    let script = directory.path().join("cases");
    let ended = "printf '\\n<<ended %s\\n' \"$?\"\n";
    fs::write(&script, cases.join(ended) + ended).expect("cases");
    let output = isolated("bash", directory.path())
        .arg(&script)
        .env("GITHUB_OUTPUT", directory.path().join("output"))
        .output()
        .expect("run gate");
    let mut rest = std::str::from_utf8(&output.stdout).expect("UTF-8");
    let mut answers = Vec::new();
    while let Some((says, after)) = rest.split_once(ENDED) {
        let (code, after) = after.split_once('\n').expect("exit code");
        answers.push((code == "0", says.to_owned()));
        rest = after;
    }
    assert_eq!((answers.len(), rest), (cases.len(), ""), "each case ended");
    answers
}

/// A skipped check counts as passed on GitHub, so each of the two required
/// checks has to refuse every job that did not do its work, and say which.
#[test]
fn a_required_rust_check_refuses_each_job_that_did_not_do_its_work() {
    const BUILDS: [(&str, &str); 3] = [
        ("rust-full-unit-programs", "rust-full unit programs"),
        (
            "rust-full-integration-programs",
            "rust-full integration programs",
        ),
        ("rust-full-other-programs", "rust-full other programs"),
    ];
    const FULL: [(&str, &str); 7] = [
        ("rust-full-doctests", "rust-full doctests"),
        ("rust-full-shards", "rust-full shard"),
        ("rust-full-integration-shards", "rust-full integration shard"),
        ("rust-full-other-shards", "rust-full other shard"),
        ("rust-full-policy", "rust-full policy"),
        ("rust-full-whole-run-git", "rust-full whole-run-git"),
        ("rust-full-report-programs", "rust-full report programs"),
    ];
    let workflow = read(".github/workflows/ci.yaml");
    let own = |gate| match gate {
        "rust-gate" => &[("rust-lint", "rust-lint"), ("rust-deny", "rust-deny")][..],
        _ => &[("rust-full-cache-candidates", "rust-full cache candidates")],
    };
    for gate in ["rust-gate", "rust-coverage"] {
        let jobs = match gate {
            "rust-gate" => [own(gate), &BUILDS[..], &FULL[..]].concat(),
            _ => [&BUILDS[..], &FULL[..], own(gate)].concat(),
        };
        let section = section(&workflow, &format!("\n  {gate}:"));
        let (_, list) = section.split_once("    needs: [").expect("needs");
        let (list, _) = list.split_once(']').expect("needs");
        let needs = list.split(", ").collect::<Vec<_>>();
        assert_eq!(
            needs,
            jobs.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            "{gate}"
        );
        let mut cases = Vec::new();
        let mut meant = Vec::new();
        for event in ["pull_request", "push", "merge_group", "workflow_dispatch"] {
            let expected = |job: &str| {
                let runs = job != "rust-full-cache-candidates" || event == "merge_group";
                if runs { "success" } else { "skipped" }.to_owned()
            };
            cases.push(gate_case(gate, event, &expected));
            meant.push((event, None));
            for (wrong, name) in &jobs {
                for result in ["success", "failure", "cancelled", "skipped", ""] {
                    if result == expected(wrong) {
                        continue;
                    }
                    let planted = |job: &str| {
                        if job == *wrong {
                            result.to_owned()
                        } else {
                            expected(job)
                        }
                    };
                    cases.push(gate_case(gate, event, &planted));
                    meant.push((event, Some((*wrong, *name, result))));
                }
            }
        }
        for ((event, planted), (passes, says)) in meant.into_iter().zip(gate_answers(&cases)) {
            let Some((wrong, name, result)) = planted else {
                assert!(passes, "{gate} {event}: {says}");
                continue;
            };
            assert!(!passes, "{gate} passes {event} with {wrong} {result:?}");
            // `implement-epic ci-wait` finds the job by this line.
            assert!(
                says.contains(&format!("::error::{name} result={result}\n")),
                "{gate} {event} {wrong} {result}: {says}"
            );
        }
    }
    // Each job of the full path is behind both of them.
    for (id, _) in jobs(&workflow) {
        if id.starts_with("rust-full-") && id != "rust-full-cache-candidates" {
            assert!(
                BUILDS.iter().chain(&FULL).any(|(known, _)| *known == id),
                "{id}"
            );
        }
    }
}

#[test]
fn the_required_rust_checks_always_run_and_name_the_job_that_failed() {
    let workflow = read(".github/workflows/ci.yaml");
    for (id, needle) in [
        ("rust-coverage", "    if: always()\n"),
        ("rust-gate", "    if: always() && github.event_name != 'push'\n"),
        ("rust-coverage", "::error::rust-full shard result=%s"),
        ("rust-gate", "::error::${lane% *} result=${lane##* }"),
    ] {
        assert_contains_all(
            &section(&workflow, &format!("\n  {id}:")),
            &[
                &format!("name: {id}\n"),
                needle,
            ],
        );
    }
    assert!(!section(&workflow, "\n  rust-gate:").contains("rust-coverage"));
    // Two red jobs are both named, and a red one keeps no check from running that
    // doesn't need it.
    let red = |job: &str| {
        let red = ["rust-full-doctests", "rust-full-policy"].contains(&job);
        if red { "failure" } else { "success" }.to_owned()
    };
    let (passes, says) = gate_answers(&[gate_case("rust-coverage", "merge_group", &red)]).remove(0);
    assert!(!passes);
    assert_contains_all(
        &says,
        &[
            "::error::rust-full doctests result=failure\n",
            "::error::rust-full policy result=failure\n",
        ],
    );
    let coverage = section(&workflow, "\n  rust-coverage:");
    let conditions: Vec<_> = coverage.split("        if: ").skip(1).collect();
    assert_eq!(conditions.len(), 6);
    for condition in conditions {
        assert!(condition.contains("${{ !cancelled() && "), "{condition}");
        let condition = condition.split("}}").next().expect("condition");
        assert!(!condition.contains("doctests"), "{condition}");
    }
    for part in ["unit", "integration", "other"] {
        assert_contains_all(
            &workflow,
            &[
                &format!("    name: rust-full {part} programs\n"),
                &format!("\"rust-full {part} programs $full_{part}_result\""),
                &format!("      programs: {part}\n"),
            ],
        );
    }
}

/// Git's stored answers and repositories are compared once, before a merge and after
/// it. The parts of the whole runs together run all of them.
#[test]
fn the_stored_git_data_is_compared_once_before_and_after_a_merge() {
    let workflow = read(".github/workflows/ci.yaml");
    assert_contains_all(
        &section(&workflow, "\n  rust-full-whole-run-git:"),
        &[
            "programs: unit\n",
            "-E 'package(larch-cli) & kind(lib) & test(/::whole_run::/)'",
            "        part: [1, 2, 3]\n",
            "WHOLE_RUN_GIT_PART: ${{ matrix.part }}/${{ strategy.job-total }}\n",
            "--partition \"slice:$WHOLE_RUN_GIT_PART\"",
            "path: ${{ runner.temp }}/whole-run-git-${{ matrix.part }}.txt\n          if-no-files-found: error\n",
        ],
    );
    assert_contains_all(
        &read(SHARD_TESTS),
        &[
            "if: ${{ !cancelled() && env.COVERAGE_SHARD == 'other-shard-1' }}\n",
            "run: target/llvm-cov-target/debug/store-git check\n",
        ],
    );
    assert_contains_all(
        &section(&workflow, "\n  rust-coverage:"),
        &[
            "      RUST_WHOLE_RUN_GIT_PARTS: \"3\"\n",
            "part <= RUST_WHOLE_RUN_GIT_PARTS",
            "\"$kit/store-git\" whole-run check \"$RUNNER_TEMP/whole-run-git.txt\"\n",
        ],
    );
    assert!(!read(AFTER_MERGE).contains("stored-git"));
    assert_contains_all(
        &read(".github/actions/rust-coverage/action.yaml"),
        &[
            "steps.coverage-init.outputs.run-tests == 'true' && env.RUST_COVERAGE_EXECUTION_ROLE != 'candidates'",
            "/debug/store-git\" whole-run check \"$LARCH_COLLECT_GIT\"",
        ],
    );
}

/// The text without what lets the first two fetches of the test programs fail, and
/// leaves out the second after a good first.
fn without_fetches(text: &str) -> String {
    let left_out = "        id: programs-again\n        if: steps.programs.outcome != 'success'\n";
    let mut text = text.to_owned();
    for uses in ["        uses: ./.github/actions/fetch-test-programs\n", "        uses: actions/download-artifact@"] {
        let fetch = format!("        continue-on-error: true\n{uses}");
        assert_eq!(text.matches(&fetch).count(), 1);
        text = text.replace(&fetch, uses);
    }
    assert_eq!(text.matches(left_out).count(), 1);
    text.replace(left_out, "")
}

#[test]
fn the_shards_run_all_programs_that_this_run_built_and_one_report_holds_the_floor() {
    let workflow = read(".github/workflows/ci.yaml");
    let programs = read(".github/actions/rust-test-programs/action.yaml");
    let shards = section(&workflow, "\n  rust-full-shards:");
    let coverage = section(&workflow, "\n  rust-coverage:");
    let kept = section(&workflow, "\n  rust-full-report-programs:");

    // Some fetches hang. Two have a limit of their own, and the action makes the
    // last one within its own limit. Only that one makes the job red.
    let from_nothing = read(".github/workflows/main-from-nothing.yaml");
    for (workflow, uses) in [(&workflow, 7), (&from_nothing, 1)] {
        for (text, count) in [
            ("uses: ./.github/actions/rust-test-programs\n", uses),
            (
                "        id: programs\n        timeout-minutes: 1\n        continue-on-error: true\n        uses: ./.github/actions/fetch-test-programs\n",
                uses,
            ),
            (
                "        id: programs-again\n        if: steps.programs.outcome != 'success'\n        timeout-minutes: 1\n        continue-on-error: true\n        uses: actions/download-artifact@",
                uses,
            ),
            ("        timeout-minutes: 4\n        with:\n          programs: ", uses),
            (
                "          fetched: ${{ steps.programs-again.outcome == 'success' && 'success' || steps.programs.outcome }}\n",
                uses,
            ),
        ] {
            assert_eq!(workflow.matches(text).count(), count, "{text}");
        }
    }
    assert_eq!(
        programs.matches("if: inputs.fetched != 'success'\n").count(),
        2
    );
    // Another run's artifact needs a run ID and a token.
    for text in [&programs, &shards, &kept, &coverage] {
        assert!(!text.contains("run-id:") && !text.contains("github-token:"));
    }
    assert_contains_all(
        &programs,
        &[
            "sha256sum --check --strict \"$part.sha256\"",
            "test \"$(< \"$source/$part.commit\")\" = \"$GITHUB_SHA\"",
            "error(\"a test program is in two archives\")",
            "error(\"test programs: missing ",
        ],
    );
    assert_contains_all(
        &shards,
        &[
            "fail-fast: false\n",
            "programs: ${{ env.COVERAGE_PROGRAMS }}\n",
            "      - name: Run this shard's tests\n        uses: ./.github/actions/rust-test-shard\n      - uses: ./.github/actions/rust-coverage-counters\n        with:\n          source: ${{ env.COVERAGE_SHARD }}\n",
        ],
    );
    assert_contains_all(
        &read(SHARD_TESTS),
        &[
            // A red shard names all its failing tests, not only the first.
            "cargo nextest run --no-fail-fast",
            // Tests that share coverage files keep the report from reading one
            // file for each process.
            "LLVM_PROFILE_FILE=\"$target/larch-%4m.profraw\"",
            "--partition \"slice:$COVERAGE_SHARD_INDEX/$COVERAGE_SHARD_COUNT\"",
        ],
    );
    assert_contains_all(
        &section(&workflow, "\n  rust-full-policy:"),
        &[
            "scripts/larch.sh lint all ",
            "uses: ./.github/actions/rust-coverage-counters\n        with:\n          source: policy\n",
        ],
    );
    assert_contains_all(
        &coverage,
        &[
            "RUST_COVERAGE_MIN_LINES: \"88.000\"",
            "sources=(policy)",
            "shard <= RUST_COVERAGE_SHARD_COUNT",
            "-eq \"${#sources[@]}\"",
            "test \"$(< \"$kit/commit\")\" = \"$GITHUB_SHA\"",
            "\"$kit/bin/llvm-cov\" \"${arguments[@]}\") > \"$report\"",
            "::error::the coverage report has no line of %s",
            "LC_ALL=C awk -F: -v minimum=\"$RUST_COVERAGE_MIN_LINES\"",
            "malformed || found_records != hit_records || found == 0 || hit > found",
            "rate = 100 * hit / found",
            "if (rate < minimum)",
            "name: rust-coverage-lcov",
        ],
    );
    // cargo-llvm-cov picks the programs of the report among all that the run built,
    // and what is kept of them has to give the same report as the whole ones.
    assert_contains_all(
        &kept,
        &[
            "programs: unit|integration|other\n",
            "cargo llvm-cov report --ignore-filename-regex \"$RUST_COVERAGE_IGNORE_REGEX\"",
            "printf '%s\\n' \"$@\" > \"$KIT/arguments\"",
            "cmp \"$RUNNER_TEMP/whole.info\" \"$RUNNER_TEMP/kept.info\"",
            "printf '%s\\n' \"$GITHUB_SHA\" > \"$KIT/commit\"",
        ],
    );
}

/// These required checks run the `larch` that the test builds left. GitHub counts a
/// skipped check as passed, so each always runs, and fails without that build.
#[test]
fn the_checks_that_run_the_built_larch_fail_without_it() {
    let workflow = read(".github/workflows/ci.yaml");
    let environment = |larch: &str| {
        format!(
            "          CLAUDE_PLUGIN_ROOT: ${{{{ github.workspace }}}}\n          \
             LARCH_BINARY: ${{{{ github.workspace }}}}/target/{larch}\n          \
             LLVM_PROFILE_FILE: ${{{{ runner.temp }}}}/uncounted-%4m.profraw\n"
        )
    };
    for (id, builds, larch, command) in [
        (
            "contains-pins",
            &["integration"][..],
            "llvm-cov-target/debug/larch",
            "        run: scripts/larch.sh checks contains-pins --every-pin\n",
        ),
        (
            "agent-sync",
            &["integration"],
            "llvm-cov-target/debug/larch",
            "        run: make agent-sync CARGO_RUN_LARCH=\"$LARCH_BINARY\"\n",
        ),
        (
            "test-harnesses",
            &["integration", "other"],
            "debug/larch",
            "make --keep-going -o build-larch-cli test-harnesses-${{ matrix.shard }} \\\n",
        ),
    ] {
        let job = section(&workflow, &format!("\n  {id}:"));
        let needs = builds
            .iter()
            .map(|part| format!("rust-full-{part}-programs"));
        assert_contains_all(
            &job,
            &[
                &format!("    needs: [{}]\n", needs.collect::<Vec<_>>().join(", ")),
                if id == "test-harnesses" {
                    "    if: ${{ !cancelled() }}\n"
                } else {
                    "    if: always()\n"
                },
                &format!("          programs: {}\n", builds.join("|")),
                &environment(larch),
                command,
            ],
        );
        // Only the first two fetches may fail, since the next step makes another.
        let job_without_fetches = without_fetches(&job);
        assert!(!job_without_fetches.contains("continue-on-error"), "{id}");
        assert_eq!(
            job_without_fetches.matches(" if:").count(),
            1,
            "{id}: no step is left out"
        );
        // The first step refuses each build that did not succeed.
        let (_, first) = job.split_once("    steps:\n").expect("steps");
        let step = first.split("\n      - ").next().expect("a step");
        let (_, script) = step.split_once("        run: |\n").expect("script");
        for build in builds {
            for result in ["success", "failure", "cancelled", "skipped", ""] {
                let mut command = std::process::Command::new("bash");
                command.args(["-ec", script]);
                for line in step.lines() {
                    let line = line.trim();
                    if let Some((name, value)) = line.split_once(": ${{ needs.rust-full-") {
                        let ended = if value.starts_with(build) {
                            result
                        } else {
                            "success"
                        };
                        command.env(name, ended);
                    }
                }
                let output = command.output().expect("run bash");
                assert_eq!(output.status.success(), result == "success", "{id} {build}");
            }
        }
    }
    let makefile = read("Makefile");
    assert_contains_all(
        &makefile,
        &[
            "\nCARGO_TEXT_TESTS ?= cargo test --locked --package larch-lint --test integration --\n",
            "\nCARGO_RUN_LARCH ?= cargo run --quiet --locked --package larch-cli --\nagent-sync:\n\tred=0; \\\n\t$(CARGO_RUN_LARCH) generate check || red=1; \\\n",
        ],
    );
    let shards = makefile
        .lines()
        .filter(|line| line.starts_with("test-harnesses-"))
        .map(|line| {
            line.trim_start_matches("test-harnesses-")
                .split(':')
                .next()
                .expect("number")
        })
        .collect::<Vec<_>>();
    assert!(
        section(&workflow, "\n  test-harnesses:")
            .contains(&format!("        shard: [{}]\n", shards.join(", "))),
        "each shard of the Makefile has a job"
    );
}

#[test]
fn release_signing_compiles_its_own_unoptimized_tool_without_a_cache() {
    let workflow =
        fs::read_to_string(repository_root().join(".github/workflows/rust-release-assets.yaml"))
            .expect("read release asset workflow");
    let sign = section(&workflow, "\n  sign:");
    let step = |marker: &str| {
        sign.split("\n      - ")
            .find(|step| step.contains(marker))
            .unwrap_or_else(|| panic!("missing step with {marker:?}"))
    };

    assert_contains_all(
        step("cargo build"),
        &[
            "CARGO_PROFILE_RELEASE_OPT_LEVEL: \"0\"",
            "cargo build --locked --release --package larch-adapters \\\n",
            "--no-default-features --bin larch-release-check",
        ],
    );
    let calls = |name: &str| step(&format!("larch-release-check\" release {name} \\\n"));
    assert!(calls("asset-candidate").contains("--verify-checkout >> \"$GITHUB_OUTPUT\""));
    assert!(calls("collect-assets").contains("--license \"$GITHUB_WORKSPACE/LICENSE\""));
    assert!(calls("validate-assets").trim_end().ends_with("--verify-attestations"));
    // Either validator is compiled from the checkout, and the three calls find it.
    assert!(workflow.contains(
        "options: [larch-release-check, larch]\n        default: larch-release-check\n"
    ));
    assert_eq!(workflow.matches("inputs.validator").count(), 1);
    let compile = step_script(
        ".github/workflows/rust-release-assets.yaml",
        "Build the validation executable without optimization",
    );
    for (validator, package) in [
        ("larch-release-check", "--package larch-adapters --no-default-features --bin larch-release-check"),
        ("larch", "--package larch-cli"),
    ] {
        let directory = tempfile::tempdir().expect("directory");
        // This cargo writes what it was asked for into the program that it builds.
        let script = format!(
            "cargo() {{ mkdir -p target/release; echo \"$*\" > \"target/release/${{!#}}\"; \
             [ \"${{!#}}\" != larch-cli ] || mv target/release/larch-cli target/release/larch; }}\n{compile}"
        );
        let status = isolated("bash", directory.path())
            .args(["-c", &script])
            .env("VALIDATOR", validator)
            .status();
        assert!(status.expect("bash").success());
        let built = directory.path().join("target/release/larch-release-check");
        assert_eq!(
            fs::read_to_string(built).expect("the program that is called"),
            format!("build --locked --release {package}\n")
        );
    }
    // Without a `ref`, checkout uses the tag that the run was dispatched at.
    assert!(!step("actions/checkout@").contains("ref:"));
    assert!(!workflow.contains("actions/cache"));
    assert!(!workflow.contains("actions/download-artifact"));
}

/// Splits a workflow into its jobs, keyed by job id.
fn jobs(workflow: &str) -> Vec<(String, String)> {
    let (_, body) = workflow.split_once("\njobs:\n").expect("jobs section");
    let mut jobs: Vec<(String, String)> = Vec::new();
    for line in body.lines() {
        let id = line
            .strip_prefix("  ")
            .and_then(|rest| rest.strip_suffix(':'))
            .filter(|id| !id.starts_with([' ', '#']));
        if let Some(id) = id {
            jobs.push((id.to_owned(), String::new()));
        } else if let Some((_, job)) = jobs.last_mut() {
            job.push_str(line);
            job.push('\n');
        }
    }
    jobs
}

fn read(path: &str) -> String {
    fs::read_to_string(repository_root().join(path))
        .unwrap_or_else(|error| panic!("read {path}: {error}"))
}

const AFTER_MERGE: &str = ".github/workflows/after-merge.yaml";
const PLAIN_LARCH: &str = ".github/workflows/plain-larch.yaml";
const CODEQL: &str = ".github/workflows/codeql.yaml";
const COVERAGE_BUILD: &str = ".github/workflows/rust-coverage-build.yaml";
const FROM_NOTHING: &str = ".github/workflows/main-from-nothing.yaml";
const SHARD_TESTS: &str = ".github/actions/rust-test-shard/action.yaml";
const COVERAGE_CACHE_LIMIT: &str = "COVERAGE_TARGET_CACHE_MAX_BYTES: \"2000000000\"";

/// The job that stages the caches prunes the workspace's programs in between, so
/// what it needs of them has to be taken before.
#[test]
fn the_cache_candidates_are_staged_with_an_executable_that_the_prune_leaves() {
    let action = read(".github/actions/rust-coverage/action.yaml");
    let steps = action.split("\n    - ").collect::<Vec<_>>();
    let at = |text: &str| {
        steps
            .iter()
            .position(|step| step.contains(text))
            .unwrap_or_else(|| panic!("missing {text}"))
    };
    let prune = at("name: Prune coverage workspace products");
    let bundle = at("name: Prepare coverage-built Rust policy bundle");
    assert!(bundle < prune);
    assert!(steps[bundle].contains("env.RUST_COVERAGE_EXECUTION_ROLE == 'candidates'"));
    assert!(!steps[prune].contains("candidates"));
    let staged = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step.contains("ci stage-main-cache-candidate"))
        .collect::<Vec<_>>();
    assert_eq!(staged.len(), 3);
    // Only a merge queue has these saved, so nothing else looks for them.
    for id in ["nextest-cache", "llvm-cov-cache", "cargo-inputs-cache"] {
        let restore = steps[at(&format!("\n      id: {id}\n"))];
        let queue_alone = "\n      if: github.event_name == 'merge_group'";
        assert!(restore.contains(queue_alone), "{id}");
    }
    for (index, step) in staged {
        assert!(index > prune);
        assert!(step.contains("LARCH_BINARY=\"$RUNNER_TEMP/coverage-larch-preserved\""));
    }
}

/// The state only saves time: without it, or with a broken one, the same programs
/// are built, and only from what main saved.
#[test]
fn a_build_reads_the_compile_state_of_main_and_can_do_without() {
    let build = read(COVERAGE_BUILD);
    let restore = build
        .split("\n      - ")
        .find(|step| step.contains("id: state\n"))
        .expect("restore step");
    assert_contains_all(
        restore,
        &[
            "if: contains(fromJSON('[\"programs\", \"doctests\"]'), inputs.role) && inputs.target-cache && !inputs.from-nothing\n",
            "timeout-minutes: 1\n",
            "continue-on-error: true\n",
            "uses: actions/cache/restore@",
            "restore-keys: ${{ steps.main-cache-keys.outputs.compile-state }}${{ inputs.programs || 'integration' }}-",
        ],
    );
    let clippy = read(".github/workflows/ci.yaml");
    let clippy = section(&clippy, "\n  rust-lint:");
    let state = clippy
        .split("\n      - ")
        .find(|step| step.contains("id: state\n"))
        .expect("restore step for Clippy");
    assert_contains_all(
        state,
        &[
            "if: github.event_name == 'pull_request'\n",
            "timeout-minutes: 1\n",
            "continue-on-error: true\n",
            "uses: actions/cache/restore@",
            "restore-keys: ${{ steps.main-cache-keys.outputs.compile-state }}clippy-",
        ],
    );
    for job in [&build, &clippy] {
        assert!(job.contains(
            "uses: ./.github/actions/check-compile-state\n        if: steps.state.outcome != 'skipped'\n"
        ));
    }
    let action = read(".github/actions/rust-coverage/action.yaml");
    let function = |start: &str| {
        let text = section(&action, &format!("\n        {start}\n"));
        let end = text
            .find("\n        }")
            .into_iter()
            .chain(text.find("\n        )"))
            .min()
            .expect("end of the function");
        text[..end].to_owned()
    };
    assert_contains_all(
        &function("compile_and_archive_programs() ("),
        &[
            "          start_from_state &&\n",
            "          { compile || {\n",
            "            start_from_nothing &&\n            { compile || ",
        ],
    );
    // A second try is for a failed compilation alone, not for a failed doctest.
    assert!(function("run_doctests() (").ends_with(concat!(
        "          if [ \"$RUST_COVERAGE_EXECUTION_ROLE\" = doctests ]; then\n",
        "            start_from_state &&\n",
        "            { RUSTDOC=true doctests || { start_from_nothing &&\n",
        "              { RUSTDOC=true doctests || { only_warn_of_lints && RUSTDOC=true doctests; }; }; }; }\n",
        "          fi &&\n",
        "          doctests",
    )));
    let mut rest = &function("start_from_nothing() {")[..];
    for step in [
        "export CARGO_INCREMENTAL=0 &&",
        "unset RUSTC_WORKSPACE_WRAPPER &&",
        "cargo clean --workspace",
        "rm -rf -- \"$coverage_target_dir/debug/incremental\"",
    ] {
        rest = rest
            .split_once(step)
            .unwrap_or_else(|| panic!("missing or misplaced {step:?}"))
            .1;
    }
    for workflow in ["rust-release-assets.yaml", "after-merge.yaml"] {
        assert!(!read(&format!(".github/workflows/{workflow}")).contains("compile-state"));
    }
}

/// The doctests build the whole workspace with all features and start from the state of
/// larch-cli's integration tests, which build larch-cli alone. With other features a
/// crate is another one to rustc, and it compiles all that uses it from nothing.
#[test]
fn larch_cli_asks_for_every_feature_of_the_crates_it_uses() {
    let metadata = cargo_metadata::MetadataCommand::new()
        .current_dir(repository_root())
        .no_deps()
        .other_options(["--locked".to_owned(), "--offline".to_owned()])
        .exec()
        .expect("the workspace");
    let (packages, default) = (&metadata.packages, "default".to_owned());
    let larch_cli = packages.iter().find(|one| one.name == "larch-cli");
    let uses = &larch_cli.expect("larch-cli").dependencies;
    for package in packages {
        let uses = || uses.iter().filter(|one| one.name == *package.name);
        if uses().count() == 0 {
            continue;
        }
        let mut asked = uses().flat_map(|one| &one.features).collect::<Vec<_>>();
        if uses().any(|one| one.uses_default_features) {
            asked.push(&default);
        }
        if asked.contains(&&default) {
            asked.extend(package.features.get("default").into_iter().flatten());
        }
        let mut left = package.features.keys().collect::<Vec<_>>();
        left.retain(|one| !asked.contains(one));
        let name = &package.name;
        assert!(left.is_empty(), "larch-cli doesn't ask {name} for {left:?}");
    }
}

/// An unstable part of the compiler may build nothing that ships, and a hang or a
/// crash of it ends in the second build.
#[test]
fn only_builds_that_do_not_ship_use_the_parallel_front_end() {
    let path = ".github/actions/rust-coverage/action.yaml";
    let action = read(path);
    let start = section(&action, "\n        start_from_state() {");
    assert_contains_all(
        &start,
        &[
            "          front_end_threads=8 &&\n",
            "printf '#!/bin/bash\\n%s\\nRUSTC_BOOTSTRAP=1 exec timeout --signal=KILL 240 \"$@\" -Zthreads=%s -Zallow-features= -Fstable-features -Ccodegen-units=4000%s\\n' \\\n              \"$same_crate\" \"$front_end_threads\" \"$own_generics\" > \"$RUNNER_TEMP/rustc-parallel\" &&\n",
            // Main's builds from nothing go on without it.
            "          own_generics= && same_crate= &&\n          if [ \"$CARGO_INCREMENTAL\" = 1 ]; then\n            own_generics=' -Zshare-generics=no' &&\n            same_crate='set -o pipefail; id=",
        ],
    );
    let clippy = read(".github/actions/rust-clippy/action.yaml");
    assert!(clippy.contains(
        "            RUSTC_BOOTSTRAP=1 exec \"$@\" -Zthreads=8 -Zallow-features= -Fstable-features ;;\n"
    ));
    assert!(clippy.contains("timeout --signal=KILL 300 \"${checks[@]}\"\n"));
    // The build after two red ones ships nothing either.
    let (before, after) = action.split_once("        only_warn_of_lints() {\n").expect("function");
    let (_, after) = after.split_once("\n        }\n").expect("function");
    let others = [before, after].concat();
    // Both refuse each `#![feature]`, as the ordinary compiler does, also one with an
    // `allow(stable_features)` beside it.
    for word in [
        "RUSTC_BOOTSTRAP=",
        "-Zthreads",
        " -Zallow-features= -Fstable-features ",
    ] {
        assert_eq!(others.matches(word).count(), 1);
        assert_eq!(clippy.matches(word).count(), 1);
    }
    // The larch that runs /release stays on the operator's Mac.
    let makefile = read("Makefile");
    let (before, after) = makefile.split_once("\nrelease-driver:\n").expect("recipe");
    let (driver, after) = after.split_once("\n\n").expect("end of the recipe");
    assert!(driver.contains(
        "RUSTC_BOOTSTRAP=1 exec perl -e \"alarm shift; exec @ARGV or exit 126\" 240 \"$$@\" -Zthreads=8 -Zallow-features= -Fstable-features'"
    ));
    for word in ["RUSTC_BOOTSTRAP", "-Zthreads", "-Zshare-generics"] {
        assert!(!before.contains(word) && !after.contains(word), "Makefile: {word}");
    }
    for other in [
        ".cargo/config.toml",
        ".github/workflows/rust-release-assets.yaml",
        AFTER_MERGE,
        PLAIN_LARCH,
    ] {
        let text = read(other);
        for word in ["RUSTC_BOOTSTRAP", "-Zthreads", "-Zshare-generics"] {
            assert!(!text.contains(word), "{other}: {word}");
        }
    }
}

/// Runs the step of the rust-clippy action in `root` with a `make` that fails as
/// often as told, and gives its success and what each run of `make` saw. That
/// `make` starts Clippy's driver as Cargo does, which writes its arguments to
/// `driver` and leaves something in the incremental folder.
fn clippy_runs(
    root: &Path,
    publish: bool,
    with_state: bool,
    failures: usize,
) -> (bool, Vec<String>) {
    let bin = root.join("bin");
    fs::create_dir(&bin).expect("bin");
    if with_state {
        fs::create_dir_all(root.join(".cache/larch-compile-state/incremental/old")).expect("state");
    }
    larch_test_support::write_program(
        &bin.join("make"),
        &format!(
            "#!/bin/bash\necho \"$CARGO_INCREMENTAL ${{RUSTC_WRAPPER:+parallel }}$(ls target/debug/incremental 2>/dev/null || true)\" >> runs\n\
             $RUSTC_WRAPPER bin/clippy-driver rustc\n\
             [ \"$(wc -l < runs)\" -gt {failures} ] || {{ cat message; exit 1; }}\n"
        ),
    );
    larch_test_support::write_program(
        &bin.join("cargo"),
        "#!/bin/bash\n[ \"$1\" = clippy ] && echo \"$CARGO_BUILD_WARNINGS $*\" >> shown && exit 0\n[ \"$*\" = 'clean --workspace' ]\n",
    );
    larch_test_support::write_program(
        &bin.join("clippy-driver"),
        "#!/bin/bash\necho \"${RUSTC_BOOTSTRAP-stable} $*\" >> driver\n\
         [ -f target ] || { mkdir -p target/debug/incremental && echo new > target/debug/incremental/new; }\n",
    );
    // macOS has none.
    larch_test_support::write_program(&bin.join("timeout"), "#!/bin/bash\nshift 2\nexec \"$@\"\n");
    let path = std::env::var_os("PATH").expect("PATH");
    let paths = std::iter::once(bin).chain(std::env::split_paths(&path));
    let script = step_script(
        ".github/actions/rust-clippy/action.yaml",
        "Check the formatting and run Clippy",
    );
    let output = isolated("bash", root)
        .args(["-c", &script])
        .current_dir(root)
        .env("PATH", std::env::join_paths(paths).expect("PATH"))
        .env("HOME", root)
        .env("RUNNER_TEMP", root)
        .env("PUBLISH_STATE", publish.to_string())
        .env("CARGO_INCREMENTAL", "0")
        .output()
        .expect("run Clippy step");
    let runs = fs::read_to_string(root.join("runs")).expect("runs");
    (
        output.status.success(),
        runs.lines().map(|run| run.trim_end().to_owned()).collect(),
    )
}

/// A build that only passed with lints as warnings lets the tests run, and stays red.
#[test]
fn a_build_with_a_lint_runs_the_tests_and_stays_red() {
    let action = read(".github/actions/rust-coverage/action.yaml");
    assert_contains_all(
        &action,
        &[
            "    value: ${{ steps.phases.outputs.lints }}\n",
            "    - name: Run Rust coverage phases\n      id: phases\n",
            "            { compile || { only_warn_of_lints && compile; }; }\n",
            "              { RUSTDOC=true doctests || { only_warn_of_lints && RUSTDOC=true doctests; }; }; }; }\n",
        ],
    );
    assert_eq!(action.matches("--cap-lints").count(), 1);
    let (_, function) = action.split_once("        only_warn_of_lints() {\n").expect("function");
    let (function, _) = function.split_once("\n        }\n").expect("function");
    let root = tempfile::tempdir().expect("directory");
    for (may_warn, code) in [("true", 0), ("false", 1)] {
        let script = format!("f() {{\n{function}\n}}\nf && \"$RUSTC_WORKSPACE_WRAPPER\" echo a");
        let output = isolated("bash", root.path())
            .args(["-c", &script])
            .env("RUNNER_TEMP", root.path())
            .env("GITHUB_OUTPUT", root.path().join("output"))
            .env("COVERAGE_LINTS_MAY_WARN", may_warn)
            .output()
            .expect("run it");
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let said = String::from_utf8_lossy(&output.stdout);
        let compiled = said.ends_with("a -Zthreads=8 -Zallow-features= --cap-lints=warn\n");
        assert_eq!(compiled, code == 0, "{said}");
    }
    let output = fs::read_to_string(root.path().join("output")).expect("output");
    assert_eq!(output, "lints=true\n");
    assert_contains_all(
        &read(".github/workflows/rust-coverage-build.yaml"),
        &[
            "        value: ${{ jobs.build.outputs.lints }}\n",
            "      lints: ${{ steps.coverage.outputs.lints }}\n",
            "      - uses: ./.github/actions/rust-coverage\n        id: coverage\n",
            "      COVERAGE_LINTS_MAY_WARN: ${{ !inputs.from-nothing }}\n",
        ],
    );
    assert_contains_all(
        &section(&read(".github/workflows/ci.yaml"), "\n  rust-coverage:"),
        &["        if: ${{ !cancelled() && contains(needs.*.outputs.lints, 'true') }}\n"],
    );
}

/// What Clippy finds stays red, and a good change doesn't turn red by the state.
#[test]
fn clippy_checks_again_from_nothing_after_a_failure() {
    let runs = |with_state, failures| {
        let root = tempfile::tempdir().expect("directory");
        let runs = clippy_runs(root.path(), false, with_state, failures);
        let driver = fs::read_to_string(root.path().join("driver")).expect("driver");
        let parallel = "1 rustc -Zthreads=8 -Zallow-features= -Fstable-features";
        let expected = [parallel, "stable rustc"];
        assert_eq!(driver.lines().collect::<Vec<_>>(), expected[..runs.1.len()]);
        runs
    };
    assert_eq!(runs(true, 0), (true, vec!["1 parallel old".into()]));
    assert_eq!(runs(false, 0), (true, vec!["0 parallel".into()]));
    let twice = vec!["1 parallel old".into(), "0".into()];
    assert_eq!(runs(true, 1), (true, twice.clone()));
    assert_eq!(runs(true, 2), (false, twice));

    // A state that can't be moved to its place, since a file is in the way.
    let root = tempfile::tempdir().expect("directory");
    fs::write(root.path().join("target"), "").expect("file");
    let (_, seen) = clippy_runs(root.path(), false, true, 0);
    assert_eq!(seen, ["0"]);
}

/// A lint in a library keeps what uses it from being checked, so CI shows the lints of
/// that too. What Clippy says of a green change doesn't depend on it.
#[test]
fn a_red_clippy_also_checks_what_uses_a_library_with_a_lint() {
    let shown = |failures, target: &str| {
        let root = tempfile::tempdir().expect("directory");
        let message = format!("error: could not compile `a` ({target}) due to 1 previous error\n");
        fs::write(root.path().join("message"), message).expect("message");
        let (green, _) = clippy_runs(root.path(), false, true, failures);
        assert_eq!(green, failures < 2);
        fs::read_to_string(root.path().join("shown")).ok()
    };
    let all = "deny clippy --workspace --all-targets --all-features --locked --keep-going -- --cap-lints warn\n";
    assert_eq!(shown(2, "lib").as_deref(), Some(all));
    assert_eq!(shown(2, "test \"integration\""), None);
    assert_eq!(shown(1, "lib"), None);
}

/// Runs a wrapper of `root` as Cargo does, with `program` for the compiler, and gives
/// the identity that the crate gets. `hash` is what Cargo makes from the version,
/// among other things.
fn crate_identity(
    root: &Path,
    (wrapper, incremental): (&str, &str),
    program: &str,
    arguments: &str,
    hash: &str,
) -> Option<String> {
    let path = std::env::var_os("PATH").expect("PATH");
    let paths = std::iter::once(root.join("bin")).chain(std::env::split_paths(&path));
    let library = format!("metadata=/deps/{hash}/out/libmetadata-{hash}.rmeta");
    let output = isolated("bash", root)
        .arg(root.join(wrapper))
        .arg(root.join("bin").join(program))
        .args(arguments.split(' '))
        .args(["-C", &format!("metadata={hash}")])
        .args(["-C", &format!("extra-filename=-{hash}")])
        .args(["--extern", &library])
        .env("PATH", std::env::join_paths(paths).expect("PATH"))
        .env("CARGO_INCREMENTAL", incremental)
        .output()
        .expect("run the wrapper");
    if !output.status.success() {
        return None;
    }
    let output = String::from_utf8(output.stdout).expect("text");
    // Cargo looks for the files under the names that it chose.
    assert!(output.contains(&format!("\nextra-filename=-{hash}\n")));
    assert!(output.contains(&format!("\n{library}\n")));
    let (_, identity) = output.split_once("\n-C\nmetadata=").expect("metadata");
    Some(identity.lines().next().expect("identity").to_owned())
}

/// A release changes only larch's version. Cargo's hashes follow it, and rustc would
/// find nothing under the names that it gives its memory of each crate.
#[test]
fn a_crate_keeps_its_identity_when_only_its_version_changes() {
    let root = tempfile::tempdir().expect("directory");
    let root = root.path();
    let bin = root.join("bin");
    fs::create_dir(&bin).expect("bin");
    for program in ["clippy-driver", "rustc"] {
        let print = "#!/bin/bash\nprintf '%s\\n' \"$@\"\n";
        larch_test_support::write_program(&bin.join(program), print);
    }
    // macOS has none.
    larch_test_support::write_program(&bin.join("timeout"), "#!/bin/bash\nshift 2\nexec \"$@\"\n");

    let clippy = read(".github/actions/rust-clippy/action.yaml").replace("\n        ", "\n");
    let (_, clippy) = clippy.split_once("<<'WRAPPER'\n").expect("wrapper");
    let (clippy, _) = clippy.split_once("\nWRAPPER\n").expect("its end");
    fs::write(root.join("clippy"), clippy).expect("wrapper");
    let build = step_script(
        ".github/actions/rust-coverage/action.yaml",
        "Run Rust coverage phases",
    );
    let (_, build) = build.split_once("\nstart_from_state() {\n").expect("start");
    let (build, _) = build.split_once("\n}\n").expect("its end");
    for incremental in ["0", "1"] {
        let status = isolated("bash", root)
            .args(["-c", build])
            .env("HOME", root)
            .env("RUNNER_TEMP", root)
            .env("CARGO_INCREMENTAL", incremental)
            .status();
        assert!(status.expect("make the wrapper").success());
        fs::rename(
            root.join("rustc-parallel"),
            root.join(format!("build{incremental}")),
        )
        .expect("rename");
    }

    let (old, new) = ("0123456789abcdef", "fedcba9876543210");
    let library = "--crate-name larch_core --cfg a";
    for wrapper in ["clippy", "build1"] {
        let identity = |arguments: &str, hash| {
            crate_identity(root, (wrapper, "1"), "clippy-driver", arguments, hash)
        };
        let known = identity(library, old).expect("identity");
        assert_eq!(Some(&known), identity(library, new).as_ref());
        assert_eq!(known.len(), 16);
        for other in [
            "--crate-name larch_lint --cfg a",
            "--crate-name larch_core --cfg b",
            "--crate-name larch_core --cfg a --test",
            "--crate-name larch_core --cfg a -Copt-level=1",
        ] {
            assert_ne!(known, identity(other, old).expect("identity"), "{other}");
        }
        // Only Cargo's hashes are taken out.
        let named = ["0123456789abcdef", "fedcba9876543210"].map(|name| {
            let arguments = format!("--crate-name larch_core --cfg feature=\"{name}\"");
            identity(&arguments, old).expect("identity")
        });
        assert_ne!(named[0], named[1]);
    }
    // rustc hears of one folder and one name for both versions, and Cargo finds the
    // files of each under its own, the library's before the compiler ends.
    let writes = "#!/bin/bash\nset -e; printf '%s\\n' \"$@\"; own=\"${7#extra-filename=}\"\n\
        for file in liblarch_core@.rmeta liblarch_core@.rlib larch_core@ larch_core@.d; do\n\
        printf '%s' \"$VERSION\" > \"$9/${file/@/$own}\"\n\
        test \"$(cat \"$9/${file/@/-$VERSION}\")\" = \"$VERSION\"\ndone\n";
    larch_test_support::write_program(&bin.join("writes"), writes);
    let folder = |hash: &str| root.join("deps/larch-core").join(hash).join("out");
    let told = [old, new].map(|hash| {
        fs::create_dir_all(folder(hash)).expect("folder");
        let output = isolated("bash", root)
            .arg(root.join("build1"))
            .arg(bin.join("writes"))
            .args(["--crate-name", "larch_core", "--test", "-C"])
            .args([&format!("metadata={hash}"), "-C"])
            .args([&format!("extra-filename=-{hash}"), "--out-dir"])
            .arg(folder(hash))
            .env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").expect("PATH")))
            .env("VERSION", hash)
            .output()
            .expect("run the wrapper");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).expect("text")
    });
    assert_eq!(told[0], told[1]);
    assert!(!told[0].contains(old), "{}", told[0]);
    for hash in [old, new] {
        for (before, after) in [("lib", ".rmeta"), ("lib", ".rlib"), ("", ""), ("", ".d")] {
            let file = folder(hash).join(format!("{before}larch_core-{hash}{after}"));
            assert_eq!(fs::read_to_string(file).expect("Cargo's name"), hash);
        }
    }
    // A build that neither saves nor reads a state compiles as Cargo says, and so do
    // the crates that Clippy doesn't check.
    for (wrapper, incremental, program) in [
        ("clippy", "0", "clippy-driver"),
        ("build0", "0", "clippy-driver"),
        ("clippy", "1", "rustc"),
    ] {
        let kept = crate_identity(root, (wrapper, incremental), program, library, old);
        assert_eq!(kept.as_deref(), Some(old), "{wrapper} {program}");
    }
    // Crates must not share one identity because no hash could be made.
    larch_test_support::write_program(&bin.join("sha256sum"), "#!/bin/bash\nexit 1\n");
    for wrapper in ["clippy", "build1"] {
        let none = crate_identity(root, (wrapper, "1"), "clippy-driver", library, old);
        assert_eq!(none, None);
    }
}

/// The state that main saves holds nothing but what rustc remembers, and a pull
/// request's check starts from it with the same flags and settings.
#[test]
fn clippy_starts_from_the_state_that_main_published() {
    let main = tempfile::tempdir().expect("directory");
    let published = clippy_runs(main.path(), true, false, 0);
    assert_eq!(published, (true, vec!["1 parallel".into()]));
    let state = main.path().join(".cache/larch-compile-state");
    let mut names: Vec<_> = fs::read_dir(&state)
        .expect("state")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["SHA256SUMS", "incremental"]);

    let pull = tempfile::tempdir().expect("directory");
    fs::create_dir(pull.path().join(".cache")).expect("cache");
    fs::rename(&state, pull.path().join(".cache/larch-compile-state")).expect("restore");
    let whole = step_script(
        ".github/actions/check-compile-state/action.yaml",
        "Remove a compile state that is not whole",
    );
    let check = isolated("bash", pull.path())
        .args(["-c", &whole])
        .env("HOME", pull.path())
        .status();
    assert!(check.expect("check").success());
    let checked = clippy_runs(pull.path(), false, false, 0);
    assert_eq!(checked, (true, vec!["1 parallel new".into()]));
    let driver = |root: &Path| fs::read_to_string(root.join("driver")).expect("driver");
    assert_eq!(driver(main.path()), driver(pull.path()));
    // One action holds the settings of both.
    assert_contains_all(
        &read(".github/actions/rust-clippy/action.yaml"),
        &[
            "        CARGO_PROFILE_DEV_DEBUG: \"0\"\n        CARGO_PROFILE_TEST_DEBUG: \"0\"\n",
            "        unset CARGO_PROFILE_TEST_OPT_LEVEL\n",
        ],
    );
}

/// A build must not start from a state that lacks a file, or has a changed or an
/// unknown one, wherever in the list of the checksums it is.
#[test]
fn a_compile_state_that_is_not_whole_is_removed() {
    let script = step_script(
        ".github/actions/check-compile-state/action.yaml",
        "Remove a compile state that is not whole",
    );
    let kept = |files: u32, damage: &str| {
        let home = tempfile::tempdir().expect("directory");
        let state = home.path().join(".cache/larch-compile-state");
        fs::create_dir_all(state.join("incremental")).expect("state");
        let files_and_sums = "for ((i = 1; i <= $1; i++)); do echo $i > \"incremental/a $i\"; done
            sha256sum incremental/* > SHA256SUMS";
        let status = isolated("bash", &state)
            .args(["-ec", &format!("{files_and_sums}\n{damage}"), "bash", &files.to_string()])
            .status();
        assert!(status.expect("state").success());
        let check = isolated("bash", home.path())
            .args(["-c", &script])
            .env("HOME", home.path())
            .status();
        assert!(check.expect("check").success());
        state.exists()
    };
    assert!(kept(3, ""));
    // One process checks a hundred files. This fault is not in the last one's.
    assert!(!kept(101, "echo x > 'incremental/a 1'"));
    for damage in [
        "echo x > 'incremental/a 1'",
        "echo x > 'incremental/a 3'",
        "rm 'incremental/a 3'",
        "echo x > incremental/new",
        "rm SHA256SUMS",
    ] {
        assert!(!kept(3, damage), "{damage}");
    }
}

/// rustc uses main's compile state only for a build with the same settings.
#[test]
fn main_alone_saves_its_compile_state_and_compiles_like_a_pull_request() {
    let state = read(".github/workflows/main-compile-state.yaml");
    assert_contains_all(
        &state,
        &[
            "on:\n  push:\n    branches:\n      - main\n    # What",
            "if: steps.saved.outputs.cache-hit != 'true' && steps.check.outputs.cache-hit != 'true'\n",
            "cancel-in-progress: false\n",
            "permissions:\n  contents: read\n",
            "    if: github.ref == 'refs/heads/main'\n",
            "if: github.ref == 'refs/heads/main' && (steps.build.outcome == 'success' || steps.clippy.outcome == 'success')\n        uses: actions/cache/save@",
            // Post-merge checks read every run of a push to main.
            "        timeout-minutes: 15\n        continue-on-error: true\n",
        ],
    );
    assert_eq!(state.matches("actions/cache/save@").count(), 1);
    assert!(!state.contains("permissions:\n      ") && !state.contains("secrets."));
    let settings = |text: &str| {
        text.lines()
            .filter(|line| line.find(|letter| letter != ' ') == Some(6) && line.contains(": \""))
            .filter(|line| !line.contains("CARGO_INCREMENTAL") && !line.contains("_CACHE_ENABLED"))
            .filter(|line| !line.contains("COVERAGE_PUBLISH_STATE"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let build = settings(&read(COVERAGE_BUILD));
    assert!(build.len() > 15);
    assert_eq!(settings(&state), build);
}

#[test]
fn only_the_main_publisher_saves_rust_dependency_caches() {
    let ci = [
        ".github/workflows/ci.yaml",
        AFTER_MERGE,
        COVERAGE_BUILD,
        FROM_NOTHING,
        PLAIN_LARCH,
        SHARD_TESTS,
    ]
    .map(read)
    .concat();
    let publisher = read(".github/workflows/main-cache-publication.yaml");
    // Merges come faster than a new cache is made.
    assert!(publisher.contains("  cancel-in-progress: false\n"));
    let coverage_action = read(".github/actions/rust-coverage/action.yaml");

    // Validation restores caches and never writes one.
    assert!(!ci.contains("actions/cache/save@"));
    assert!(!ci.contains("uses: actions/cache@"));
    assert!(!ci.contains("COVERAGE_TARGET_CACHE_PUBLICATION: \"main-push\""));
    let save = coverage_action
        .split("\n    - name: ")
        .find(|step| step.contains("actions/cache/save@"))
        .expect("coverage cache save step");
    assert_eq!(coverage_action.matches("actions/cache/save@").count(), 1);
    // What they start from an older cache is not saved either.
    for path in ["restore-rust-lint-deps", "rust-clippy", "rust-coverage"] {
        let action = read(&format!(".github/actions/{path}/action.yaml"));
        let restores = action.matches("actions/cache/restore@").count();
        let saves = usize::from(path == "rust-coverage");
        let uses = action.matches("actions/cache").count();
        assert_eq!(uses, restores + saves, "{path}");
    }
    // The fallback is always the one of main-cache-keys, or none.
    let restore = read(".github/actions/restore-rust-lint-deps/action.yaml");
    assert!(restore.contains("        restore-keys: ${{ inputs.fallback-key }}\n"));
    let state = read(".github/workflows/main-compile-state.yaml");
    assert_contains_all(
        &state,
        &[
            "          fallback-key: ${{ steps.main-cache-keys.outputs.rust-lint-deps-fallback }}\n",
            "          COVERAGE_TARGET_CACHE_FALLBACK_KEY: ${{ steps.main-cache-keys.outputs.coverage-target-fallback }}\n",
        ],
    );
    assert_contains_all(
        save,
        &[
            "github.ref == 'refs/heads/main' &&",
            "env.COVERAGE_TARGET_CACHE_PUBLICATION == 'main-push' && (github.event_name == 'push' ||",
        ],
    );

    // Each producer passes admission, compiles only on a miss, prunes the
    // workspace, saves the exact key, and never starts from an older cache.
    let publisher_jobs = jobs(&publisher);
    let producer = |id: &str| {
        let (_, job) = publisher_jobs
            .iter()
            .find(|(job_id, _)| job_id == id)
            .unwrap_or_else(|| panic!("missing publisher job {id}"));
        assert_contains_all(
            job,
            &[
                "needs: [main-cache-admission, main-cache-production-path]",
                "if: needs.main-cache-production-path.outputs.merge-queue == 'false'",
                "    permissions:\n      contents: read\n    ",
                "actions/checkout@8e8c483db84b4bee98b60c0593521ed34d9990e8",
                "persist-credentials: false",
                "lookup-only: true",
            ],
        );
        job.clone()
    };
    let lint = producer("main-cache-rust-lint-deps");
    let mut rest = lint.as_str();
    for step in [
        "if: steps.rust-lint-deps-cache.outputs.cache-hit != 'true'",
        "make rust-clippy",
        "cargo build --locked --package larch-cli --bin larch",
        "cargo clean --workspace",
        "if: success() && steps.rust-lint-deps-cache.outputs.cache-hit != 'true'",
        "uses: actions/cache/save@",
        "path: target/debug",
        "key: ${{ steps.main-cache-keys.outputs.rust-lint-deps }}",
    ] {
        rest = rest
            .split_once(step)
            .unwrap_or_else(|| panic!("missing or misplaced {step:?}"))
            .1;
    }
    assert_contains_all(
        &producer("main-cache-coverage-target"),
        &[
            "uses: ./.github/actions/rust-coverage\n        if: steps.coverage-target-cache.outputs.cache-hit != 'true'",
            "RUST_COVERAGE_EXECUTION_ROLE: dependencies",
            "COVERAGE_TARGET_CACHE_PUBLICATION: \"main-push\"",
            "COVERAGE_TARGET_CACHE_KEY: ${{ steps.main-cache-keys.outputs.coverage-target }}",
            COVERAGE_CACHE_LIMIT,
        ],
    );
    assert!(!publisher.contains("restore-keys"));
    assert!(!publisher.contains("FALLBACK_KEY"));
}

#[test]
fn rust_dependency_cache_consumers_match_the_published_profile() {
    let mut ci_jobs = jobs(&read(".github/workflows/ci.yaml"));
    ci_jobs.extend(jobs(&read(AFTER_MERGE)));
    ci_jobs.extend(jobs(&read(PLAIN_LARCH)));
    let coverage_builds = jobs(&read(COVERAGE_BUILD));
    let consumers = ci_jobs
        .iter()
        .filter(|(_, job)| job.contains("uses: ./.github/actions/restore-rust-lint-deps"))
        .map(|(id, job)| {
            // Cargo ignores dependencies that were built with another profile.
            assert_contains_all(
                job,
                &[
                    "    runs-on: ubuntu-24.04\n",
                    "\n      CARGO_INCREMENTAL: \"0\"\n",
                    "\n      CARGO_PROFILE_DEV_DEBUG: \"0\"\n",
                    "\n      CARGO_PROFILE_TEST_DEBUG: \"0\"\n",
                    "key: ${{ steps.main-cache-keys.outputs.rust-lint-deps }}",
                    "fallback-key: ${{ steps.main-cache-keys.outputs.rust-lint-deps-fallback }}",
                ],
            );
            id.as_str()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        consumers,
        [
            "rust-lint",
            "rust-lint",
            "build",
            "prompt-text",
            "rust-lint"
        ]
    );
    for id in ["rust-full-cache-candidates", "build"] {
        // plain-larch.yaml has a `build` too.
        let (_, job) = coverage_builds
            .iter()
            .chain(&ci_jobs)
            .find(|(job_id, _)| job_id == id)
            .unwrap_or_else(|| panic!("missing job {id}"));
        assert_contains_all(
            job,
            &[
                COVERAGE_CACHE_LIMIT,
                "COVERAGE_TARGET_CACHE_KEY: ${{ steps.main-cache-keys.outputs.coverage-target }}",
                "COVERAGE_TARGET_CACHE_FALLBACK_KEY: ${{ steps.main-cache-keys.outputs.coverage-target-fallback }}",
            ],
        );
    }

    // The shards run setup-python, which exports a PKG_CONFIG_PATH that the
    // publisher does not have. aws-lc-sys and its dependents rebuild when it
    // differs, so no Cargo command may see it.
    let action = read(".github/actions/rust-coverage/action.yaml");
    // An unset reaches no other step, so look at this step alone.
    let compile = action
        .split_once("\n    - name: Run Rust coverage phases\n")
        .and_then(|(_, rest)| rest.split("\n    - ").next())
        .expect("coverage phases step");
    let (before, after) = compile
        .split_once("\n        unset PKG_CONFIG_PATH\n")
        .expect("coverage phases must drop PKG_CONFIG_PATH");
    assert!(!before.contains("cargo "), "a Cargo command runs too early");
    assert_contains_all(
        after,
        &[
            "cargo nextest run --workspace",
            "cargo build --locked --package larch-cli",
            // A red shard names all its failing tests, not only the first.
            "cargo llvm-cov nextest --no-report --no-fail-fast",
        ],
    );
    // Tests that share coverage files keep the report from reading one file
    // for each process.
    assert_contains_all(
        before,
        &["\n        LLVM_PROFILE_FILE_NAME: larch-%4m.profraw\n"],
    );

    // One reviewed size limit covers every producer.
    assert!(read(".github/main-cache-inventory.json").contains("\"maximum_bytes\": 2000000000"));
    assert!(
        read(".github/workflows/main-cache-publication.yaml")
            .contains("--maximum-bytes 2000000000")
    );
}

#[test]
fn failed_rust_dependency_restores_only_cost_time() {
    assert!(
        read(".github/workflows/ci.yaml").contains("\n  SEGMENT_DOWNLOAD_TIMEOUT_MINS: \"2\"\n")
    );
    assert_contains_all(
        &read(".github/actions/restore-rust-lint-deps/action.yaml"),
        &[
            "if: steps.restore.outputs.cache-matched-key == ''",
            "run: rm -rf target/debug",
        ],
    );
    assert_contains_all(
        &read(".github/actions/rust-coverage/action.yaml"),
        &[
            "restore-keys: ${{ env.COVERAGE_TARGET_CACHE_FALLBACK_KEY }}",
            "rm -rf \"$GITHUB_WORKSPACE/target/llvm-cov-target\"",
        ],
    );
}

/// Runs the key script of the action against a small workspace.
fn cache_keys(event: &str, version_line: &str, serde: &str) -> (Vec<String>, Vec<String>) {
    // An event, and the workflow that it started.
    let (event, workflow) = event.split_once(' ').unwrap_or((event, "CI"));
    let action = read(".github/actions/main-cache-keys/action.yaml");
    // Its outputs are those of the script and nothing else.
    for name in [
        "rust-lint-deps",
        "rust-lint-deps-fallback",
        "coverage-target",
        "coverage-target-fallback",
    ] {
        let output = section(&action, &format!("\n  {name}:\n"));
        let value = format!("    value: ${{{{ steps.keys.outputs.{name} }}}}");
        assert_eq!(output.lines().nth(1), Some(value.as_str()));
    }
    let (_, script) = action.split_once("      run: |\n").expect("key script");
    let script = script
        .lines()
        .map(|line| line.strip_prefix("        ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
        .replace("${{ inputs.cargo-incremental }}", "0")
        .replace("${{ inputs.cargo-profile-test-debug }}", "0")
        .replace("${{ inputs.cargo-profile-test-opt-level }}", "0")
        .replace("${{ inputs.", "")
        .replace(" }}", "");
    let workspace = tempfile::tempdir().expect("workspace");
    let version = version_line.split('"').nth(1).unwrap_or_default();
    let write = |path: &str, contents: &str| {
        let path = workspace.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("create directory");
        fs::write(path, contents).expect("write fixture");
    };
    write(
        "Cargo.toml",
        &format!(
            "[workspace.package]\n{version_line}\n[workspace.dependencies]\nlarch-core = {{ version = \"={version}\" }}\n"
        ),
    );
    write(
        "Cargo.lock",
        &format!(
            "name = \"larch-core\"\nversion = \"{version}\"\n\nname = \"serde\"\nversion = \"{serde}\"\n"
        ),
    );
    write("rust-toolchain.toml", "channel\n");
    write("crates/larch-core/Cargo.toml", "version.workspace = true\n");
    let output = workspace.path().join("output");
    let mut command = std::process::Command::new("bash");
    command
        .args(["-c", &script])
        .current_dir(workspace.path())
        .env("GITHUB_EVENT_NAME", event)
        .env("GITHUB_WORKFLOW", workflow)
        .env("GITHUB_OUTPUT", &output)
        .env("RUNNER_OS", "Linux")
        .env("RUNNER_ARCH", "X64");
    for name in [
        "AGENT_LINT_VERSION",
        "AGNIX_VERSION",
        "CARGO_INPUTS_HASH",
        "CODEQL_HASH",
        "GITLEAKS_BINARY_SHA256",
        "GITLEAKS_VERSION",
        "PIP_AGENT_LINTERS_HASH",
        "PIP_LINT_HASH",
        "PIP_SHELLCHECK_HASH",
        "PRE_COMMIT_HASH",
        "RUST_POLICY_HASH",
        "RUST_TOOLCHAIN_HASH",
    ] {
        command.env(name, "0a1b");
    }
    let result = command.output().expect("run key script");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = fs::read_to_string(output).expect("read keys");
    let values = |suffix: &str| {
        ["rust-lint-deps", "coverage-target"]
            .map(|name| {
                output
                    .lines()
                    .find_map(|line| line.strip_prefix(&format!("{name}{suffix}=")))
                    .unwrap_or_else(|| panic!("missing {name}{suffix}"))
                    .to_owned()
            })
            .to_vec()
    };
    (values(""), values("-fallback"))
}

#[test]
fn dependency_cache_keys_ignore_releases_and_fall_back_only_for_pull_requests_and_main() {
    let (keys, fallbacks) = cache_keys("pull_request", "version = \"59.0.0\"", "1.0.229");
    let (released, _) = cache_keys("pull_request", "version = \"59.1.0\"", "1.0.229");
    let (updated, _) = cache_keys("pull_request", "version = \"59.0.0\"", "1.0.230");
    assert_eq!(keys, released);
    // Valid manifests that the script cannot normalize still produce keys.
    let (commented, _) = cache_keys("pull_request", "version = \"59.0.0\" # release", "1.0.229");
    let (spaced, _) = cache_keys("pull_request", "version  =  \"59.0.0\"", "1.0.229");
    assert!(!commented.contains(&keys[0]) && !spaced.contains(&keys[0]));
    for ((key, fallback), updated) in keys.iter().zip(&fallbacks).zip(&updated) {
        assert_ne!(key, updated);
        // It is the whole key but for the digest of the manifests.
        let (all_but_digest, digest) = key.rsplit_once('-').expect("digest");
        assert_eq!(digest.len(), 64);
        assert_eq!(*fallback, format!("{all_but_digest}-"));
        assert!(updated.starts_with(fallback.as_str()));
    }
    // `CI` after a merge falls back as a pull request does.
    let main = cache_keys("push CI", "version = \"59.0.0\"", "1.0.229");
    assert_eq!(main, (keys.clone(), fallbacks));
    assert!(read(".github/workflows/ci.yaml").starts_with("name: CI\n"));
    // What checks main from nothing, publishes a cache or stages one does not.
    let name = |path: &str| {
        let text = read(path);
        let line = text.lines().find_map(|line| line.strip_prefix("name: "));
        line.expect("name").to_owned()
    };
    let publisher = name(".github/workflows/main-cache-publication.yaml");
    let state = name(".github/workflows/main-compile-state.yaml");
    for event in [
        format!("push {}", name(FROM_NOTHING)),
        format!("push {publisher}"),
        format!("push {state}"),
        "merge_group CI".to_owned(),
        "workflow_dispatch CI".to_owned(),
    ] {
        let (exact, fallbacks) = cache_keys(&event, "version = \"59.0.0\"", "1.0.229");
        assert_eq!(exact, keys);
        assert!(fallbacks.iter().all(String::is_empty), "{event}");
    }
}

/// The script of a named step of a workflow or an action.
fn step_script(path: &str, name: &str) -> String {
    let source = read(path);
    let (_, step) = source
        .split_once(&format!("- name: {name}\n"))
        .unwrap_or_else(|| panic!("missing step {name:?}"));
    let (_, script) = step.split_once(" run: |\n").expect("step script");
    let indent = script.len() - script.trim_start().len();
    script
        .lines()
        .map_while(|line| {
            if line.is_empty() {
                return Some(line);
            }
            line.get(..indent)
                .filter(|start| start.trim().is_empty())
                .map(|_| &line[indent..])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn isolated(program: &str, directory: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command
        .current_dir(directory)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = isolated("git", directory)
        .args(arguments)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("UTF-8")
        .trim()
        .to_owned()
}

/// A bare repository made from one `git fast-import` stream.
fn import(directory: &Path, stream: &str) {
    git(directory, &["init", "--quiet", "--bare", "."]);
    fs::write(directory.join("stream"), stream).expect("write stream");
    let status = isolated("git", directory)
        .args(["fast-import", "--quiet"])
        .stdin(fs::File::open(directory.join("stream")).expect("open stream"))
        .status()
        .expect("run git fast-import");
    assert!(status.success());
}

/// One commit of a `git fast-import` stream. `body` holds parents and files.
fn commit(reference: &str, mark: usize, body: &str) -> String {
    format!(
        "commit {reference}\nmark :{mark}\ncommitter T <t@example.com> {} +0000\ndata 1\nc\n{body}\n",
        1_700_000_000 + mark
    )
}

fn file(name: &str, contents: &str) -> String {
    format!(
        "M 100644 inline {name}\ndata {}\n{contents}\n",
        contents.len()
    )
}

/// Runs the step that finds the first commit gitleaks scans.
fn gitleaks_base(repository: &Path) -> Option<String> {
    let output = tempfile::NamedTempFile::new().expect("output file");
    let status = isolated("bash", repository)
        .args([
            "-c",
            &step_script(
                ".github/actions/pull-request-history/action.yaml",
                "Find the history base",
            ),
        ])
        .env("GITHUB_OUTPUT", output.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("run base step");
    let output = fs::read_to_string(output.path()).expect("read output");
    let base = output.strip_prefix("base=").map(|base| base.trim().into());
    assert_eq!(status.success(), base.is_some());
    base
}

#[test]
fn gitleaks_scans_from_the_merge_base_or_else_the_parent() {
    let temporary = tempfile::tempdir().expect("repository");
    let repository = temporary.path();
    let main = "refs/remotes/origin/main";
    import(
        repository,
        &[
            commit("refs/heads/work", 1, &file("a", "1")),
            commit("refs/heads/work", 2, &file("a", "2")),
            commit("refs/heads/work", 3, &file("a", "3")),
            commit("refs/heads/other", 4, &file("a", "4")),
        ]
        .concat(),
    );
    git(repository, &["symbolic-ref", "HEAD", "refs/heads/work"]);
    let commits = git(repository, &["rev-list", "work"]);
    let commits = commits.lines().collect::<Vec<_>>();
    let parent = Some(commits[1].to_owned());

    assert_eq!(gitleaks_base(repository), parent, "no main");
    git(repository, &["update-ref", main, commits[2]]);
    assert_eq!(gitleaks_base(repository), Some(commits[2].to_owned()));
    git(repository, &["update-ref", main, "other"]);
    assert_eq!(gitleaks_base(repository), parent, "unrelated main");
    let blob = git(repository, &["rev-parse", "work:a"]);
    git(repository, &["update-ref", main, &blob]);
    assert_eq!(gitleaks_base(repository), parent, "main is no commit");
    git(repository, &["symbolic-ref", "HEAD", "refs/heads/other"]);
    assert_eq!(gitleaks_base(repository), None, "no parent");
}

const PULL_REQUEST_MAIN: usize = 230;
const PULL_REQUEST_HEAD: &str = "refs/pull/1/head";

/// A pull request that starts at commit `fork` of main and holds secrets in its
/// first commit and in one that a later commit removes. With `update`, it also
/// merges main, alone and with another branch. Each merge adds a secret of its
/// own, which a later commit removes.
fn pull_request_stream(fork: usize, update: bool) -> String {
    let mut stream = (1..=PULL_REQUEST_MAIN)
        .map(|mark| commit("refs/heads/main", mark, &file("main", &mark.to_string())))
        .collect::<String>();
    stream += &commit(
        PULL_REQUEST_HEAD,
        1001,
        &format!("from :{fork}\n{}", file("first", "secret-first")),
    );
    stream += &commit(PULL_REQUEST_HEAD, 1002, &file("middle", "secret-middle"));
    stream += &commit(PULL_REQUEST_HEAD, 1003, "D middle\n");
    let updated = PULL_REQUEST_MAIN - 5;
    if update {
        stream += &commit(
            PULL_REQUEST_HEAD,
            1004,
            &format!(
                "merge :{updated}\n{}{}",
                file("main", &updated.to_string()),
                file("merged", "secret-merge")
            ),
        );
        stream += &commit(PULL_REQUEST_HEAD, 1005, "D merged\n");
        let other = format!("from :{fork}\n{}", file("other", "other"));
        stream += &commit("refs/heads/other", 1006, &other);
        stream += &commit(
            PULL_REQUEST_HEAD,
            1007,
            &format!(
                "merge :{}\nmerge :1006\n{}{}{}",
                updated + 1,
                file("main", &(updated + 1).to_string()),
                file("other", "other"),
                file("merged", "secret-octopus")
            ),
        );
        stream += &commit(PULL_REQUEST_HEAD, 1008, "D merged\n");
    }
    stream += &commit(PULL_REQUEST_HEAD, 1009, &file("last", "last"));
    stream += &commit(
        "refs/pull/1/merge",
        1010,
        &format!(
            "from :{PULL_REQUEST_MAIN}\nmerge :1009\n{}",
            file("first", "secret-first")
        ),
    );
    stream
}

/// What the history scan of the gitleaks job gives to `git log`, once a scan.
fn gitleaks_log_options(base: &str, head: &str) -> Vec<String> {
    step_script(".github/workflows/ci.yaml", "Scan git history")
        .lines()
        .filter_map(|line| line.strip_prefix("scan_history \"")?.strip_suffix("\" || red=1"))
        .map(|options| options.replace("${BASE}", base).replace("HEAD", head))
        .collect()
}

/// The secret scanners read `git log` of a range. Whatever a pull request adds
/// has to look there as it does in the full history.
#[test]
fn a_pull_request_checkout_shows_the_scanners_what_the_full_history_shows() {
    let ci = read(".github/workflows/ci.yaml");
    for (id, job) in jobs(&ci) {
        if ["gitleaks", "trufflehog"].contains(&id.as_str()) {
            assert_contains_all(
                &job,
                &[
                    "fetch-depth: ${{ github.event_name == 'pull_request' && 1 || 0 }}",
                    "uses: ./.github/actions/pull-request-history",
                ],
            );
        }
    }

    // The second pull request starts further back than the first fetch reaches.
    for (fork, shallow) in [(PULL_REQUEST_MAIN - 10, "true"), (PULL_REQUEST_MAIN - 110, "false")] {
        let temporary = tempfile::tempdir().expect("repositories");
        let remote = temporary.path().join("remote");
        let checkout = temporary.path().join("checkout");
        fs::create_dir(&remote).expect("remote");
        fs::create_dir(&checkout).expect("checkout");

        import(&remote, &pull_request_stream(fork, shallow == "true"));
        git(
            &remote,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        );

        // What actions/checkout leaves behind at depth 1.
        let url = format!("file://{}", remote.display());
        git(&checkout, &["init", "--quiet", "."]);
        git(&checkout, &["remote", "add", "origin", &url]);
        let merge = "+refs/pull/1/merge:refs/remotes/pull/1/merge";
        git(
            &checkout,
            &["fetch", "--quiet", "--depth=1", "origin", merge],
        );
        git(
            &checkout,
            &["checkout", "--quiet", "refs/remotes/pull/1/merge"],
        );

        // GitHub's record of the base may be older than main.
        let base = git(&remote, &["rev-parse", "main~3"]);
        let head = git(&remote, &["rev-parse", PULL_REQUEST_HEAD]);
        let output = isolated("bash", &checkout)
            .args([
                "-c",
                &step_script(
                    ".github/actions/pull-request-history/action.yaml",
                    "Fetch pull request history",
                ),
            ])
            .env("BASE_SHA", &base)
            .env("HEAD_SHA", &head)
            .output()
            .expect("run fetch step");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            git(&checkout, &["rev-parse", "--is-shallow-repository"]),
            shallow
        );

        let merge = git(&remote, &["rev-parse", "refs/pull/1/merge"]);
        let expected = git(&remote, &["merge-base", "main", &merge]);
        assert_eq!(gitleaks_base(&checkout), Some(expected.clone()));
        for (base, head) in [(&expected, &merge), (&base, &head)] {
            let range = format!("{base}..{head}");
            let log =
                |repository: &Path| git(repository, &["log", "-p", "-U0", "--full-index", &range]);
            let seen = log(&checkout);
            assert_eq!(seen, log(&remote));
            assert_contains_all(
                &seen,
                &["+secret-first", "+secret-middle", "-secret-middle"],
            );
        }

        let scans = gitleaks_log_options(&expected, &merge);
        assert_eq!(scans.len(), 2);
        let mut seen = String::new();
        for options in &scans {
            let arguments = ["log", "-p", "-U0"]
                .into_iter()
                .chain(options.split(' '))
                .collect::<Vec<_>>();
            let log = git(&checkout, &arguments);
            assert_eq!(log, git(&remote, &arguments));
            seen += &log;
        }
        assert_contains_all(&seen, &["+secret-first", "+secret-middle"]);
        // No file and no other diff shows what a merge alone adds.
        assert!(!checkout.join("merged").exists());
        if shallow == "true" {
            assert_contains_all(&seen, &["+secret-merge", "+secret-octopus"]);
        }
    }
}

const PUBLISHER: &str = ".github/workflows/main-cache-publication.yaml";
const MERGE_QUEUE_LOOKUP: &str = ".github/actions/main-merge-queue/action.yaml";

/// Runs the publisher's merge queue lookup against a `gh` that gives `answer`
/// after failing `failures` times. Returns the output and the number of calls.
fn merge_queue_lookup(answer: &str, failures: usize) -> (Option<String>, usize) {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    fs::create_dir(root.join("bin")).expect("bin");
    for (name, body) in [
        ("sleep", "exit 0\n".to_owned()),
        (
            "gh",
            format!(
                "[ \"$1 $2\" = 'api graphql' ] || exit 2\n\
                 case \"$*\" in *'{{ref(qualifiedName:\"refs/heads/main\"){{id}} mergeQueue(branch:\"main\"){{id}}}}'*' owner=acme '*' name=tool'*) ;; *) exit 2 ;; esac\n\
                 echo call >> calls\n\
                 [ \"$(grep -c call calls)\" -gt {failures} ] || {{ echo refused >&2; exit 1; }}\n\
                 cat answer\n"
            ),
        ),
    ] {
        larch_test_support::write_program(
            &root.join("bin").join(name),
            &format!("#!/bin/sh\n{body}"),
        );
    }
    fs::write(root.join("answer"), answer).expect("answer");
    fs::write(root.join("output"), "").expect("output");
    let mut path = root.join("bin").into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").expect("PATH"));
    let result = isolated("bash", root)
        .args(["-c", &step_script(MERGE_QUEUE_LOOKUP, "Look up the merge queue")])
        .env("PATH", path)
        .env("GITHUB_REPOSITORY", "acme/tool")
        .env("GITHUB_OUTPUT", root.join("output"))
        .output()
        .expect("run lookup");
    let output = fs::read_to_string(root.join("output")).expect("read output");
    let found = output
        .strip_prefix("merge-queue=")
        .map(|value| value.trim().to_owned());
    assert_eq!(result.status.success(), found.is_some(), "{result:?}");
    if found.is_none() {
        assert_eq!(output, "");
        assert!(String::from_utf8_lossy(&result.stdout).contains("::error::Cannot tell"));
    }
    let calls = fs::read_to_string(root.join("calls")).expect("read calls");
    (found, calls.lines().count())
}

#[test]
fn the_publisher_reads_the_merge_queue_or_fails() {
    let none = r#"{"data":{"repository":{"ref":{"id":"REF_1"},"mergeQueue":null}}}"#;
    let queue =
        r#"{"data":{"repository":{"ref":{"id":"REF_1"},"mergeQueue":{"id":"MQ_1"}}}}"#;
    assert_eq!(merge_queue_lookup(none, 0), (Some("false".into()), 1));
    assert_eq!(merge_queue_lookup(queue, 0), (Some("true".into()), 1));
    assert_eq!(merge_queue_lookup(none, 2), (Some("false".into()), 3));
    assert_eq!(merge_queue_lookup(none, 3), (None, 3), "every call refused");
    for unclear in [
        "",
        "<html>",
        "{}",
        r#"{"data":{"repository":null}}"#,
        r#"{"data":{"repository":{"ref":{"id":"REF_1"}}}}"#,
        r#"{"data":{"repository":{"ref":{"id":"REF_1"},"mergeQueue":{}}}}"#,
        // GitHub answers like this for a branch that does not exist.
        r#"{"data":{"repository":{"ref":null,"mergeQueue":null}}}"#,
    ] {
        assert_eq!(merge_queue_lookup(unclear, 0), (None, 3), "{unclear:?}");
    }
}

/// The publisher jobs that run Rust cache production, from the `needs` and `if`
/// of each job. `queue` is the lookup's output, or `None` when it failed. `known`
/// keeps what jq said of a condition, as most are the same in each call.
fn rust_cache_jobs_that_run(
    known: &mut BTreeMap<String, bool>,
    queue: Option<&str>,
    all_hit: bool,
) -> Vec<String> {
    let mut results: Vec<(String, &str)> = Vec::new();
    for (id, job) in jobs(&read(PUBLISHER)) {
        let field = |name: &str| {
            job.split_once(&format!("\n    {name}: "))
                .map(|(_, rest)| rest)
        };
        let needs = field("needs")
            .and_then(|rest| rest.strip_prefix('[')?.split_once(']'))
            .map_or_else(Vec::new, |(list, _)| list.split(", ").collect());
        let mut condition = field("if").map_or_else(
            || "true".to_owned(),
            |rest| {
                rest.strip_prefix(">-\n").map_or_else(
                    || rest.lines().next().expect("condition").to_owned(),
                    |block| {
                        block
                            .lines()
                            .take_while(|line| line.starts_with("      "))
                            .collect()
                    },
                )
            },
        );
        let always = condition.contains("always()");
        let ready = needs.iter().all(|need| {
            results
                .iter()
                .any(|(id, result)| id == need && *result == "success")
        });
        // Only a job that is named in `needs` and ran has outputs to give.
        let candidates = if all_hit { "false" } else { "true" };
        for (need, output, value) in [
            (
                "main-cache-production-path",
                "merge-queue",
                queue.unwrap_or_default(),
            ),
            ("main-cache-probe", "rust-candidates-needed", candidates),
        ] {
            let ran = results
                .iter()
                .any(|(id, result)| id == need && *result == "success");
            let value = if ran && needs.contains(&need) {
                value
            } else {
                ""
            };
            condition = condition.replace(
                &format!("needs.{need}.outputs.{output}"),
                &format!("'{value}'"),
            );
        }
        condition = condition.replace("always()", "true");
        for need in &needs {
            let result = results
                .iter()
                .find(|(id, _)| id == need)
                .unwrap_or_else(|| panic!("{id} needs {need}, which comes later"))
                .1;
            condition = condition.replace(&format!("needs.{need}.result"), &format!("'{result}'"));
        }
        // What is left is an expression that jq reads too.
        let filter = condition
            .replace("&&", " and ")
            .replace("||", " or ")
            .replace('\'', "\"");
        assert!(!filter.contains("needs.") && !filter.contains("github."), "{id}: {filter}");
        let holds = *known.entry(filter).or_insert_with_key(|filter| {
            let output = std::process::Command::new("jq")
                .args(["-n", filter])
                .output()
                .expect("run jq");
            match String::from_utf8_lossy(&output.stdout).trim() {
                "true" => true,
                "false" => false,
                other => panic!("{id}: {filter} gave {other:?}"),
            }
        });
        let result = if !holds || !(ready || always) {
            "skipped"
        } else if id == "main-cache-production-path" && queue.is_none() {
            "failure"
        } else {
            "success"
        };
        results.push((id, result));
    }
    results
        .into_iter()
        .filter(|(id, result)| {
            *result == "success"
                && [
                    "main-cache-rust-lint-deps",
                    "main-cache-coverage-target",
                    "main-cache-probe",
                    "main-cache-merge-group-source",
                    "main-cache-rust-promotion",
                ]
                .contains(&id.as_str())
        })
        .map(|(id, _)| id)
        .collect()
}

#[test]
fn the_merge_queue_alone_picks_who_produces_rust_caches() {
    // Nothing else decides, so personal and organization repositories agree.
    assert!(!read(PUBLISHER).contains("owner.type"));
    let known = &mut BTreeMap::new();
    for all_hit in [false, true] {
        // The builders look for an exact hit themselves.
        assert_eq!(
            rust_cache_jobs_that_run(known, Some("false"), all_hit),
            ["main-cache-rust-lint-deps", "main-cache-coverage-target"]
        );
        assert_eq!(
            rust_cache_jobs_that_run(known, None, all_hit),
            Vec::<String>::new()
        );
    }
    assert_eq!(
        rust_cache_jobs_that_run(known, Some("true"), false),
        [
            "main-cache-probe",
            "main-cache-merge-group-source",
            "main-cache-rust-promotion"
        ]
    );
    // With every class cached, promotion finds nothing to do.
    assert_eq!(
        rust_cache_jobs_that_run(known, Some("true"), true),
        ["main-cache-probe", "main-cache-rust-promotion"]
    );

    // The lookup compiles nothing and holds no more than read access.
    let publisher = read(PUBLISHER);
    assert!(publisher.contains("\npermissions:\n  contents: read\n\nenv:"));
    // Only these two read another workflow run.
    let mut reading_runs = jobs(&publisher);
    reading_runs.retain(|(_, job)| job.contains("\n      actions: "));
    let reading_runs: Vec<_> = reading_runs.into_iter().map(|(id, _)| id).collect();
    assert_eq!(
        reading_runs,
        ["main-cache-merge-group-source", "main-cache-rust-promotion"]
    );
    let (_, lookup) = jobs(&publisher)
        .into_iter()
        .find(|(id, _)| id == "main-cache-production-path")
        .expect("lookup job");
    assert_contains_all(
        &lookup,
        &[
            "needs: [main-cache-admission]",
            "    permissions:\n      contents: read\n    ",
            "      merge-queue: ${{ steps.lookup.outputs.merge-queue }}\n",
            "- id: lookup\n        uses: ./.github/actions/main-merge-queue\n",
        ],
    );
    let action = read(MERGE_QUEUE_LOOKUP);
    assert_contains_all(
        &action,
        &[
            "    value: ${{ steps.lookup.outputs.merge-queue }}\n",
            "    - name: Look up the merge queue\n      id: lookup\n",
        ],
    );
    assert!(!lookup.contains("cargo") && !action.contains("cargo"));
    assert_contains_all(
        &publisher,
        &[
            "      rust-candidates-needed: ${{ steps.evaluate.outputs.rust-candidates-needed }}\n",
            "      - id: evaluate\n",
        ],
    );
}

/// The jobs of `CI` that run on a push to main as on a pull request.
const RUST_JOBS_OF_MAIN: [&str; 12] = [
    "rust-full-unit-programs",
    "rust-full-integration-programs",
    "rust-full-other-programs",
    "rust-full-doctests",
    "rust-full-shards",
    "rust-full-integration-shards",
    "rust-full-other-shards",
    "rust-full-whole-run-git",
    "rust-full-policy",
    "rust-full-report-programs",
    "rust-coverage",
    "rust-toolchain",
];

/// The jobs that run the tests of each build: the build, its shards, how their
/// counters are called, and where `rust-coverage` has their number.
const SHARDS: [(&str, &str, &str, &str); 3] = [
    ("unit", "shards", "shard", "RUST_COVERAGE_SHARD_COUNT"),
    (
        "integration",
        "integration-shards",
        "integration-shard",
        "RUST_INTEGRATION_SHARD_COUNT",
    ),
    ("other", "other-shards", "other-shard", "RUST_OTHER_SHARD_COUNT"),
];

/// Every build has its shards, their partitions make up the whole, and
/// `rust-coverage` expects the counters of each.
#[test]
fn each_build_has_all_its_shards() {
    let ci = read(".github/workflows/ci.yaml");
    let coverage = section(&ci, "\n  rust-coverage:");
    for (build, job, counters, number) in SHARDS {
        let job = section(&ci, &format!("\n  rust-full-{job}:"));
        let (_, matrix) = job.split_once("        shard: [").expect("matrix");
        let (matrix, _) = matrix.split_once(']').expect("matrix");
        let shards = matrix.split(", ").collect::<Vec<_>>();
        let whole = (1..=shards.len()).map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(shards, whole, "{build}");
        let count = shards.len();
        assert_contains_all(
            &job,
            &[
                &format!("    needs: [rust-full-{build}-programs]\n    runs-on: "),
                "fail-fast: false\n",
                "      COVERAGE_SHARD_INDEX: ${{ matrix.shard }}\n",
                &format!("      COVERAGE_SHARD_COUNT: \"{count}\"\n"),
                &format!("      COVERAGE_PROGRAMS: {build}\n"),
                &format!("      COVERAGE_SHARD: {counters}-${{{{ matrix.shard }}}}\n"),
            ],
        );
        let steps = if build == "unit" { "&" } else { "*" };
        assert!(job.contains(&format!("    steps: {steps}shard-steps\n")));
        assert_contains_all(
            &coverage,
            &[
                &format!("      {number}: \"{count}\"\n"),
                &format!("shard <= {number}; shard++"),
                &format!("sources+=(\"{counters}-$shard\")"),
            ],
        );
    }
}

/// Each merge starts one run of everything, which the next merge can't cancel
/// and which `larch ci main-health` finds as a push run of the `CI` workflow.
#[test]
fn a_push_to_main_starts_all_rust_tests_the_after_merge_checks_and_the_recall() {
    let ci = read(".github/workflows/ci.yaml");
    assert_contains_all(
        &ci,
        &[
            "name: CI\n",
            "\n  push:\n    branches:\n      - main\n",
            "github.event_name == 'push' && format('push-{0}', github.sha)",
            "cancel-in-progress: ${{ github.event_name == 'pull_request' }}",
        ],
    );
    for (id, job) in jobs(&ci) {
        let condition = job
            .lines()
            .find_map(|line| line.strip_prefix("    if: "))
            .unwrap_or_default();
        if RUST_JOBS_OF_MAIN.contains(&id.as_str()) {
            // Every event takes all of them.
            assert_eq!(condition, if id == "rust-coverage" { "always()" } else { "" }, "{id}");
            continue;
        }
        if ["contains-pins", "agent-sync", "test-harnesses"].contains(&id.as_str()) {
            let either = ["always()", "${{ !cancelled() }}"];
            assert!(either.contains(&condition), "{id}: {condition}");
            continue;
        }
        if id == "after-merge" {
            assert_eq!(condition, "github.event_name == 'push'");
            assert_contains_all(&job, &["    uses: ./.github/workflows/after-merge.yaml\n"]);
            continue;
        }
        if id == "receipt-recall" {
            assert_eq!(condition, "github.event_name == 'push'");
            assert_contains_all(
                &job,
                &[
                    "    permissions:\n      contents: read\n      pull-requests: read\n      checks: write\n    steps:\n",
                    "          target/validate/larch-validate recall\n",
                ],
            );
            continue;
        }
        assert!(
            [
                "github.event_name != 'push'",
                "github.event_name == 'pull_request'",
                "github.event_name == 'merge_group'",
                "github.event_name == 'workflow_dispatch' && ",
            ]
            .iter()
            .any(|start| {
                condition
                    .trim_start_matches("always() && ")
                    .trim_start_matches("${{ !cancelled() && ")
                    .starts_with(start)
            }),
            "{id} runs on a push: {condition}"
        );
    }
}

/// A cancelled run ends its jobs, since the run of a newer push waits for them. A
/// job with `always()` runs on, so only the gates have that, which must refuse a
/// cancelled job, and two short jobs that are required by name: skipped they would
/// count as passed.
#[test]
fn only_the_gates_and_two_required_jobs_outlast_a_cancelled_run() {
    let ci = read(".github/workflows/ci.yaml");
    let mut lasting = Vec::new();
    for (id, job) in jobs(&ci) {
        let condition = job
            .lines()
            .find_map(|line| line.strip_prefix("    if: "))
            .unwrap_or_default();
        if condition.contains("always()") {
            lasting.push(id);
        } else if condition.contains("cancelled()") {
            // Without the braces YAML takes the `!` for a tag.
            assert!(condition.starts_with("${{ !cancelled() "), "{id}");
        }
    }
    let gates = ["test-harnesses-gate", "rust-coverage", "rust-gate"];
    let required = ["contains-pins", "agent-sync"];
    lasting.sort();
    let mut expected = [&gates[..], &required[..]].concat();
    expected.sort_unstable();
    assert_eq!(lasting, expected);
}

#[test]
fn the_after_merge_checks_leave_nothing_out() {
    let workflow = read(AFTER_MERGE);
    assert_contains_all(
        &workflow,
        &[
            "  workflow_call:\n",
            "make lint-only\n",
            "shellcheck -x --exclude=SC2329 --\n",
            "agent-lint --pedantic .\n",
            "agnix . --strict --target claude-code --config .agnix.toml\n",
            "lintlang scan agents .claude/agents skills .claude/skills --min-severity high --fail-on fail\n",
        ],
    );

    // An input could turn the action into the publisher of the compile state,
    // which checks no format.
    let lint = section(&workflow, "\n  rust-lint:");
    assert!(lint.ends_with(concat!(
        "      - name: Check Rust formatting and run Clippy with warnings denied\n",
        "        if: ${{ !cancelled() && steps.toolchain.outcome == 'success' }}\n",
        "        uses: ./.github/actions/rust-clippy\n",
    )));
    assert!(!lint.contains("compile-state") && !lint.contains("continue-on-error"));
    assert!(!lint.contains("\n    if: "));
    assert_contains_all(
        &read(".github/actions/rust-clippy/action.yaml"),
        &[
            "    required: false\n    default: \"false\"\n",
            "checks=(make --keep-going --jobs=2 --output-sync=target rust-fmt rust-clippy)\n",
        ],
    );
    let deny = section(&workflow, "\n  rust-deny:");
    assert!(deny.contains(
        "      - name: Check Rust dependency policy\n        uses: EmbarkStudios/cargo-deny-action@"
    ));
    assert!(!deny.contains(" if: ") && !deny.contains("continue-on-error"));

    let policy = section(&read(".github/workflows/ci.yaml"), "\n  rust-full-policy:");
    assert_contains_all(
        &policy,
        &[
            "scripts/larch.sh lint all ",
            "scripts/larch.sh release plugin-runtime ",
            "bash scripts/test-rust-integration-consumer.sh\n",
            "make test-findings-classification\n",
        ],
    );

    // A hook that `make lint-only` skips runs elsewhere after a merge.
    let skipped = workflow
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("SKIP: "))
        .expect("skipped hooks");
    assert_eq!(
        skipped,
        "agnix,shellcheck,gitleaks,agent-lint,cargo-fmt,cargo-clippy,larch-lint,check-topology-rule-paths"
    );

    // Tools that start at once collide while they install the toolchain.
    for (id, job) in jobs(&workflow) {
        if ["rust-deny", "secrets", "secrets-verified"].contains(&id.as_str()) {
            assert!(!job.contains("cargo ") && !job.contains("make "), "{id}");
            continue;
        }
        let steps = job.split("\n      - ").skip(1).collect::<Vec<_>>();
        // This one installs it beside the restores, which don't call it.
        let (installed, beside): (&str, &[&str]) = if id == "rust-lint" {
            (
                "id: toolchain\n        if: ${{ !cancelled() }}\n        uses: ./.github/actions/rust-toolchain\n        with:\n          step: wait\n",
                &[
                    "uses: ./.github/actions/rust-toolchain\n        with:\n          step: start",
                    "name: Restore Cargo inputs\n        uses: actions/cache/restore@",
                    "name: Restore Rust lint dependencies\n        uses: ./.github/actions/restore-rust-lint-deps\n",
                ],
            )
        } else {
            ("name: Install pinned Rust toolchain\n", &[])
        };
        let install = steps
            .iter()
            .position(|step| step.starts_with(installed))
            .unwrap_or_else(|| panic!("{id} installs no toolchain"));
        for step in &steps[..install] {
            assert!(
                [
                    "uses: actions/checkout@",
                    "id: main-cache-keys\n",
                    "name: Start Rust coverage job timing\n"
                ]
                .iter()
                .chain(beside)
                .any(|start| step.starts_with(start)),
                "{id} runs this before it installs the toolchain: {step}"
            );
        }
    }
}

/// `run_test.rs` of larch-test-support shows that this runner isolates a test as
/// run-test.sh does. The script is what nextest takes where none is named.
#[test]
fn the_shards_start_each_test_through_the_compiled_runner() {
    let run = step_script(SHARD_TESTS, "Run this shard's tests");
    // Whole lines, so none is a comment.
    let at = |text: &str| run.find(&format!("\n{text}")).unwrap_or_else(|| panic!("missing {text}"));
    let compiled = at(
        "rustc --edition 2024 -o \"$RUNNER_TEMP/run-test\" crates/larch-test-support/src/bin/run-test.rs\n",
    );
    let named = at(
        "export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER=\"$RUNNER_TEMP/run-test $GITHUB_WORKSPACE/crates/larch-test-support/isolation\"\n",
    );
    assert!(run.starts_with("set -euo pipefail\n") && compiled < named);
    let run_all = at("cargo nextest run ");
    assert!(named < run_all && at("export NEXTEST_DOUBLE_SPAWN=0\n") < run_all);
    assert_eq!(run.matches("_RUNNER").count(), 1, "nothing changes it again");
    assert!(read(".cargo/config.toml").contains("/isolation/run-test.sh\"\n"));
}

/// After a merge no test is left out: the shards run the whole of what the three
/// builds hold, and `rust-coverage` asks for each of these jobs.
#[test]
fn a_push_to_main_runs_all_tests() {
    let ci = read(".github/workflows/ci.yaml");
    let shards = section(&ci, "\n  rust-full-shards:");
    let tests = read(SHARD_TESTS);
    let run = step_script(SHARD_TESTS, "Run this shard's tests");
    assert_eq!(run.matches("cargo nextest run").count(), 1);
    for word in ["-E ", "--filter", "--skip", "--run-ignored", "event_name"] {
        assert!(!run.contains(word), "the shards leave tests out: {word}");
    }
    // nextest's own configuration could leave tests out too. It orders them alone.
    let nextest: toml::Table = read(".config/nextest.toml").parse().expect("nextest.toml");
    let [(name, profiles)] = &nextest.iter().collect::<Vec<_>>()[..] else {
        panic!("only profiles: {nextest:?}");
    };
    assert_eq!(name.as_str(), "profile");
    for (name, profile) in profiles.as_table().expect("profiles") {
        let profile = profile.as_table().expect(name);
        assert_eq!(profile.keys().collect::<Vec<_>>(), ["overrides"], "{name}");
        for row in profile["overrides"].as_array().expect("overrides") {
            let keys = row.as_table().expect("override").keys().collect::<Vec<_>>();
            assert_eq!(keys, ["filter", "priority"]);
        }
    }
    // The step that names the heavy tests lists what its own shard ran.
    let split = "--partition \"slice:$COVERAGE_SHARD_INDEX/$COVERAGE_SHARD_COUNT\"";
    assert!(run.contains(split));
    assert_eq!((tests.matches(split).count(), tests.matches("--partition").count()), (2, 2));
    assert_contains_all(&shards, &["programs: ${{ env.COVERAGE_PROGRAMS }}\n"]);
    let coverage = section(&ci, "\n  rust-coverage:");
    for job in &RUST_JOBS_OF_MAIN[..10] {
        assert!(coverage.contains(&format!("needs.{job}.result")), "{job}");
    }
}

/// On main a build may start from the state of an earlier commit alone: one that was
/// finished before this commit was made. Any other is as good as none.
#[cfg(target_os = "linux")]
#[test]
fn main_starts_from_the_compile_state_of_an_earlier_commit_alone() {
    const KEEP: &str = "Keep only a compile state that is older than this commit";
    let build = read(COVERAGE_BUILD);
    let steps = build.split("\n      - ").collect::<Vec<_>>();
    let at = |text: &str| steps.iter().position(|step| step.contains(text));
    let keep = at(KEEP).expect("step");
    assert_eq!(at("id: state\n").map(|n| n + 1), Some(keep));
    assert_eq!(at("actions/rust-coverage\n").map(|n| n - 2), Some(keep));
    assert_contains_all(
        steps[keep],
        &[
            "        if: steps.state.outcome != 'skipped' && github.event_name == 'push'\n",
            "          COMMITTED: ${{ github.event.head_commit.timestamp }}\n",
            "          KEY: ${{ steps.state.outputs.cache-matched-key }}\n",
        ],
    );
    let script = step_script(COVERAGE_BUILD, KEEP);
    let kept_as = |key: &str, committed: &str, finished: Option<&str>| {
        let home = tempfile::tempdir().expect("home");
        let state = home.path().join(".cache/larch-compile-state");
        fs::create_dir_all(&state).expect("state");
        let run = |script: &str| {
            let status = isolated("bash", &state)
                .args(["-c", script])
                .env("HOME", home.path())
                .env("COMMITTED", committed)
                .env("KEY", key)
                .env("GITHUB_SHA", "b".repeat(40))
                .status();
            assert!(status.expect("bash").success(), "{script}");
        };
        if let Some(finished) = finished {
            run(&format!("touch -d {finished} SHA256SUMS"));
        }
        run(&script);
        state.exists()
    };
    let earlier = format!("compile-state-unit-{}", "a".repeat(40));
    let kept = |committed: &str, finished| kept_as(&earlier, committed, finished);
    let merged = "2026-12-30T07:15:57+01:00";
    assert!(kept(merged, Some("2026-12-30T06:15:56Z")));
    assert!(!kept(merged, Some("2026-12-30T06:15:57Z")));
    assert!(!kept(merged, Some("2026-12-30T06:18:00Z")));
    assert!(!kept(merged, None));
    let own = format!("compile-state-unit-{}", "b".repeat(40));
    for key in [own.as_str(), ""] {
        assert!(!kept_as(key, merged, Some("2026-12-30T06:15:56Z")), "{key}");
    }
    assert!(!kept("", Some("2026-12-30T06:15:56Z")));
    assert!(!kept("no date", Some("2026-12-30T06:15:56Z")));
}

/// The steps of a shard in `Main from nothing`, against those in `CI`.
fn shard_steps_are_those_of_ci(steps: &str, ci: &str) {
    // Nothing may stand between the archive and its tests.
    let (_, rest) = steps
        .split_once("      - uses: ./.github/actions/rust-test-programs\n")
        .expect("programs");
    assert_eq!(
        rest,
        "        timeout-minutes: 4\n        with:\n          programs: ${{ env.COVERAGE_PROGRAMS }}\n          toolchain: started\n          fetched: ${{ steps.programs-again.outcome == 'success' && 'success' || steps.programs.outcome }}\n      - name: Run this shard's tests\n        uses: ./.github/actions/rust-test-shard"
    );
    // The steps are those of `CI` up to the tests, but for the toolchain:
    // this run packs none, and starts to install it at once.
    let (ci, _) = ci
        .split_once("      - uses: ./.github/actions/rust-coverage-counters\n")
        .expect("counters");
    assert_eq!(
        steps.replace("*fetch", "*programs").replace("&fetch", "&programs"),
        ci.trim_end()
            .replace("*programs-2", "*programs")
            .replace("&programs-2", "&programs")
            .replace(
                "rust-test-programs-@(${{ env.COVERAGE_PROGRAMS }}|toolchain)",
                "rust-test-programs-${{ env.COVERAGE_PROGRAMS }}"
            )
            .replace("          step: later\n", "          step: start\n")
            .replace(
                "          fetched: ",
                "          toolchain: started\n          fetched: "
            )
    );
}

/// Beside `CI`, each merge starts a run that builds the tests without main's compile
/// state and runs all of them. The next merge can't cancel it, and nothing in it
/// may be left out or fail unseen.
#[test]
fn each_merge_starts_a_run_of_all_tests_built_from_nothing() {
    // A comment could end a section early, or hide what follows it.
    let plain = |path: &str| {
        read(path)
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let workflow = plain(FROM_NOTHING);
    assert_contains_all(
        &workflow,
        &[
            "name: Main from nothing\n",
            "\non:\n  push:\n    branches:\n      - main\n  workflow_dispatch:\n\npermissions:\n  contents: read\n\nenv:\n",
        ],
    );
    for word in [
        "concurrency:",
        "continue-on-error",
        " if: ",
        "exclude",
        "restore",
        "event_name",
        "|| true",
    ] {
        assert!(!without_fetches(&workflow).contains(word), "{word}");
    }
    assert_eq!(workflow.matches("permissions:").count(), 1);
    let mut wanted = Vec::new();
    for (id, name, role) in [
        (
            "unit-programs",
            "unit programs",
            "programs\n      programs: unit",
        ),
        (
            "integration-programs",
            "integration programs",
            "programs\n      programs: integration",
        ),
        (
            "other-programs",
            "other programs",
            "programs\n      programs: other",
        ),
        ("doctests", "doctests", "doctests"),
    ] {
        assert_eq!(
            section(&workflow, &format!("\n  {id}:")).trim_end(),
            format!(
                "\n    name: rust-full {name}\n    uses: ./{COVERAGE_BUILD}\n    with:\n      role: {role}\n      target-cache: true\n      from-nothing: true"
            )
        );
        wanted.push(id.to_owned());
    }
    let ci = plain(".github/workflows/ci.yaml");
    let settings = |workflow: &str, heading: &str| {
        let job = section(workflow, heading);
        let (job, steps) = job.split_once("    steps: ").expect("steps");
        let (_, settings) = job.split_once("    runs-on: ").expect("runner");
        (settings.to_owned(), steps.trim_end().to_owned())
    };
    wanted.push("plain-larch".to_owned());
    for (build, id, counters, _) in SHARDS {
        let heading = format!("\n  {id}:");
        // The runner, the partition and the environment are those of `CI`.
        let (own, steps) = settings(&workflow, &heading);
        assert_eq!(own, settings(&ci, &format!("\n  rust-full-{id}:")).0);
        let name = counters.replace('-', " ");
        assert!(section(&workflow, &heading).starts_with(&format!(
            "\n    name: rust-full {name} ${{{{ matrix.shard }}}}\n    needs: [{build}-programs]\n    runs-on: "
        )));
        if build == "unit" {
            shard_steps_are_those_of_ci(&steps, &settings(&ci, "\n  rust-full-shards:").1);
        } else {
            assert_eq!(steps, "*shard-steps");
        }
        wanted.push(id.to_owned());
    }
    let (_, all) = workflow.split_once("\njobs:\n").expect("jobs");
    let ids = all
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with("    "))
        .collect::<Vec<_>>();
    let wanted = wanted
        .iter()
        .map(|id| format!("  {id}:"))
        .collect::<Vec<_>>();
    assert_eq!(ids, wanted);
}

/// A build of the test programs restores its caches beside the install, and waits
/// for it before the first `cargo`.
#[test]
fn the_test_builds_restore_their_caches_beside_the_install() {
    let build = read(COVERAGE_BUILD);
    let (_, rest) = build
        .split_once(
            "uses: ./.github/actions/rust-toolchain\n        with:\n          step: start\n",
        )
        .expect("start");
    let (rest, _) = rest
        .split_once("      - uses: ./.github/actions/rust-coverage\n")
        .expect("coverage action");
    let action = read(".github/actions/rust-coverage/action.yaml");
    let (before, _) = action
        .split_once("    - id: wait-toolchain\n      uses: ./.github/actions/rust-toolchain\n      with:\n        step: wait\n    - name: Verify pinned coverage tools\n")
        .expect("wait before the first use");
    assert!(before.contains("- name: Restore coverage dependencies\n"));
    for line in rest.lines().chain(before.lines()).map(str::trim_start) {
        let command = line.trim_start_matches("- ").trim_start_matches("run: ");
        let runs = ["cargo ", "rustc ", "rustup "]
            .iter()
            .any(|tool| command.starts_with(tool) || line.contains(&format!("$({tool}")));
        assert!(!runs && line != "step: wait", "{line}");
    }
}

/// A job that starts to install the toolchain beside its other steps waits for it
/// before the first step that needs it, and a failed install is made again there.
#[test]
fn the_toolchain_is_installed_beside_other_steps() {
    let start = "uses: ./.github/actions/rust-toolchain\n        with:\n          step: start\n";
    let later = start.replace("step: start", "step: later");
    let ci = read(".github/workflows/ci.yaml");
    for id in [
        "rust-full-shards",
        "rust-full-policy",
        "test-harnesses",
        "rust-full-report-programs",
    ] {
        let job = section(&ci, &format!("\n  {id}:"));
        let (_, rest) = job.split_once(&later).expect(id);
        assert!(
            rest.contains("uses: ./.github/actions/rust-test-programs")
                && rest.contains("|toolchain)\n"),
            "{id}"
        );
        assert!(!job.contains("[rust-toolchain") && !job.contains(", rust-toolchain"), "{id} waits");
    }
    // The archive of the toolchain is of this commit and whole, or rustup installs it.
    let (_, rest) = section(&ci, "\n  rust-toolchain:").split_once(start).map(|(a, b)| (a.to_owned(), b.to_owned())).expect("start");
    assert_contains_all(
        &rest,
        &[
            // Every shard fetches it, so its size counts.
            "! cmp -s \"$library\" \"$twin\" || ln -f \"$twin\" \"$library\"\n",
            "sha256sum toolchain.tar.zst > toolchain.sha256\n",
            "printf '%s\\n' \"$GITHUB_SHA\" > toolchain.commit\n",
            "name: rust-test-programs-toolchain\n",
            "if: steps.installed.outcome == 'success'\n",
            "if: steps.pack.outcome == 'success'\n",
        ],
    );
    let programs = read(".github/actions/rust-test-programs/action.yaml");
    assert_contains_all(
        &programs,
        &[
            "sha256sum --check --strict toolchain.sha256) \\\n          && [ \"$(< \"$source/toolchain.commit\")\" = \"$GITHUB_SHA\" ]; then\n",
            "pattern: rust-test-programs-@(${{ inputs.programs }})\n",
            // Two installs at one time leave a toolchain without some programs.
            "        TOOLCHAIN: ${{ inputs.toolchain }}\n",
            "if [ \"$TOOLCHAIN\" = false ] || [ \"$TOOLCHAIN\" = started ]; then\n          :\n        elif ",
            "        else\n          bash \"$RUNNER_TEMP/rust-toolchain-aside.sh\" \"$RUNNER_TEMP/rust-toolchain.sh\"\n",
            "rust-toolchain\n      if: inputs.toolchain != 'false'\n      with:\n        step: wait\n",
        ],
    );

    // The background install fails, and the step that waits makes a second one.
    let folder = tempfile::tempdir().expect("folder");
    let bin = folder.path().join("bin");
    fs::create_dir(&bin).expect("bin");
    let install = "case \"$*\" in *' install '*) \
        if [ -e installed-once ]; then exit 0; fi; touch installed-once; exit 1;; esac";
    for (name, does) in [
        ("rustup", install),
        ("rustc", ""),
        ("cargo", ""),
        ("timeout", "shift 2; exec \"$@\""),
    ] {
        larch_test_support::write_program(
            &bin.join(name),
            &format!("#!/bin/sh\necho {name} $* >> calls\n{does}\n"),
        );
    }
    let file = |name: &str| folder.path().join(name);
    fs::write(
        file("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.2.3\"\n",
    )
    .expect("toolchain file");
    // Another wait after that makes no third one.
    for step in [
        "Start to install the Rust toolchain",
        "Wait for the Rust toolchain",
        "Wait for the Rust toolchain",
    ] {
        let script = step_script(".github/actions/rust-toolchain/action.yaml", step);
        let output = isolated("bash", folder.path())
            .args(["-c", &script])
            .env("RUNNER_TEMP", folder.path())
            .env("STEP", "start")
            .env("GITHUB_ENV", file("env"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", bin.display()),
            )
            .output()
            .expect("bash");
        assert!(output.status.success(), "{step}: {output:?}");
    }
    let calls = fs::read_to_string(file("calls")).expect("calls");
    let rustup: Vec<_> = calls.lines().filter(|l| l.starts_with("rustup ")).collect();
    let install = "rustup toolchain install 1.2.3 --no-self-update --profile minimal --component clippy,rustfmt,llvm-tools-preview";
    assert_eq!(
        rustup,
        [install, "rustup toolchain uninstall 1.2.3", install]
    );
    // No other program may start an install meanwhile.
    let set = fs::read_to_string(file("env")).expect("env");
    assert_eq!(
        set,
        "RUSTUP_AUTO_INSTALL=0\n".to_owned() + &"RUSTUP_AUTO_INSTALL=1\n".repeat(2)
    );
}

/// A program that reads a red run finds the failed tests' names in an artifact.
#[test]
fn a_red_shard_lists_its_failed_tests() {
    let list = step_script(SHARD_TESTS, "List the failed tests");
    let folder = tempfile::tempdir().expect("folder");
    fs::write(
        folder.path().join("tests.log"),
        "     Summary [   1.000s] 1 test run: 0 passed, 1 failed\n\
         \x20       FAIL [   0.010s] (1/1) larch-core printed::by_a_test\n\
         ────────────\n     Summary [   2.000s] 9 tests run: 5 passed, 4 failed\n\
         \x20       SLOW [  61.000s] ( 1/ 9) larch-core slow::one\n\
         \x20       FAIL [   0.010s] ( 3/ 9) larch-cli some::test\n\
         \x20    TIMEOUT [ 120.000s] ( 4/ 9) larch-cli::integration other::test\n\
         \x20    SIGSEGV [   0.010s] ( 5/ 9) larch-lint third\n\
         \x20 TRY 2 FAIL [   0.010s] larch-core fourth\nerror: test run failed\n",
    )
    .expect("log");
    let output = isolated("bash", folder.path())
        .args(["-c", &list])
        .env("RUNNER_TEMP", folder.path())
        .output()
        .expect("bash");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_to_string(folder.path().join("failed-tests.tsv")).expect("list"),
        "larch-cli\tsome::test\nlarch-cli::integration\tother::test\n\
         larch-core\tfourth\nlarch-lint\tthird\n"
    );

    // A red shard keeps the list, and no failure is swallowed on the way.
    let tests = read(SHARD_TESTS);
    assert!(!tests.contains("continue-on-error") && !tests.contains("|| true"));
    assert_eq!(
        tests
            .matches("      run: |\n        set -euo pipefail\n")
            .count(),
        3
    );
    assert_contains_all(
        &tests,
        &[
            "    - name: Run this shard's tests\n      shell: bash\n",
            "    - name: Name the heavy unit tests\n      if: env.COVERAGE_PROGRAMS == 'unit'\n",
            "    - name: List the failed tests\n      if: failure()\n",
            "      if: failure()\n      with:\n        name: failed-tests-${{ env.COVERAGE_SHARD }}\n        path: ${{ runner.temp }}/failed-tests.tsv\n",
        ],
    );

    // Without a summary the run was cut short, and its rows say nothing.
    let cut = "        FAIL [   0.010s] ( 3/ 9) larch-core early::line\n";
    fs::write(folder.path().join("tests.log"), cut).expect("log");
    let status = isolated("bash", folder.path())
        .args(["-c", &list])
        .env("RUNNER_TEMP", folder.path())
        .status();
    assert!(status.expect("bash").success());
    let listed = fs::read_to_string(folder.path().join("failed-tests.tsv")).expect("list");
    assert_eq!(listed, "");
}

/// The summary of a run adds up the processes of a test, and names the ten costliest.
#[test]
fn the_summary_names_the_costliest_unit_tests() {
    let folder = tempfile::tempdir().expect("folder");
    for shard in 1..=2 {
        let results = format!("results/rust-coverage-profiles-shard-{shard}");
        let results = folder.path().join(results);
        fs::create_dir_all(&results).expect("results");
        let counts: String = (1..=6)
            .map(|test| format!("a::s{shard}_t{test}\t9\t9\t{}\n", shard * 1_000 + test * 100))
            .chain([format!("a::s{shard}_t6\t9\t9\t5000\n")])
            .collect();
        fs::write(results.join("file-counts.tsv"), counts).expect("counts");
    }
    let script = step_script(
        ".github/workflows/ci.yaml",
        "List the costliest unit tests in the summary",
    );
    let output = isolated("bash", folder.path())
        .args(["-c", &script])
        .env("RUNNER_TEMP", folder.path())
        .env("GITHUB_STEP_SUMMARY", folder.path().join("summary"))
        .output()
        .expect("bash");
    assert!(output.status.success(), "{output:?}");
    let summary = fs::read_to_string(folder.path().join("summary")).expect("summary");
    assert!(
        summary.contains("\n32 s of processor time in 12 tests."),
        "{summary}"
    );
    let rows: Vec<_> = summary.lines().filter(|line| line.contains("::")).collect();
    assert_eq!(rows.len(), 10, "{summary}");
    assert_eq!(rows[..2], ["| 7.6 | `a::s2_t6` |", "| 6.6 | `a::s1_t6` |"]);
}

/// `Main from nothing` runs the harnesses and the checks of generated files and pins
/// with a `larch` that isn't built for the coverage, as `CI` does with the one that is.
#[test]
fn main_from_nothing_checks_the_plain_larch_too() {
    assert_eq!(
        section(&read(FROM_NOTHING), "\n  plain-larch:").trim_end(),
        format!("\n    uses: ./{PLAIN_LARCH}")
    );
    let plain = read(PLAIN_LARCH);
    assert_contains_all(
        &plain,
        &[
            "\non:\n  workflow_call:\n\npermissions:\n  contents: read\n\nenv:\n",
            "\n  build:\n    runs-on: ubuntu-24.04\n",
            "        run: cargo build --package larch-cli --bin larch --all-features --locked\n",
            "\n  checks:\n    name: ${{ matrix.part }}\n    needs: [build]\n    runs-on: ubuntu-24.04\n    timeout-minutes: 20\n    strategy:\n      fail-fast: false\n      matrix:\n        part: [harnesses, generated]\n    steps:\n",
            "      - name: Require the larch that this run built from this commit\n        id: larch\n        run: |\n",
            "        if: matrix.part == 'harnesses'\n",
            "        run: make --keep-going -o build-larch-cli -o test-prompt-text test-harnesses\n",
            "        run: scripts/larch.sh generate check\n",
            "        run: scripts/larch.sh checks contains-pins --every-pin\n",
            "          cargo build --locked --package larch-adapters --no-default-features --bin larch-release-check\n",
            "            --tag \"v$version\" --source-commit \"$GITHUB_SHA\" --verify-checkout\n",
        ],
    );
    // A comment could hide what follows it.
    let job = |path: &str, id: &str| {
        let text = read(path);
        let text = text
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        section(&text, &format!("\n  {id}:")).trim_end().to_owned()
    };
    // These install Rust beside the restores, which may not call it. Where a check
    // runs after a failed step too, the wait does so, and the check needs its success.
    let toolchain = "uses: ./.github/actions/rust-toolchain\n        with:\n          step: ";
    let always = "      - id: toolchain\n        if: ${{ !cancelled() }}\n        ";
    for (id, wait, first) in [
        ("build", "      - ", "Build larch"),
        ("prompt-text", always, "Run the harness of prompts and documents"),
        (
            "rust-lint",
            always,
            "Check Rust formatting and run Clippy with warnings denied",
        ),
    ] {
        let steps = job(PLAIN_LARCH, id);
        let (setup, _) = steps
            .split_once(&format!("{wait}{toolchain}wait\n      - name: {first}\n"))
            .unwrap_or_else(|| panic!("{id} doesn't wait"));
        let (_, beside) = setup
            .split_once(&format!("      - {toolchain}start\n"))
            .unwrap_or_else(|| panic!("{id} doesn't start"));
        assert!(!beside.contains(" run: "), "{beside}");
    }
    let generated = "        if: ${{ !cancelled() && steps.larch.outcome == 'success' && matrix.part == 'generated' }}\n";
    assert_eq!(plain.matches(generated).count(), 2);
    assert_eq!(plain.matches(" if:").count(), 7);
    assert_eq!(plain.matches("          name: plain-larch\n").count(), 2);
    for word in [
        "continue-on-error",
        "rust-test-programs",
        "llvm-cov",
        "compile-state",
    ] {
        assert!(!plain.contains(word), "{word}");
    }
    let ids = jobs(&plain).into_iter().map(|(id, _)| id);
    assert_eq!(
        ids.collect::<Vec<_>>(),
        ["build", "checks", "prompt-text", "rust-lint"]
    );

    // Clippy runs as in `CI`, but main-cache-keys gives it no fallback here.
    let clippy = job(PLAIN_LARCH, "rust-lint");
    assert!(clippy.ends_with("\n        uses: ./.github/actions/rust-clippy"));
    assert_eq!(job(AFTER_MERGE, "rust-lint"), clippy);

    // It runs the harness that the call above leaves out. After a failure of that the
    // release's checking program runs all the same, and `checks` waits for neither.
    let prompts = section(&plain, "\n  prompt-text:");
    assert!(prompts.starts_with("\n    name: prompt-text and release-check\n    runs-on: "));
    assert!(prompts.trim_end().ends_with(
        r#"
      - name: Run the harness of prompts and documents
        run: make test-prompt-text
      # The signing workflow builds it so. All else here builds larch-adapters with
      # every feature, so a fault would first show in a release.
      - name: Build the release's checking program without the object stores and run it
        if: ${{ !cancelled() && steps.toolchain.outcome == 'success' }}
        run: |
          set -euo pipefail
          cargo build --locked --package larch-adapters --no-default-features --bin larch-release-check
          version="$(jq -r .version .claude-plugin/plugin.json)"
          target/debug/larch-release-check release asset-candidate --repo-root . \
            --tag "v$version" --source-commit "$GITHUB_SHA" --verify-checkout"#
    ));
    assert_eq!(plain.matches("larch-release-check release").count(), 1);
}

/// The shared `larch` is refused when it is missing, altered or of another commit.
#[cfg(target_os = "linux")]
#[test]
fn the_checks_with_the_plain_larch_accept_only_that_of_their_commit() {
    let pack = step_script(PLAIN_LARCH, "Pack larch with its commit and checksum");
    let require = step_script(
        PLAIN_LARCH,
        "Require the larch that this run built from this commit",
    );
    let accepts = |spoil: &dyn Fn(&Path)| {
        let directory = tempfile::tempdir().expect("directory");
        let root = directory.path();
        fs::create_dir_all(root.join("target/debug")).expect("target");
        fs::write(root.join("target/debug/larch"), "built").expect("larch");
        let run = |script: &str| {
            isolated("bash", root)
                .args(["-c", script])
                .env("GITHUB_SHA", "a".repeat(40))
                .env("GITHUB_WORKSPACE", root)
                .env("GITHUB_ENV", root.join("env"))
                .env("RUNNER_TEMP", root)
                .output()
                .expect("run step")
        };
        assert!(run(&pack).status.success());
        fs::remove_dir_all(root.join("target")).expect("another runner");
        spoil(&root.join("larch"));
        let accepted = run(&require).status.success();
        assert_eq!(accepted, root.join("env").exists());
        accepted
    };
    assert!(accepts(&|_| ()));
    for name in ["larch", "commit", "SHA256SUMS"] {
        assert!(!accepts(&|shared| {
            fs::remove_file(shared.join(name)).expect("remove");
        }));
        assert!(!accepts(&|shared| {
            fs::write(shared.join(name), "other").expect("alter");
        }));
    }
    assert!(!accepts(&|shared| {
        let status = isolated("bash", shared)
            .args([
                "-c",
                "echo other > commit && sha256sum larch commit > SHA256SUMS",
            ])
            .status()
            .expect("another commit");
        assert!(status.success());
    }));
}

/// After a merge both scanners read every commit that main holds.
#[test]
fn the_after_merge_secret_scans_read_the_full_history() {
    let workflow = read(AFTER_MERGE);
    let jobs = jobs(&workflow);
    let scan = |scanner: &str| {
        let (id, job) = jobs
            .iter()
            .find(|(_, job)| job.contains(scanner))
            .unwrap_or_else(|| panic!("no job has {scanner}"));
        // `larch red-main` reads no log of a job with this word in its name.
        assert!(id.contains("secret"), "{id}");
        assert!(!job.contains("continue-on-error"), "{id}");
        // So it has no condition, and its name begins with its id.
        let keys = job
            .lines()
            .filter_map(|line| line.strip_prefix("    "))
            .filter(|line| !line.starts_with([' ', '#']))
            .collect::<Vec<_>>();
        let name = format!("name: {id} ${{{{ matrix.part }}}}");
        let runner = "runs-on: ubuntu-24.04";
        let wanted = if id == "secrets" {
            vec![runner, "timeout-minutes: 30", "env:", "steps:"]
        } else {
            vec![&*name, runner, "timeout-minutes: 30", "strategy:", "steps:"]
        };
        assert_eq!(keys, wanted, "{id}");
        assert!(job.contains("          fetch-depth: 0\n"), "{id}");
        job
    };
    scan("uses: ./.github/actions/gitleaks-bootstrap\n");
    let secrets = scan("uses: trufflesecurity/trufflehog@");
    // This is its last step, in full.
    let steps = secrets
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let (_, scan) = steps
        .split_once("      - name: Scan this part of the history with TruffleHog\n")
        .expect("scan");
    assert_eq!(
        scan.trim_end(),
        "        if: ${{ !cancelled() }}\n        uses: trufflesecurity/trufflehog@4ef51f69ca6347aaa76a5e64a87eac9c0c909f71\n        with:\n          version: 3.100.1\n          path: ./\n          base: ${{ matrix.base }}\n          head: ${{ matrix.head || github.sha }}\n          extra_args: --only-verified"
    );
    // The first part has no base, each other one begins where the one before ends,
    // and the last ends with the commit of the run. So no commit is left out.
    let (_, matrix) = secrets
        .split_once("      fail-fast: false\n      matrix:\n        include:\n")
        .expect("matrix");
    let (matrix, _) = matrix.split_once("    steps:\n").expect("steps");
    let mut heads = matrix
        .lines()
        .filter_map(|line| line.strip_prefix("            head: "))
        .collect::<Vec<_>>();
    assert_eq!(heads.pop(), Some("\"\""));
    assert_eq!(heads.len(), 2, "three parts");
    let mut wanted = String::new();
    let mut base = "\"\"";
    for (part, head) in (1..).zip(heads.iter().copied().chain(["\"\""])) {
        let entry = format!(
            "          - part: {part}\n            base: {base}\n            head: {head}\n"
        );
        wanted.push_str(&entry);
        base = head;
    }
    assert_eq!(matrix, wanted);
    for head in heads {
        assert!(head.len() == 40 && head.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    let scans = |path: &str, step: &str| {
        step_script(path, step)
            .lines()
            .filter(|line| line.starts_with("scan_history \""))
            .map(|line| line.replace("${BASE}..", ""))
            .collect::<Vec<_>>()
    };
    let full = scans(AFTER_MERGE, "Scan the full git history");
    assert_eq!(full.len(), 2);
    // The second scan runs also when the first one is red.
    assert!(full.iter().all(|scan| scan.ends_with(" || red=1")));
    assert_eq!(full, scans(".github/workflows/ci.yaml", "Scan git history"));
}

/// The checkouts of a workflow or an action that leave the job's token for
/// later steps, each named by its job. It reads every line, so that no
/// checkout is missed, and judges each step by itself.
fn checkouts_that_keep_the_token(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut job = String::new();
    let mut keeping = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let named = line.strip_prefix("  ").and_then(|id| id.strip_suffix(':'));
        if let Some(id) = named.filter(|id| !id.starts_with([' ', '#'])) {
            id.clone_into(&mut job);
        }
        if line.trim_start().starts_with('#') || !line.contains("actions/checkout@") {
            continue;
        }
        let withheld = lines[index + 1..]
            .iter()
            .map(|line| line.trim())
            .take_while(|line| !line.starts_with("- "))
            .any(|line| line == "persist-credentials: false");
        if !withheld {
            keeping.push(job.clone());
        }
    }
    keeping
}

/// `actions/checkout` stores the job's token for later steps unless it is told
/// not to.
#[test]
fn a_checkout_keeps_the_token_only_for_a_job_that_fetches() {
    let github = repository_root().join(".github");
    let mut files = Vec::new();
    for entry in fs::read_dir(github.join("workflows")).expect("workflows") {
        files.push(entry.expect("workflow").path());
    }
    for action in fs::read_dir(github.join("actions")).expect("actions") {
        for entry in fs::read_dir(action.expect("action").path()).expect("action files") {
            files.push(entry.expect("action file").path());
        }
    }
    files.retain(|path| {
        path.extension()
            .is_some_and(|kind| kind == "yaml" || kind == "yml")
    });
    files.sort();
    let mut keeping = Vec::new();
    for path in files {
        let name = path.strip_prefix(&github).expect("inside").display();
        for job in checkouts_that_keep_the_token(&fs::read_to_string(&path).expect("read")) {
            keeping.push(format!("{name} {job}"));
        }
    }
    // The scans fetch history, and both looks at receipts read a partial clone.
    assert_eq!(
        keeping,
        [
            "workflows/ci.yaml receipt-recall",
            "workflows/ci.yaml gitleaks",
            "workflows/ci.yaml trufflehog",
            "workflows/receipt-check.yaml receipt-check"
        ]
    );

    // A setting counts for its own step alone.
    let setting = "        with:\n          persist-credentials: false\n";
    let step = "      - uses: actions/checkout@v6\n";
    assert_eq!(
        checkouts_that_keep_the_token(&format!("  one:\n{step}{setting}{step}  two:\n{step}")),
        ["one", "two"]
    );
}

/// `CodeQL` scans main alone, whole, and with no more rights than it needs.
#[test]
fn codeql_scans_each_merge_and_no_pull_request() {
    let workflow = read(CODEQL);
    let (head, jobs) = workflow.split_once("\njobs:\n").expect("jobs");
    assert!(head.ends_with(
        "\non:\n  push:\n    branches:\n      - main\n\nconcurrency:\n  group: codeql-main\n  \
         cancel-in-progress: false\n\npermissions:\n  contents: read\n"
    ));
    let (analyze, findings) = jobs.split_once("\n  findings:\n").expect("two jobs");
    let (analyze, checks) = analyze
        .split_once("      - name: Refuse a Rust scan that misses code\n")
        .expect("the check of the Rust scan");
    assert!(checks.starts_with("        if: matrix.language == 'rust'\n"));
    // Only a good scan of main saves the cache, under the exact key.
    let save = "      - name: Save the dependencies of the Rust scan
        if: github.ref == 'refs/heads/main' && matrix.language == 'rust' && \
                steps.rust-deps.outputs.cache-hit != 'true'
        uses: actions/cache/save@caa296126883cff596d87d8935842f9db880ef25 # v5.1.0
        with:
          path: |
            ~/.cargo/registry
            /tmp/codeql-target
          key: ${{ steps.main-cache-keys.outputs.codeql-rust-deps }}
";
    let (checks, rest) = checks
        .split_once(save)
        .expect("the save, after all checks");
    assert!(rest.trim_start().starts_with("# A scan with findings is green"));
    assert!(!checks.contains("uses: ") && !checks.contains("continue-on-error"));
    assert_eq!(checks.matches("        if: ").count(), 1);
    // The whole job, so that no setting of the scan changes unseen.
    let lines: Vec<_> = analyze
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    let codeql = "536ab0cf61cdc964bbc218ac93b5274e7c297b2c # v4.39.7";
    let cache = "caa296126883cff596d87d8935842f9db880ef25 # v5.1.0";
    assert_eq!(
        lines,
        [
            "analyze:",
            "name: Analyze (${{ matrix.language }})",
            "runs-on: ubuntu-24.04",
            "timeout-minutes: 40",
            "permissions:",
            "contents: read",
            "security-events: write",
            "strategy:",
            "fail-fast: false",
            "matrix:",
            "language: [actions, c-cpp, rust]",
            "env:",
            "CODEQL_EXTRACTOR_RUST_OPTION_CARGO_CFG_OVERRIDES: \"-test\"",
            "CODEQL_EXTRACTOR_RUST_OPTION_CARGO_FEATURES: default",
            "CODEQL_EXTRACTOR_RUST_OPTION_CARGO_TARGET_DIR: /tmp/codeql-target",
            "CODEQL_EXTRACTOR_RUST_OPTION_TRAP_COMPRESSION: none",
            "steps:",
            "- uses: actions/checkout@8e8c483db84b4bee98b60c0593521ed34d9990e8 # v6.0.1",
            "with:",
            "persist-credentials: false",
            "- uses: ./.github/actions/rust-toolchain",
            "if: matrix.language == 'rust'",
            "with:",
            "step: start",
            "- id: main-cache-keys",
            "if: matrix.language == 'rust'",
            "uses: ./.github/actions/main-cache-keys",
            "- id: rust-deps",
            "if: matrix.language == 'rust'",
            &format!("uses: actions/cache/restore@{cache}"),
            "with:",
            "path: |",
            "~/.cargo/registry",
            "/tmp/codeql-target",
            "key: ${{ steps.main-cache-keys.outputs.codeql-rust-deps }}",
            "- name: Discard a partial restore",
            "if: matrix.language == 'rust' && steps.rust-deps.outputs.cache-hit != 'true'",
            "run: rm -rf ~/.cargo/registry /tmp/codeql-target",
            &format!("- uses: github/codeql-action/init@{codeql}"),
            "with:",
            "languages: ${{ matrix.language }}",
            "build-mode: none",
            "tools: linked",
            "config-file: ${{ matrix.language == 'rust' && './.github/codeql/rust.yml' || '' }}",
            "- uses: ./.github/actions/rust-toolchain",
            "if: matrix.language == 'rust'",
            "with:",
            "step: wait",
            &format!("- uses: github/codeql-action/analyze@{codeql}"),
            "id: scan",
            "with:",
            "category: /language:${{ matrix.language }}",
            "upload-database: ${{ matrix.language != 'rust' }}",
        ]
    );
    assert!(findings.starts_with(
        "    needs: analyze\n    runs-on: ubuntu-24.04\n    timeout-minutes: 5\n    \
         permissions:\n      security-events: read\n    steps:\n"
    ));
    assert!(!findings.contains("uses: ") && !findings.contains("continue-on-error"));
}

/// The Rust scan fails if the extractor left out a file, or could read many of them
/// only in part.
#[test]
fn a_rust_scan_that_misses_code_fails() {
    let checked = |archive: &str, extraction: &str| {
        let directory = tempfile::tempdir().expect("directory");
        let root = directory.path();
        for path in [
            "crates/one/src/lib.rs",
            "crates/one/src/tests.rs",
            "crates/one/src/two/tests/three.rs",
            "crates/one/src/two/four_tests.rs",
            "crates/one/tests/two.rs",
            ".github/codeql/rust.yml",
            "database/log/database-trace-command-1.log",
        ] {
            fs::create_dir_all(root.join(path).parent().expect("folder")).expect("folder");
            fs::write(root.join(path), "").expect("file");
        }
        fs::write(
            root.join(".github/codeql/rust.yml"),
            read(".github/codeql/rust.yml"),
        )
        .expect("configuration");
        fs::write(
            root.join("database/log/database-trace-command-1.log"),
            extraction,
        )
        .expect("log");
        fs::write(root.join("archive.txt"), archive).expect("archive");
        larch_test_support::write_program(
            &root.join("unzip"),
            "#!/bin/bash\n[ \"$*\" = '-Z1 database/src.zip' ] && cat archive.txt\n",
        );
        let path = std::env::var_os("PATH").expect("PATH");
        let paths = std::iter::once(root.to_owned()).chain(std::env::split_paths(&path));
        let script = step_script(CODEQL, "Refuse a Rust scan that misses code");
        let output = isolated("bash", root)
            .args(["-c", &script])
            .env("PATH", std::env::join_paths(paths).expect("PATH"))
            .env("RUNNER_TEMP", root)
            .env("GITHUB_WORKSPACE", "/work/larch")
            .env("DATABASE", "database")
            .output()
            .expect("check");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "");
        output.status.success()
    };
    let whole = "work/larch/crates/one/src/lib.rs\nwork/registry/other.rs\n";
    let log = |warnings: usize, modules: usize| {
        "WARN x.rs:1:1: macro expansion failed for 'y'\n".repeat(warnings)
            + &"INFO x.rs:1:1: semantic analyzer unavailable (not included)\n".repeat(modules)
            + "INFO total duration: 2min\n"
    };
    assert!(checked(whole, &log(0, 0)));
    assert!(checked(whole, &log(10, 40)));
    assert!(!checked("work/registry/other.rs\n", &log(0, 0)));
    assert!(!checked("", &log(0, 0)));
    assert!(!checked(whole, &log(11, 0)));
    assert!(!checked(whole, &log(0, 41)));
    let unparsed = "WARN x.rs:1:1: expected an item\n".repeat(11);
    assert!(!checked(whole, &(unparsed + &log(0, 0))));
    for lost in [
        "ERROR Failed to write trap file for: x.rs: y\n",
        "WARN unable to archive x.rs: y\n",
    ] {
        assert!(!checked(whole, &(lost.to_owned() + &log(0, 0))), "{lost}");
    }
    assert!(!checked(whole, ""), "a log without the extractor's own end");
}

/// A scan is red until GitHub has taken its results in, since `findings` would else
/// read the alerts of an earlier one.
#[test]
fn a_scan_whose_results_github_did_not_take_in_fails() {
    // `answers` are the statuses that GitHub gives, one after the other.
    let taken_in = |sarif: &str, answers: &[&str]| {
        let directory = tempfile::tempdir().expect("directory");
        let root = directory.path();
        fs::write(root.join("answers"), answers.join("\n") + "\n").expect("answers");
        larch_test_support::write_program(
            &root.join("gh"),
            "#!/bin/bash\n\
             [ \"$*\" = 'api repos/o/r/code-scanning/sarifs/id --jq .processing_status' ] || exit 9\n\
             echo 'secret: from gh' >&2\n\
             read -r answer < answers\n\
             sed 1d answers > left && mv left answers\n\
             [ -n \"$answer\" ] && echo \"$answer\"\n",
        );
        larch_test_support::write_program(&root.join("sleep"), "#!/bin/bash\n");
        let path = std::env::var_os("PATH").expect("PATH");
        let paths = std::iter::once(root.to_owned()).chain(std::env::split_paths(&path));
        let script = step_script(CODEQL, "Refuse results that GitHub didn't take in");
        let output = isolated("bash", root)
            .args(["-c", &script])
            .env("PATH", std::env::join_paths(paths).expect("PATH"))
            .env("GITHUB_REPOSITORY", "o/r")
            .env("SARIF", sarif)
            .output()
            .expect("wait");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "");
        let text = String::from_utf8(output.stdout).expect("UTF-8");
        assert!(!text.contains("secret"), "{text}");
        assert_eq!(text.is_empty(), output.status.success());
        output.status.success()
    };
    assert!(taken_in("id", &["complete"]));
    assert!(taken_in("id", &["pending", "", "complete"]), "slow, and once unread");
    assert!(!taken_in("id", &["failed", "complete"]));
    assert!(!taken_in("id", &["pending"; 11]));
    assert!(!taken_in("id", &[]), "no answer");
    assert!(!taken_in("", &["complete"]), "nothing was handed in");
}

/// A new alert outside the tests turns the run red, and so does an answer that can't
/// be read. The public log says no more of an alert than its number, and whether it is in
/// test code.
#[test]
fn a_new_code_scanning_alert_turns_main_red() {
    let findings = |pages: &str, status: u8| {
        let directory = tempfile::tempdir().expect("directory");
        let root = directory.path();
        fs::write(root.join("answer"), pages).expect("answer");
        larch_test_support::write_program(
            &root.join("gh"),
            &format!(
                "#!/bin/bash\n\
                 [ \"$*\" = 'api --paginate repos/o/r/code-scanning/alerts?state=open&ref=refs/heads/main&per_page=100' ] || exit 9\n\
                 echo 'secret: from gh' >&2\ncat answer\nexit {status}\n"
            ),
        );
        let path = std::env::var_os("PATH").expect("PATH");
        let paths = std::iter::once(root.to_owned()).chain(std::env::split_paths(&path));
        let script = step_script(CODEQL, "Refuse a new alert outside the tests");
        let output = isolated("bash", root)
            .args(["-c", &script])
            .env("PATH", std::env::join_paths(paths).expect("PATH"))
            .env("RUNNER_TEMP", root)
            .env("GITHUB_REPOSITORY", "o/r")
            .env("GITHUB_SERVER_URL", "https://github.com")
            .output()
            .expect("findings");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "");
        let text = String::from_utf8(output.stdout).expect("UTF-8");
        assert!(!text.contains("secret"), "{text}");
        (output.status.success(), text)
    };
    let alert = |number: &str, classes: &str| {
        format!(
            r#"{{"number":{number},"state":"open","rule":{{"id":"secret"}},"most_recent_instance":{{"classifications":{classes},"location":{{"path":"secret"}}}}}}"#
        )
    };
    let page = |alerts: &[String]| format!("[{}]", alerts.join(","));
    let line = |kind: &str, number: u8, place: &str| {
        format!(
            "::{kind}::new alert {number}{place}: https://github.com/o/r/security/code-scanning/{number}\n"
        )
    };
    let summary = |open: u8, new: u8| {
        format!("{open} alerts are open, {new} of them new outside the tests\n")
    };

    assert_eq!(findings("[]", 0), (true, summary(0, 0)));
    let in_test = page(&[alert("28", r#"["test"]"#)]);
    let warned = line("warning", 28, " in test code");
    assert_eq!(
        findings(&in_test, 0),
        (true, warned.clone() + &summary(1, 0))
    );
    // On the second page.
    for classes in ["[]", r#"["generated"]"#] {
        let new = format!("{in_test}{}", page(&[alert("7", classes)]));
        let refused = warned.clone() + &line("error", 7, "") + &summary(2, 1);
        assert_eq!(findings(&new, 0), (false, refused));
    }

    let unread = (
        false,
        "::error::the open alerts could not be read\n".to_owned(),
    );
    for answer in ["[]", &in_test] {
        assert_eq!(findings(answer, 1), unread, "a failed request");
    }
    for answer in [
        String::new(),
        "{}".to_owned(),
        "secret".to_owned(),
        format!("{in_test}{{}}"),
        page(&[alert(r#""secret""#, "[]")]),
        page(&[alert("1.5", "[]")]),
        page(&[alert("-7", "[]")]),
        page(&[alert("9223372036854775808", r#"["test"]"#)]),
        format!("{in_test}{in_test}"),
        page(&[alert("29", r#""not-a-test""#)]),
        page(&[alert("29", "null")]),
        page(&[alert("29", "[1]")]),
    ] {
        assert_eq!(findings(&answer, 0), unread, "{answer}");
    }
}
