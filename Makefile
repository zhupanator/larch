# Larch Makefile
# Thin wrapper around pre-commit. Linter definitions live in .pre-commit-config.yaml.

# No recipe gets a credential of the caller: what it runs is the code of a branch,
# and its output is kept. `gh` signs in by `gh auth login`. Make 3.81 gives
# `$(shell)` the caller's whole environment, so use none that starts such code.
include crates/larch-core/data/credential-names.mk
ifeq ($(strip $(CREDENTIAL_NAMES)),)
$(error the list of credential names is empty)
endif
override CREDENTIALS := $(filter $(CREDENTIAL_NAMES),$(.VARIABLES))
$(foreach name,$(CREDENTIALS),$(if $(filter command,$(origin $(name))),$(error make would give $(name) to every recipe; leave it out)))
unexport $(CREDENTIALS)

CARGO_DENY_VERSION ?= 0.22.2

# On a Mac, what compiles or tests larch waits for a turn in the queue of
# `make validate` (docs/heavy-runs.md): SHARED_TURN and HEAVY_TURN stand before
# such commands. They are empty on Linux, on GitHub, and below a run that has a
# turn already, which sets LARCH_TURN. The driver is brought up to date first.
VALIDATE_DRIVER := target/validate/larch-validate
ifeq ($(or $(wildcard /proc/self),$(filter true,$(GITHUB_ACTIONS)),$(filter held,$(LARCH_TURN))),)
TURN = env -u MAKEFLAGS -u MFLAGS make -s -f Makefile $(VALIDATE_DRIVER) && exec $(VALIDATE_DRIVER)
SHARED_TURN = sh -c '$(TURN) shared -- "$$@"' turn
HEAVY_TURN = sh -c '$(TURN) heavy --shown "$$@"' turn
# Of `sh -c SCRIPT -- --label NAME -- cargo ...`, the eighth word.
MARK_TURN = sh -c 'if test "$$8" = cargo; then $(TURN) shared -- "$$@"; else exec "$$@"; fi' turn
else
TURN =
SHARED_TURN =
HEAVY_TURN =
MARK_TURN =
endif
# `timing harness-mark` is Rust-owned (#8083). The dependency-free
# `larch-harness-mark` boundary lets developer and CI harnesses start that timer
# without compiling the released CLI. The separate target directory keeps this
# build out of `target/debug/larch`, which several harnesses probe to decide
# whether their Rust-owned assertions run; wrapping a harness must not change
# which assertions it selects. The standard-library-only sources compile with
# `rustc`, avoiding Cargo workspace setup on the first timer invocation. A
# temporary binary moves into place atomically so local parallel harnesses never
# execute a partial helper. The two values are sampled before that build starts
# so the timer can emit a cold-or-warm bootstrap diagnostic before the child.
# A harness that runs Cargo takes its turn first, so the wait is in no figure.
HARNESS_MARK ?= $(MARK_TURN) sh -c 'timer=target/harness-mark/larch-harness-mark; LARCH_HARNESS_BOOTSTRAP_START_NS="$$(date +%s)000000000"; if test ! -x "$$timer" || test Makefile -nt "$$timer" || test crates/larch-harness-mark/src/main.rs -nt "$$timer" || test crates/larch-harness-mark/src/harness_mark.rs -nt "$$timer"; then LARCH_HARNESS_BOOTSTRAP_KIND=cold; else LARCH_HARNESS_BOOTSTRAP_KIND=warm; fi; export LARCH_HARNESS_BOOTSTRAP_START_NS LARCH_HARNESS_BOOTSTRAP_KIND; if test "$$LARCH_HARNESS_BOOTSTRAP_KIND" = cold; then mkdir -p target/harness-mark || exit 1; build_directory=$$(mktemp -d target/harness-mark/.build.XXXXXX) || exit 1; if ! rustc --edition=2024 --crate-name larch_harness_mark crates/larch-harness-mark/src/main.rs -o "$$build_directory/larch-harness-mark"; then rmdir "$$build_directory" || true; exit 1; fi; if ! mv "$$build_directory/larch-harness-mark" "$$timer"; then rmdir "$$build_directory" || true; exit 1; fi; rmdir "$$build_directory" || true; fi; exec "$$timer" "$$@"' --

.PHONY: lint lint-only test-harnesses test-harnesses-1 shellcheck markdownlint jsonlint actionlint agent-lint agnix gitleaks trufflehog setup test-redact test-scrub-log-secrets test-redact-tmpdir-paths test-append-tool-failure test-append-execution-issue test-collect-agent-results test-blocker test-audit-runs test-check-clean-tree test-check-main-sync test-check-scope-reduction-marker test-plan-review-scope-anchor test-persist-retally-step3-env test-lib-scope-anchor-handoff test-check-stale-plugin test-cache-root-validation test-finalize-sanity-check test-verify-skill-called test-hook-anti-read-poll test-classify-bump test-git-push test-lint-no-raw-stderr-after-quiet-init test-lint-readability-preamble test-design-structure test-decompose-panel-dispatch test-decompose-aggregator test-decompose-file-issues test-design-driver test-design-clarify test-design-publish test-design-postplan-emit test-invoke-plan-validator test-file-design-oos test-emit-plan test-gate-b-dedup-plan test-trailer-helpers test-emit-design-plan-preview test-check-plan-size test-parse-plan-commands test-validate-plan-commands test-step3-review-cap test-run-step3-review test-plan-review-loop test-tally-plan-review test-finalize-plan test-step0b-router-flag-recovery test-scout-plan-archetypes-wrapper test-dispatch-plan-review-panel test-phantom-probe-with-warn test-implement-structure test-oos-disposition-gate test-implement-preflight test-implement-fence-shape test-architectural-guidelines-step test-prompt-text test-step2-dispatch test-refresh-run-logs  test-run-negotiation-round test-launch-claude-subprocess test-launch-claude-review test-dispatch-with-waterfall test-run-external-agent test-run-external-agent-args test-implement-bootstrap test-implement-bootstrap-invoke test-implement-finalize test-flush-execution-issues test-post-tracking-issue test-commit-implementation test-review-and-fix-commit-fixes test-generate-code-flow-diagram test-review-and-fix-write-rejected test-step-16-17 test-write-final-report write-final-report-rust-harness write-final-report-bash-harness test-step-18b-final-report test-token-cost test-render-cost-line test-harness-shards-coverage test-research-structure test-review-structure test-gather-context test-gather-branch-context test-review-core test-dispatch-panel-core test-dispatch-panel-core-dynamic test-dispatch-panel-reuse test-dispatch-panel-limits test-scout-dynamic-archetypes test-dispatch-plan-voters test-collect-findings test-aggregate-findings test-prune-nit-findings test-tally-code-votes test-check-reviewer-failure-threshold test-dispatch-code-voters test-emit-tally test-log-phase test-review-and-fix test-review-and-fix-dispatch test-review-and-fix-convergence test-review-and-fix-parsers test-tracking-issue-write test-larch-log test-capture-session-transcript test-larch-logs-manifest test-larch-logs-batches test-compose-plan-goals-test test-compose-collector-failure-log test-tracking-issue-summary test-tracking-issue-read-sentinel test-compose-review-findings test-token-tally test-token-ledger test-token-report test-timing-ledger test-token-vendor-scrapers test-token-claude-source test-review-and-fix-check-changes test-check-mid-run-dirty-tree test-check-phantom-dirty test-check-reviewers test-degraded-tools-gate test-external-tool-registry test-get-issue-context eval-research test-wait-for-reviewers test-classify-diff-mode test-analyze test-compute-pr-line-counts test-review-and-fix-step5 test-run-step2-dispatch test-prompt-template-invariants test-verify-run-log-completeness test-design-log-publish test-fluff-analysis

.PHONY: test-findings-classification test-review-findings-classification test-review-and-fix-step5-starting-round test-file-bug-structure test-learn-from-bugs-structure
.PHONY: test-prompt-template-invariants
.PHONY: store-git check-stored-git store-whole-run-git check-whole-run-git
.PHONY: test-larch-log-write-round
.PHONY: test-scout-dynamic-archetypes
.PHONY: test-plan-review test-plan-review-panel
.PHONY: test-git-commit-only
.PHONY: test-promote-release test-release-finish test-release-prepare test-release-set-version
.PHONY: test-auto-fix-plan-commands test-design-step2b-drafter test-gate-b-apply-mode
.PHONY: test-token-report-dedup test-token-cost-per-bucket test-render-cost-line-realism test-token-report-summary-format test-parse-bootstrap-routing-envelope
.PHONY: agent-sync
.PHONY: test-bgjob
.PHONY: test-step-7a step-7a-bash-harness
.PHONY: test-oos-disposition-gate oos-disposition-gate-bash-harness
.PHONY: test-flush-execution-issues flush-execution-issues-bash-harness
.PHONY: test-review-dispatch-panel
.PHONY: test-stall-recovery-report test-stall-recovery-report-1 test-stall-recovery-report-2 test-stall-recovery-report-3 test-stall-recovery-report-4 test-stall-recovery-report-5 test-step-18b-final-report
.PHONY: test-resolve-upstream-larch-repo
.PHONY: test-design-pause-resume
.PHONY: test-design-step1d5
.PHONY: test-review-design-step3-loop
.PHONY: test-read-result-env
.PHONY: test-launch-codex-exec test-launch-drafters test-launch-ci-fixers test-implement-launchers
.PHONY: test-design-multi-round-integration test-lib-design-round-artifacts test-step3-orchestrator-fence test-design-step3-state
.PHONY: test-no-grouped-reuse-guard test-review-and-fix-record-timing test-review-and-fix-step5-loop-timing test-record-plan-review-round-timing test-reviewer-prune test-lib-prune-decision test-fluff-analysis-corpus test-voter-calibration test-difficulty-calibration
# CI splits `lint` into `lint-only` (pre-commit) and `test-harnesses`
# (regression harnesses). `lint` remains the local-dev convenience target
# that runs both, defined in terms of the two split targets to prevent drift.
lint: test-harnesses rust-lint lint-only

.PHONY: rust-check rust-clippy-binary release-driver rust-fmt rust-clippy rust-build rust-test rust-deny rust-lint rebalance-tests

# The larch binary that the Rust-owned changed-path clippy gate runs through, unless the
# caller already supplied a prebuilt LARCH_BINARY: the one that `make push-check` keeps for
# all clones of a Mac, if the files kept with it are those of this clone, else a new build.
# Sets `larch`.
CLIPPY_LARCH = larch="$${HOME:-}/.cache/larch-validate/push/larch/target/debug/larch"; \
	files="$$(cd "$${larch%/target/*}" 2>/dev/null && find crates .claude-plugin -type f)"; \
	case "$$files" in *crates/larch-cli/src/checks_rust_clippy_commands.rs*) ;; *) larch="" ;; esac; \
	if [ ! -x "$$larch" ] || \
		[ "$$(cksum $$files 2>/dev/null)" != "$$(cd "$${larch%/target/*}" && cksum $$files)" ]; then \
		cargo build --quiet --locked --package larch-cli --bin larch || exit 1; \
		larch="$$(pwd -P)/target/debug/larch"; \
	fi

# Says which one that is.
rust-clippy-binary:
	@$(CLIPPY_LARCH); echo "$$larch"

# Build the driver that runs /release from this checkout. It is never shipped, so
# larch's own crates skip optimization; that is most of the compile time. The
# dependencies keep the release settings and so stay shared with other release
# builds. The old executable goes first: a failed build must leave none to run. So a
# second build here takes the driver from a release that runs in this checkout.
#
# rustc gets 8 threads for larch's own crates, which about halves the build. They are
# an unstable part of rustc, as in `make validate`, see `in_parallel` in
# crates/larch-validate/src/checks.rs: so they have a time limit, allow no unstable
# feature, and a build that failed is done as usual. Cargo starts the program below in
# the place of rustc for this build alone. The archive that is published is built by
# `larch release build-assets`, without any of this.
RELEASE_DRIVER_RUSTC := target/release-driver-rustc
RELEASE_DRIVER_CRATES := larch-adapters larch-cli larch-core larch-harness-mark larch-lint
release-driver:
	@rm -f target/release/larch
	@mkdir -p target
	@printf '%s\n' '#!/bin/sh' '[ -z "$$LARCH_RUSTC_THREADS" ] ||' \
		'    RUSTC_BOOTSTRAP=1 exec perl -e "alarm shift; exec @ARGV or exit 126" 240 "$$@" -Zthreads=8 -Zallow-features= -Fstable-features' \
		'exec "$$@"' > $(RELEASE_DRIVER_RUSTC).$$$$ \
		&& chmod +x $(RELEASE_DRIVER_RUSTC).$$$$ && mv -f $(RELEASE_DRIVER_RUSTC).$$$$ $(RELEASE_DRIVER_RUSTC)
	@build() { \
		cargo build --quiet --locked --release --package larch-cli --target-dir "$(CURDIR)/target" \
			--config "build.rustc-workspace-wrapper='$(RELEASE_DRIVER_RUSTC)'" \
			$(foreach crate,$(RELEASE_DRIVER_CRATES),--config 'profile.release.package.$(crate).opt-level=0'); \
	}; \
	unset LARCH_RUSTC_THREADS; \
	(LARCH_RUSTC_THREADS=1; export LARCH_RUSTC_THREADS; build) \
		|| { echo "the driver's build failed with 8 threads; now as usual" >&2; build; }

# `/release` runs these two before it has a driver. The driver of this checkout
# does the rest: it checks the flags and starts the lifecycle, or moves the
# checkout to a merged commit and builds the driver there.
RELEASE_LARCH := CLAUDE_PLUGIN_ROOT="$(CURDIR)" LARCH_BINARY="$(CURDIR)/target/release/larch" "$(CURDIR)/scripts/larch.sh"
release-begin: release-driver
	@$(RELEASE_LARCH) release begin --arguments="$$RELEASE_ARGUMENTS" --parent-context="$$LIFECYCLE_PARENT_CONTEXT"

release-driver-source: release-driver
	@$(RELEASE_LARCH) release driver-source --commit="$${DRIVER_SOURCE:?}"

# `/rebalance-tests` runs this with its flags in ARGS.
rebalance-tests:
	@cargo build --locked --release --package larch-cli --target-dir "$(CURDIR)/target"
	@$(RELEASE_LARCH) rebalance-tests run $(ARGS)

rust-check:
	@if [ -z "$${LARCH_BINARY:-}" ]; then $(CLIPPY_LARCH); export LARCH_BINARY="$$larch"; fi; \
	CLAUDE_PLUGIN_ROOT="$$(pwd -P)" scripts/larch.sh checks rust-clippy --repo-root "$$(pwd -P)" --changed-from-git

rust-fmt:
	cargo fmt --all -- --check

rust-clippy:
	$(SHARED_TURN) cargo clippy --workspace --all-targets --all-features --locked --keep-going -- -D warnings

rust-build:
	$(SHARED_TURN) cargo build --workspace --all-targets --all-features --locked

# All Rust tests with plain `cargo test`: one process for each test program,
# not for each test. Eight tests at a time were faster than sixteen (#10057).
# The runner removes the homes of the ended run, whatever its result.
RUST_TEST_THREADS ?= 8
rust-test:
	@$(if $(HEAVY_TURN),$(HEAVY_TURN) rust-test 0) sh -c 'result=0; \
	cargo test --workspace --all-features --locked --no-fail-fast -- --test-threads "$$1" || result=$$?; \
	crates/larch-test-support/isolation/run-test.sh --clean; \
	exit "$$result"' rust-test "$(RUST_TEST_THREADS)"

# The prepared git repositories of the tests (docs/rust-testing.md): write them
# with the installed git, or compare the stored ones with new ones.
store-git:
	cargo run --quiet --locked --package larch-test-support --bin store-git -- write

check-stored-git:
	cargo run --quiet --locked --package larch-test-support --bin store-git -- check

# What git answers in the whole runs of /implement-epic: run them with the
# installed git, and store its answers, or compare the stored ones with them.
WHOLE_RUN_GIT := $(CURDIR)/target/whole-run-git.txt

store-whole-run-git check-whole-run-git:
	mkdir -p target
	rm -f "$(WHOLE_RUN_GIT)"
	LARCH_COLLECT_GIT="$(WHOLE_RUN_GIT)" cargo test --quiet --locked --package larch-cli --lib whole_run
	cargo run --quiet --locked --package larch-test-support --bin store-git -- \
		whole-run $(if $(filter store%,$@),write,check) "$(WHOLE_RUN_GIT)"

rust-lint:
	$(SHARED_TURN) cargo run --quiet --locked --package larch-cli -- lint all

rust-deny:
	@test "$$(cargo deny --version)" = "cargo-deny $(CARGO_DENY_VERSION)" \
		|| (printf '%s\n' "ERROR: make rust-deny requires cargo-deny $(CARGO_DENY_VERSION)" >&2; exit 1)
	cargo deny --locked --all-features check

lint-only:
	pre-commit run --all-files

# Validation of a commit on the Mac (docs/validate.md). For larch development
# only. The driver uses the standard library alone, so rustc builds it in
# seconds, and the linters wait for no Cargo build.
.PHONY: validate validate-clean validate-watch-worker validate-wait validate-quick validate-tools validate-linters push-check heavy quick
VALIDATE_PINS := crates/larch-validate/src/pins.rs .github/workflows/requirements-lint.txt .github/workflows/requirements-agent-linters.txt
# One directory for each set of versions, so that no version replaces another.
VALIDATE_TOOLS = $(HOME)/.cache/larch-validate/tools/$$(cat $(VALIDATE_PINS) | cksum | cut -d' ' -f1)
VALIDATE_RUN = LARCH_VALIDATE_TOOLS="$(VALIDATE_TOOLS)" PATH="$(VALIDATE_TOOLS)/bin:$$PATH" $(VALIDATE_DRIVER)

# TESTS=all takes the tests too that are left to GitHub.
VALIDATE_TESTS = $(if $(TESTS),--tests $(TESTS))
# See docs/validate.md for who may use them.
VALIDATE_CLASS = $(if $(filter 1,$(REPAIR)),--repair) $(if $(filter 1,$(ASAP)),--asap)

$(VALIDATE_DRIVER): $(wildcard crates/larch-validate/src/*.rs) crates/larch-validate/test-sets.tsv crates/larch-core/src/credential_names.rs crates/larch-core/data/credential-names.mk rust-toolchain.toml
	@mkdir -p target/validate
	@rustc --edition=2024 --crate-name larch_validate crates/larch-validate/src/main.rs -o $(VALIDATE_DRIVER).$$PPID && mv $(VALIDATE_DRIVER).$$PPID $(VALIDATE_DRIVER)

# Start in the background, or join an equal request. ARGS takes `--measure`,
# `--threads N` and `--progress DIR`.
validate: $(VALIDATE_DRIVER)
	@$(VALIDATE_RUN) start $(if $(PR),--pr $(PR)) $(VALIDATE_TESTS) $(VALIDATE_CLASS) $(ARGS)

# A branch from before #10056 took the watcher of pull requests out still starts
# its supervisor, which runs this target of main every 30 s and never ends by
# itself. So this ends it, and nothing else. Remove it once no such branch is left.
validate-watch-worker:
	@supervisor=$$(ps -o ppid= -p $$PPID | tr -d ' '); \
	words=$$(ps -ww -o command= -p "$$supervisor"); \
	program="$${words%% supervise *}"; \
	case "$$program" in */watch/larch-validate) ;; *) program= ;; esac; \
	if [ -f "$$program" ] && [ "$$program" != "$$words" ]; then \
		echo "the watcher is gone: ending its supervisor"; kill "$$supervisor"; \
	else \
		echo "the watcher of pull requests is gone, see docs/validate.md"; \
	fi

validate-wait: $(VALIDATE_DRIVER)
	@$(VALIDATE_RUN) wait $(VALIDATE_TESTS)

validate-tools: $(VALIDATE_DRIVER)
	@$(VALIDATE_RUN) tools

# Removes the folder in which this clone's validations run, with its build.
validate-clean: $(VALIDATE_DRIVER)
	@$(VALIDATE_RUN) heavy --clean validate-clean 60 $(VALIDATE_DRIVER) clean $(if $(LARCH_VALIDATE_STATE),"$(LARCH_VALIDATE_STATE)")

# For use while working. It gives no receipt.
validate-quick: $(VALIDATE_DRIVER)
	@$(VALIDATE_RUN) quick $(VALIDATE_TESTS) $(VALIDATE_CLASS)

# Before every push: the linters on the changed files, and larch's own rules with a larch
# that is built already, and Clippy and fast tests while the Mac has room. It takes no turn.
push-check: $(VALIDATE_DRIVER)
	@$(VALIDATE_RUN) push-check

# THE way to start a whole test binary, a suite or a loop of runs on a Mac
# (docs/heavy-runs.md): NAME=unit RUN='cargo test ...', and LIMIT=<seconds> to
# stop it. CLEAN=1 is for deletions: they go first, for 60 s. Only macOS has the service that this spares, so Linux just runs it.
# Make gives the settings of its command line to the shell, which reads them here.
ifneq ($(wildcard /proc/self),)
heavy:
	@sh -c "$${RUN:?names the command to run}"
else
heavy: $(VALIDATE_DRIVER)
	@$(VALIDATE_DRIVER) heavy $(if $(filter 1,$(CLEAN)),--clean) "$$NAME" "$${LIMIT:-0}" sh -c "$${RUN:?names the command to run}"
endif

# Anything else that compiles or tests a part of larch: RUN='cargo test ...'. Up to
# four such commands and quick runs share a turn.
quick:
	@$(if $(SHARED_TURN),$(subst shared,shared $(VALIDATE_CLASS),$(SHARED_TURN))) sh -c "$${RUN:?names the command to run}"

# Every linter that CI runs, at CI's versions. Each prints its output whole, and
# `make -k` runs the others after one fails. VALIDATE_CHANGED=1 gives the
# linters that take files the changed ones only. What the caller set for
# pre-commit is cleared, since it passes a hook that SKIP names unrun. The exit
# code is the linter's own: 126 and above, as for missing tools, says nothing
# about the code.
VALIDATE_HOOKS := markdownlint jsonlint actionlint shellcheck bash-syntax-check
VALIDATE_HOOK_TARGETS := $(addprefix validate-hook-,$(VALIDATE_HOOKS))
VALIDATE_LINTERS := $(VALIDATE_HOOK_TARGETS) validate-lint-rust-fmt validate-lint-agent-lint validate-lint-agnix validate-lint-lintlang
.PHONY: $(VALIDATE_LINTERS)
validate-linters: $(VALIDATE_LINTERS)
VALIDATE_CHANGED ?=
VALIDATE_FILES = $(if $(VALIDATE_CHANGED),--files $$files,--all-files)
VALIDATE_LINT = @export PATH="$(VALIDATE_TOOLS)/bin:$$PATH"; \
	unset SKIP $$(env | sed -n 's/^\(PRE_COMMIT[A-Za-z0-9_]*\)=.*/\1/p'); \
	if ! test -x "$(VALIDATE_TOOLS)/bin/pre-commit"; then echo "FAIL $@: pinned tools are missing. Run 'make validate-tools' once."; exit 127; fi; \
	if out="$$( ($(1)) 2>&1 )"; then echo "ok $@"; else code=$$?; said=FAIL; [ "$$code" -lt 128 ] || said='no result of'; printf '%s %s\n%s\n' "$$said" "$@" "$$out"; exit "$$code"; fi

$(VALIDATE_HOOK_TARGETS): validate-hook-%:
	$(call VALIDATE_LINT,$(if $(VALIDATE_CHANGED),set -f; IFS="$$(printf '\n_')"; IFS="$${IFS%_}"; files="$$(scripts/validate-changed-files.sh)" && )pre-commit run $* $(VALIDATE_FILES))

validate-lint-rust-fmt:
	$(call VALIDATE_LINT,cargo fmt --all -- --check)

validate-lint-agent-lint:
	$(call VALIDATE_LINT,agent-lint --pedantic .)

validate-lint-agnix:
	$(call VALIDATE_LINT,agnix . --strict --target claude-code --config .agnix.toml)

validate-lint-lintlang:
	$(call VALIDATE_LINT,lintlang scan agents .claude/agents skills .claude/skills --min-severity high --fail-on fail)

# Bash regression-harness shards (#1294, #1585, #1911, #2080, #2252, #2262, #2291, #2349, #2366,
# #2386, #5429 — originally 20 shards mixing pytest wrappers with bash scripts; collapsed to 6, then 5
# bash-only shards after pruning 193 pytest-wrapper targets; then to two
# measured Bash-only shards after empty cells accumulated; then to one, since CI
# gives them a built larch and all take seconds).
# Each test-harnesses-N rule below stays on a single physical line (no `\` continuations); the
# test `crates/larch-lint/tests/harness_shards.rs` reads these lines literally.
# Shard members must be direct Bash leaves (recipe-bearing test-* or *-bash-harness
# with no pytest or Cargo invocation). Cargo-focused targets remain available for
# local debugging; rust-full-shards jobs own their required CI coverage.
# The one exception is test-prompt-text: it checks text, and rust-full-shards does
# not run for a pull request that changes only skills or documents.
# Public aggregates and language-specific leaves stay out of shard lists; run
# them through their focused local targets.
# New bash harnesses get appended to one shard line.
ifeq ($(TURN),)
test-harnesses: test-harnesses-1
else
# All shards take one heavy turn, in which this rule isn't there. The options of
# this `make` don't reach them.
$(addprefix test-,harnesses):
	$(HEAVY_TURN) test-harnesses 0 make -k -f Makefile test-harnesses HARNESS_LARCH="$(HARNESS_LARCH)"
endif

test-harnesses-1: test-hook-anti-read-poll test-prompt-template-invariants test-gate-b-apply-mode test-read-result-env test-token-vendor-scrapers test-external-tool-registry test-resolve-upstream-larch-repo test-cache-root-validation test-architectural-guidelines-step test-check-stale-plugin oos-disposition-gate-bash-harness write-final-report-bash-harness step-7a-bash-harness test-prompt-text flush-execution-issues-bash-harness test-fluff-analysis-corpus

test-redact:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib redact_commands::tests

test-scrub-log-secrets:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib redact_commands::tests

test-redact-tmpdir-paths:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib redact_commands::tests

test-reviewer-prune:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_commands::reviewer_prune

test-lib-prune-decision:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib review_core_commands
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_core_contract::

test-append-tool-failure:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration execution_issues_contract::

test-append-execution-issue:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration execution_issues_contract::append_

test-collect-agent-results:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration collector_commands::

test-analyze:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib analyze_issues_commands

test-fluff-analysis:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib fluff_analysis_commands::tests

test-difficulty-calibration:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration difficulty_commands::

test-voter-calibration:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib voter_calibration_commands::tests

test-fluff-analysis-corpus:
	$(HARNESS_MARK) --label $@ -- bash skills/fluff-analysis/scripts/test-fluff-analysis-corpus.sh

test-blocker:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-core --lib prose_blockers

test-audit-runs:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration audit_runs::


test-check-clean-tree:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration cli::clean_tree_reports_clean_and_tracked_or_untracked_dirty_state

test-check-main-sync:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration git_commands::check_main_sync



test-check-scope-reduction-marker:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration dirty_tree::scope_

test-plan-review:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::

test-plan-review-panel:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_dispatch::

test-plan-review-scope-anchor:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::utility_and_persistence

test-lib-scope-anchor-handoff:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib rendering_commands::tests

test-check-stale-plugin:
	$(HARNESS_MARK) --label $@ -- bash scripts/test-check-stale-plugin.sh


test-cache-root-validation:
	$(SHARED_TURN) $(HARNESS_MARK) --label $@ -- bash scripts/test-cache-root-validation.sh

test-finalize-sanity-check:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib implement_finalize_commands::tests

test-token-tally:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib in_process_tests::token::

test-token-ledger:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib in_process_tests::token::

test-token-report:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib in_process_tests::token::
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration token_commands::report_

test-token-report-dedup:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-core --test integration token_scan::historical_transcript_shapes_still_parse_and_deduplicate

test-token-cost-per-bucket:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-core --test integration token_cost::

test-render-cost-line-realism:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-core --test integration token_cost::

test-token-report-summary-format:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib in_process_tests::token::report_renders_recorded_json_markdown_and_compact_modes

test-timing-ledger:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration timing::

test-review-and-fix-record-timing:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_and_fix_commands::

test-review-and-fix-step5-loop-timing:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_and_fix_commands::

test-record-plan-review-round-timing:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::utility_and_persistence



test-token-vendor-scrapers: build-larch-cli
	$(HARNESS_MARK) --label $@ -- env LARCH_BINARY="$(HARNESS_LARCH)" crates/larch-test-support/isolation/no-vendor.sh bash scripts/test-token-vendor-scrapers.sh

test-token-claude-source:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration token_commands::claude_source_
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib in_process_tests::token::claude_source_

test-verify-skill-called:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration -- developer_tooling_commands::verify_skill_called


test-hook-anti-read-poll:
	$(SHARED_TURN) $(HARNESS_MARK) --label $@ -- bash scripts/test-hook-anti-read-poll.sh


# These Rust integration-test entry points are standalone aliases, not
# test-harnesses prerequisites.
test-bgjob:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration bgjob::

test-classify-bump:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration release_prepare::

test-release-prepare:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration release_prepare::

test-release-set-version:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration release_version::

test-release-finish:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib release_publish::tests

# This Rust-only entry point is a standalone alias, not a test-harnesses
# prerequisite.
test-promote-release:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib release_publish::tests::promotion


test-git-push:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration git_commands::push_



test-file-bug-structure:
	$(HARNESS_MARK) --label $@ -- cargo run --quiet --locked --package larch-cli -- lint rule skill-structure

test-learn-from-bugs-structure:
	$(HARNESS_MARK) --label $@ -- cargo run --quiet --locked --package larch-cli -- lint rule skill-structure

test-design-structure:
	$(HARNESS_MARK) --label $@ -- cargo run --quiet --locked --package larch-cli -- lint rule skill-structure

test-design-pause-resume:
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-core --lib design::pause::
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --lib design_pause_commands::

test-decompose-panel-dispatch:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration decompose::panel_

test-decompose-aggregator:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration decompose::aggregate_

test-decompose-file-issues:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration decompose::

test-design-step2b-drafter:
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --lib design_step2b_commands::

test-design-driver:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib design_step1_commands::tests

test-design-clarify:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib clarify_orchestrator::tests

test-design-publish:
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-core --lib design::publish::
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --lib design_publish_commands::
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --test integration design_publish_parity::

test-design-postplan-emit:
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --lib design_step2b_commands::

test-read-result-env:
	$(HARNESS_MARK) --label $@ -- bash scripts/test-read-result-env.sh

test-invoke-plan-validator:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib plan_quality_commands::tests

test-file-design-oos:
	$(HARNESS_MARK) --label $@ -- cargo test --locked -p larch-core --lib design::oos
	$(HARNESS_MARK) --label $@ -- cargo test --locked -p larch-cli --lib design_oos_commands
	$(HARNESS_MARK) --label $@ -- cargo test --locked -p larch-cli --lib design_settle_commands

# Rust-owned design log-publish (#8592); archive selection filter coverage.
test-design-log-publish:
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-core --lib design::log_publish::

test-emit-plan:
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --test integration plan_review_commands::tests::emit_and_rejected_findings_bytes_are_frozen

test-gate-b-dedup-plan:
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --test integration plan_review_commands::tests::gate_b_lines_and_dedup_wire_are_frozen

test-gate-b-apply-mode:
	$(HARNESS_MARK) --label $@ -- bash skills/design/scripts/test-gate-b-apply-mode.sh

test-trailer-helpers:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib plan_quality_commands::tests

test-emit-design-plan-preview:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::preview_and_finalize
test-check-plan-size:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib plan_quality_commands::tests

test-auto-fix-plan-commands:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_quality_coverage::auto_fix


test-parse-plan-commands:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib plan_quality_commands::tests


test-validate-plan-commands:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib plan_quality_commands::tests

test-tally-plan-review:
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --test integration plan_review_commands::tests::degraded_tally_modes_preserve_the_frozen_contract
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --test integration plan_review_commands::tests::recorded_tally_round_matches_python_golden_bytes

test-findings-classification:
	@if [ -z "$${LARCH_BINARY:-}" ]; then \
		$(SHARED_TURN) cargo build --quiet --locked --package larch-cli --bin larch || exit 1; \
		export LARCH_BINARY="$$(pwd -P)/target/debug/larch"; \
	fi; \
	$(HARNESS_MARK) --label $@ -- bash skills/design/scripts/test-findings-classification.sh

test-review-findings-classification:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_tally_commands::

test-plan-review-loop:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::loop_transcript

test-lib-design-round-artifacts:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::utility_and_persistence

test-design-multi-round-integration:
	$(HARNESS_MARK) --label $@-rust -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::loop_transcript
	$(HARNESS_MARK) --label $@ -- bash scripts/test-design-multi-round-integration.sh

test-step3-review-cap:
	$(HARNESS_MARK) --label $@-rust -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::loop_transcript
	$(HARNESS_MARK) --label $@ -- bash skills/design/scripts/test-step3-review-cap.sh

test-persist-retally-step3-env:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::utility_and_persistence

test-run-step3-review:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::loop_transcript

test-review-design-step3-loop:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::loop_transcript

test-step3-orchestrator-fence:
	$(HARNESS_MARK) --label $@-rust -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::normalize
	$(HARNESS_MARK) --label $@ -- bash skills/design/scripts/test-step3-orchestrator-fence.sh

test-design-step3-state:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::step3_state
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::normalize

test-finalize-plan:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::preview_and_finalize

test-step0b-router-flag-recovery:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib design_commands::tests

# This Rust-only entry point is a standalone alias, not a test-harnesses
# prerequisite.
test-launch-codex-exec:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration drafter_commands::codex_exec

test-scout-plan-archetypes-wrapper:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration scout_migrated_parity::plan_wrapper

test-dispatch-plan-review-panel:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_dispatch::

test-phantom-probe-with-warn:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration cli::phantom_probe

test-implement-structure:
	$(HARNESS_MARK) --label $@ -- cargo run --quiet --locked --package larch-cli -- lint rule skill-structure


# Behavioral authority moved to Rust with #8178: the five `oos` verbs are
# covered by `cargo test --package larch-cli --lib oos_commands` and
# `cargo test --package larch-core --lib issue::oos`, which the Rust CI job
# already runs. This aggregate keeps the delegation smoke.
test-oos-disposition-gate: oos-disposition-gate-bash-harness

# Delegation smoke for the two disposition wrappers; behavior lives in
# crates/larch-cli/src/oos_commands.rs.
oos-disposition-gate-bash-harness:
	$(HARNESS_MARK) --label $@ -- bash skills/implement/scripts/test-oos-disposition-gate.sh

test-implement-preflight:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration implement_admission::

test-implement-fence-shape:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-lint --test integration implement_fences::

test-architectural-guidelines-step:
	$(HARNESS_MARK) --label $@ -- env LARCH_BINARY="$(HARNESS_LARCH)" bash skills/implement/scripts/test-architectural-guidelines-step.sh

# The checks of prompts, documents and harnesses that need more than a pin. CI
# gives a pull request's run the test program that it has built already.
CARGO_TEXT_TESTS ?= cargo test --locked --package larch-lint --test integration --
test-prompt-text:
	$(HARNESS_MARK) --label $@ -- $(CARGO_TEXT_TESTS) prompt_text:: implement_fences:: harness_shards::



# Focused Rust aliases for the Rust-owned harness. The
# rust-full-shards jobs own their complete CI coverage.
test-run-step2-dispatch:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib implement_step2_commands::commands_tests::run_dispatch

test-step2-dispatch:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration implement_step2_dispatch::

# test-stall-recovery-report runs the Rust contract-lint test and focused Rust
# core, adapter, CLI, and integration suites. The aggregate and Rust aliases
# are standalone carve-outs.
test-stall-recovery-report: test-stall-recovery-report-1 test-stall-recovery-report-2 test-stall-recovery-report-3 test-stall-recovery-report-4 test-stall-recovery-report-5

test-stall-recovery-report-1:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration session_closeout::stall_recovery_lint_uses_the_rust_owned_contract_check

test-stall-recovery-report-2:
	$(HARNESS_MARK) --label $@ -- cargo test --locked -p larch-core stall_recovery

test-stall-recovery-report-3:
	$(HARNESS_MARK) --label $@ -- cargo test --locked -p larch-adapters stall_recovery

test-stall-recovery-report-4:
	$(HARNESS_MARK) --label $@ -- cargo test --locked -p larch-cli --lib stall_recovery_file_report::tests

test-stall-recovery-report-5:
	$(HARNESS_MARK) --label $@ -- cargo test --locked -p larch-cli --test integration stall_recovery_reporting::file_report_honors_the_test_mutation_deny_before_github_setup

test-resolve-upstream-larch-repo:
	$(HARNESS_MARK) --label $@ -- bash scripts/test-resolve-upstream-larch-repo.sh

# This Rust-only entry point is a standalone alias, not a test-harnesses
# prerequisite.
test-step-18b-final-report:
	$(HARNESS_MARK) --label $@ -- cargo test -p larch-cli --lib final_report_commands

# This Rust-only entry point is a standalone alias, not a test-harnesses
# prerequisite.
test-implement-launchers:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration implement_launcher_commands::


test-git-commit-only:
	$(HARNESS_MARK) --label $@ -- cargo test --locked -p larch-cli --test integration git_commands::nul_pathspec_only_commit_preserves_unrelated_staged_content

# `run-log refresh` is Rust-owned (#8078), so this is a standalone
# Rust integration-test alias, not a test-harnesses prerequisite.
test-refresh-run-logs:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration run_log_flush::

# This Rust-only entry point is a standalone alias, not a test-harnesses
# prerequisite.
test-launch-ci-fixers:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration ci_launcher_commands::

# This Rust-only entry point is a standalone alias, not a test-harnesses
# prerequisite.
test-launch-drafters:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration drafter_commands:: -- --skip negotiation_round

# This Rust-only entry point is a standalone alias, not a test-harnesses
# prerequisite.
test-run-negotiation-round:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration negotiation_round

# This Rust-only entry point is a standalone alias, not a test-harnesses
# prerequisite.
test-run-external-agent-args:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration agent_commands::run_external_agent_rejects_invalid_arguments_before_creating_sidecars

test-implement-finalize:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib implement_finalize_commands::tests

test-implement-bootstrap:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib implement_bootstrap_continuation::tests
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration clean_install::bootstrap_invoke_clean_install_runs_native_plan_coder_and_tail

test-implement-bootstrap-invoke:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib bootstrap_commands::tests
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration clean_install::bootstrap_invoke_stdout_is_pinned_for_fresh_and_resume_paths

test-parse-bootstrap-routing-envelope:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib bootstrap_commands::tests

# Behavioral authority moved to Rust with #8176: the verbs are covered by
# `cargo test --package larch-cli --lib execution_issue_commands`, which
# the Rust CI job already runs. This aggregate keeps the delegation smoke.
test-flush-execution-issues: flush-execution-issues-bash-harness

# Delegation smoke for flush-execution-issues.sh; behavior lives in the Rust
# execution_issue_commands unit tests.
flush-execution-issues-bash-harness:
	$(HARNESS_MARK) --label $@ -- bash skills/implement/scripts/test-flush-execution-issues.sh

test-step-7a: step-7a-bash-harness

# Delegation smoke for step-7a.sh; behavior lives in the Rust owner
# crates/larch-cli/src/implement_review_commands.rs.
step-7a-bash-harness:
	$(HARNESS_MARK) --label $@ -- bash skills/implement/scripts/test-step-7a.sh


test-post-tracking-issue:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib post_issue_

test-commit-implementation:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration implement_commit_route::commit_

test-review-and-fix-commit-fixes:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_and_fix_commands::implementation::self_review_snapshot_commits_only_its_delta

# Rust black-box coverage for `implement code-flow-diagram`.
test-generate-code-flow-diagram:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration diagram_code_flow_parity::

test-review-and-fix-write-rejected:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_and_fix_commands::

test-step-16-17:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration final_report::

test-write-final-report: write-final-report-rust-harness write-final-report-bash-harness

write-final-report-rust-harness:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration render_run_summary_parity::

# Delegation smoke for write-final-report.sh; behavior lives in write-final-report-rust-harness.
write-final-report-bash-harness:
	$(HARNESS_MARK) --label $@ -- bash skills/implement/scripts/test-write-final-report.sh

test-token-cost:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib in_process_tests::token::cost_and_render_cost_line_preserve_cli_contracts

test-render-cost-line:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib in_process_tests::token::cost_and_render_cost_line_preserve_cli_contracts

test-harness-shards-coverage:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-lint --test integration harness_shards::

test-research-structure:
	$(HARNESS_MARK) --label $@ -- cargo run --quiet --locked --package larch-cli -- lint rule skill-structure

test-review-structure:
	$(HARNESS_MARK) --label $@ -- cargo run --quiet --locked --package larch-cli -- lint rule skill-structure

test-gather-context:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_commands::gather_context

test-review-core:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib review_core_commands
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_core_contract::

test-dispatch-panel-core:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_dispatch_panel::

test-dispatch-panel-core-dynamic:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_dispatch_panel::

test-dispatch-panel-reuse:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_dispatch_panel::

test-dispatch-panel-limits:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_dispatch_panel::

# Manual direct wrapper for the Rust integration harness. It keeps the shell
# contract independently runnable while rust-full-shards jobs own its CI execution.
test-review-dispatch-panel:
	$(SHARED_TURN) cargo build --locked --package larch-cli
	$(HARNESS_MARK) --label $@ -- env LARCH_BINARY=target/debug/larch bash scripts/test-review-dispatch-panel.sh

test-scout-dynamic-archetypes:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration scout_migrated_parity::dynamic_

test-dispatch-plan-voters:
	$(SHARED_TURN) cargo build --locked --package larch-cli
	$(HARNESS_MARK) --label $@ -- env LARCH_BINARY="$(CURDIR)/target/debug/larch" bash scripts/test-plan-review-dispatch.sh

# `make validate` gives the larch it has built already.
HARNESS_LARCH ?= $(CURDIR)/target/debug/larch
build-larch-cli:
	$(if $(filter $(CURDIR)/target/debug/larch,$(HARNESS_LARCH)),$(SHARED_TURN) cargo build --locked --package larch-cli,test -x "$(HARNESS_LARCH)")

.PHONY: build-larch-cli
test-prompt-template-invariants: build-larch-cli
	$(HARNESS_MARK) --label $@ -- env LARCH_BINARY="$(HARNESS_LARCH)" crates/larch-test-support/isolation/no-vendor.sh bash scripts/test-prompt-template-invariants.sh


test-collect-findings:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_commands::collect_findings

test-aggregate-findings:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_commands::aggregate_findings

test-prune-nit-findings:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_commands::prune_nit_findings

test-tally-code-votes:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_tally_commands::

.PHONY: test-check-reviewer-failure-threshold
test-check-reviewer-failure-threshold:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_commands::reviewer_failure_threshold

.PHONY: test-dispatch-code-voters
test-dispatch-code-voters:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration voter_dispatch_commands::

test-emit-tally:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_tally_commands::emit_tally

test-log-phase:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_tally_commands::log_phase

# test-review-and-fix is a local convenience target (not a test-harnesses
# prerequisite).
test-review-and-fix:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_and_fix_commands::

test-review-and-fix-dispatch:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_and_fix_commands::

test-review-and-fix-convergence:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_and_fix_commands::

test-review-and-fix-parsers:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_and_fix_commands::

test-review-and-fix-step5-starting-round:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_and_fix_commands::implementation::step5_preflight_failure_persists_the_stall_envelope

test-review-and-fix-step5:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_and_fix_commands::implementation::step5_preflight_failure_persists_the_stall_envelope

test-larch-log:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration run_log_entry::

test-larch-log-write-round:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration run_log_entry::write_round

# `run-log capture-transcript` is Rust-owned (#8078), so this is a
# standalone Rust integration-test alias, not a test-harnesses prerequisite.
test-capture-session-transcript:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration run_log_flush::

# `run-log verify-completeness` is Rust-owned (#8073), so this is a standalone
# Rust integration-test alias, not a test-harnesses prerequisite.
test-verify-run-log-completeness:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration run_log_entry::verify_completeness

test-larch-logs-manifest:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration run_log_manifest::

test-larch-logs-batches:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration run_log_entry::

test-compose-plan-goals-test:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib plan_quality_commands::tests

test-compose-collector-failure-log:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration agent_commands::compose_collector_failure_log_redacts_and_writes_sections

test-compute-pr-line-counts:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib token_commands::tests::pr_line_fetch_aggregates_the_typed_service_response

test-compose-review-findings:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_compose_contract::







test-review-and-fix-check-changes:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration review_and_fix_commands::

test-check-mid-run-dirty-tree:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration dirty_tree::

test-check-phantom-dirty:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration cli::check_phantom_dirty

# Rust CLI smoke aliases remain standalone.
test-check-reviewers:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration reviewer_availability_commands::

test-degraded-tools-gate:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration reviewer_availability_commands::degraded_tools_gate

test-no-grouped-reuse-guard:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration waterfall_commands::dispatcher_carries_no_grouped_reuse_machinery

test-external-tool-registry: build-larch-cli
	$(HARNESS_MARK) --label $@ -- env LARCH_BINARY="$(HARNESS_LARCH)" crates/larch-test-support/isolation/no-vendor.sh bash scripts/test-external-tool-registry.sh

test-launch-claude-subprocess:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration -- claude_commands::subprocess_

test-launch-claude-review:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration -- claude_commands::review_




test-dispatch-with-waterfall:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration waterfall_commands::



# Rust integration aliases remain standalone.
test-wait-for-reviewers:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration agent_commands::wait_reviewers_preserves_validation_and_completion_rows

test-classify-diff-mode:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration agent_commands::classify_diff_covers_modes_mixed_changes_and_bad_manifests

test-gather-branch-context:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration agent_commands::gather_branch_context

test-run-external-agent:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration agent_commands::run_external_agent

# CI gives the larch that it has built already.
CARGO_RUN_LARCH ?= cargo run --quiet --locked --package larch-cli --
agent-sync:
	red=0; \
	$(CARGO_RUN_LARCH) generate check || red=1; \
	$(CARGO_RUN_LARCH) lint rule topology-rule-paths || red=1; \
	$(CARGO_RUN_LARCH) lint rule focus-area-enum || red=1; \
	exit $$red

# Opt-in /research evaluation harness (closes #419 under umbrella #413). NOT a
# lint prerequisite — runs ~20 questions × ~30-60s each, costs real tokens.
# Operator instrumentation for prompt-side iteration on /research. See
# docs/linting.md "/research evaluation harness". Pass flags via ARGS=,
# e.g.: `make eval-research ARGS="--id eval-1 --timeout 4200"`. The Rust owner
# (#8500) runs through the verified bootstrap script.
eval-research:
	scripts/larch.sh eval research $(ARGS)

shellcheck:
	pre-commit run shellcheck --all-files

markdownlint:
	pre-commit run markdownlint --all-files

jsonlint:
	pre-commit run jsonlint --all-files

actionlint:
	pre-commit run actionlint --all-files

agent-lint:
	pre-commit run --hook-stage manual agent-lint --all-files

agnix:
	pre-commit run agnix --all-files

gitleaks:
	pre-commit run --hook-stage manual gitleaks --all-files

# Trufflehog is CI-only (not a pre-commit hook). This target runs the same
# pinned Docker image as CI but in `filesystem` mode over the working tree;
# CI's `trufflehog` job uses the upstream action's default `git` mode over
# the PR range (different subcommand and scan scope). Image/tag and
# `--only-verified` are identical between the two — the rest is not.
trufflehog:
	docker run --rm -v "$(PWD):/repo" ghcr.io/trufflesecurity/trufflehog:3.100.1 \
		filesystem /repo --only-verified

setup:
	pre-commit install

.PHONY: test-design-stage-terminal-state test-design-failure-report test-design-step-final-summary test-design-step3-review test-design-step3b-tail test-design-step3b-entry test-design-step3-entry test-design-small-session-entries test-design-step0-init test-design-step5c test-design-step6 test-design-step-validator-autofix

test-design-stage-terminal-state:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib design_terminal_commands::tests

test-design-failure-report:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib design_terminal_commands::tests

test-design-step-final-summary:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib design_terminal_commands::tests

test-design-step3-review:
	$(HARNESS_MARK) --label $@-rust -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::normalize
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib plan_review_step3_review::

test-design-step3b-tail:
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --lib design_step3_commands::

test-design-step3b-entry:
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --lib design_step2b_commands::

test-design-step3-entry:
	$(HARNESS_MARK) --label $@ -- cargo test --quiet --locked --package larch-cli --lib design_step3_commands::

test-design-small-session-entries:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_review_loop_commands::tests::normalize_and_session_entry

test-design-step0-init:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib design_step0_commands::tests

test-design-step5c:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib design_finalize_commands::tests

test-design-step6:
	$(HARNESS_MARK) --label $@-rust -- cargo test --locked --package larch-cli --lib design_finalize_commands::tests

test-design-step-validator-autofix:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --test integration plan_quality_coverage::validator_autofix

test-design-step1d5:
	$(HARNESS_MARK) --label $@ -- cargo test --locked --package larch-cli --lib design_step1_commands::tests
