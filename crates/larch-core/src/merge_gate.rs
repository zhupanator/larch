//! Whether the CI at a pull request's head lets `/implement --merge` merge it (#10534).

use crate::{
    ci_monitor::run_id_from_url,
    implement_epic::{
        ci::{Check, CheckState, Conclusion, Producer},
        forge::Gate,
    },
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergeGate {
    /// Every check passed, the required ones among them. `unread` is what of the
    /// target's requirements could not be read: an administrative merge could
    /// bypass it.
    Passed {
        unread: Option<String>,
    },
    Open(OpenGate),
}

/// Why the head is not to be merged now.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenGate {
    /// The checks that did not pass, each with its state.
    pub why: String,
    /// Whether one of them ended without passing.
    pub failed: bool,
    /// The Actions run of the first of these.
    pub failed_run_id: Option<String>,
}

/// One check that gave no success.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenCheck {
    /// Its workflow and its name, as the forge writes them.
    pub name: String,
    /// The name with the state.
    pub told: String,
    /// The forge's id of the job, unless the check stands for a whole run.
    pub job: Option<u64>,
    /// Whether it is a status that another service set, whose address is only a link.
    pub link: bool,
    pub url: String,
    pub state: CheckState,
}

/// One read of a head: whether it may merge, and every check without a success.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HeadChecks {
    pub gate: MergeGate,
    pub open: Vec<OpenCheck>,
    /// What of the target's requirements could not be read.
    pub unread: Option<String>,
}

/// Judge the head as [`merge_gate`] does, with every check that gave no success, for a
/// list of them all.
#[must_use]
pub fn head_checks(gate: &Gate) -> HeadChecks {
    let mut head = HeadChecks {
        gate: merge_gate(gate),
        open: Vec::new(),
        unread: match gate {
            Gate::Ours { unshown, .. } | Gate::Absent(unshown) => unshown.stops(true).cloned(),
            _ => None,
        },
    };
    if let Gate::Ours { checks, .. } = gate {
        let done = CheckState::Done(Conclusion::Skipped);
        let open = checks.iter().filter(|it| !passed(it) || it.state == done);
        head.open = open
            .map(|check| OpenCheck {
                name: named(check),
                told: told(check),
                job: match check.producer {
                    Producer::Run => None,
                    _ => check.job.parse().ok(),
                },
                link: check.producer != Producer::Run && check.job.parse::<u64>().is_err(),
                url: check.url.clone(),
                state: check.state,
            })
            .collect();
    }
    head
}

const fn passed(check: &Check) -> bool {
    matches!(check.state, CheckState::Done(end) if end.passed())
}

/// Judge what the forge says of the head. A cancelled check is no pass, whether it
/// is required or not.
#[must_use]
pub fn merge_gate(gate: &Gate) -> MergeGate {
    let Gate::Ours {
        checks, unshown, ..
    } = gate
    else {
        return MergeGate::Open(OpenGate {
            why: "the head has no check".to_owned(),
            failed: false,
            failed_run_id: None,
        });
    };
    let mut open: Vec<&Check> = checks.iter().filter(|check| !passed(check)).collect();
    if open.is_empty() && !checks.is_empty() {
        return MergeGate::Passed {
            unread: unshown.stops(true).cloned(),
        };
    }
    // The reader may be shown only the first ones.
    open.sort_by_key(|check| (!check.failed(), !check.required));
    let names: Vec<String> = open.iter().map(|check| told(check)).collect();
    let failed = open.iter().find(|check| check.failed());
    MergeGate::Open(OpenGate {
        why: if names.is_empty() {
            "the head has no check".to_owned()
        } else {
            names.join(", ")
        },
        failed: failed.is_some(),
        failed_run_id: failed.and_then(|check| run_id_from_url(&check.url)),
    })
}

fn named(check: &Check) -> String {
    match &*check.workflow {
        "" => check.name.clone(),
        workflow => format!("{workflow}/{}", check.name),
    }
}

fn told(check: &Check) -> String {
    let state = match check.state {
        CheckState::Pending | CheckState::Running => "has not ended",
        CheckState::WaitingApproval => "waits for an approval",
        CheckState::Missing => return format!("required check {} has no result", check.name),
        CheckState::Done(end) => end.as_str(),
    };
    let required = if check.required { "required " } else { "" };
    format!("{required}check {}: {state}", named(check))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::{
        ci::{RequiredCheck, missing_check, require},
        ci_absence::Unshown,
    };
    use Conclusion::{Cancelled, Failure, Neutral, Skipped, Success};

    fn check(name: &str, state: CheckState) -> Check {
        Check {
            state,
            workflow: "CI".to_owned(),
            url: "https://github.com/o/r/actions/runs/12/job/3".to_owned(),
            required: false,
            ..missing_check(name.to_owned())
        }
    }

    /// The gate of `checks` where the target requires `required`.
    fn judged(mut checks: Vec<Check>, required: &[&str], unshown: Unshown) -> MergeGate {
        let required: Vec<RequiredCheck> = required
            .iter()
            .map(|context| RequiredCheck {
                context: (*context).to_owned(),
                app: None,
            })
            .collect();
        require(&mut checks, &required);
        merge_gate(&Gate::Ours {
            checks,
            url: None,
            seconds: None,
            project: None,
            notes: Vec::new(),
            unshown,
        })
    }

    fn why(gate: MergeGate) -> (String, bool, Option<String>) {
        match gate {
            MergeGate::Open(open) => (open.why, open.failed, open.failed_run_id),
            MergeGate::Passed { .. } => panic!("passed"),
        }
    }

    #[test]
    fn only_a_passed_result_of_each_required_check_lets_a_head_merge() {
        let green = || check("green", CheckState::Done(Success));
        let run = Some("12".to_owned());
        for (state, told, failed) in [
            (CheckState::Done(Cancelled), "cancelled", true),
            (CheckState::Done(Failure), "failure", true),
            (CheckState::Pending, "has not ended", false),
            (CheckState::Running, "has not ended", false),
            (CheckState::WaitingApproval, "waits for an approval", false),
        ] {
            let checks = || vec![green(), check("lint", state)];
            assert_eq!(
                why(judged(checks(), &["lint"], Unshown::default())),
                (
                    format!("required check CI/lint: {told}"),
                    failed,
                    run.clone().filter(|_| failed)
                )
            );
            // Nor does one that no rule requires, where none is.
            let (told, ..) = why(judged(checks(), &[], Unshown::default()));
            assert!(told.starts_with("check CI/lint: "), "{told}");
        }
        assert_eq!(
            why(judged(vec![green()], &["lint"], Unshown::default())),
            ("required check lint has no result".to_owned(), false, None)
        );
        for passed in [Success, Skipped, Neutral] {
            let checks = vec![green(), check("lint", CheckState::Done(passed))];
            assert_eq!(
                judged(checks, &["lint", "green"], Unshown::default()),
                MergeGate::Passed { unread: None }
            );
        }
    }

    #[test]
    fn a_head_without_checks_is_open_and_the_failed_check_is_named_first() {
        for gate in [Gate::Absent(Unshown::default()), Gate::NotYet, Gate::NoHead] {
            assert_eq!(why(merge_gate(&gate)).0, "the head has no check");
        }
        assert_eq!(
            why(judged(Vec::new(), &[], Unshown::default())).0,
            "the head has no check"
        );
        let checks = vec![
            check("slow", CheckState::Running),
            check("lint", CheckState::Done(Cancelled)),
        ];
        assert_eq!(
            why(judged(checks, &["test"], Unshown::default())).0,
            "check CI/lint: cancelled, required check test has no result, check CI/slow: has not ended"
        );
    }

    #[test]
    fn the_list_has_every_check_without_a_success() {
        let checks = vec![
            check("green", CheckState::Done(Success)),
            check("not now", CheckState::Done(Skipped)),
            check("slow", CheckState::Running),
        ];
        let head = head_checks(&Gate::Ours {
            project: None,
            notes: Vec::new(),
            checks,
            url: None,
            seconds: None,
            unshown: Unshown::default(),
        });
        let names: Vec<_> = head.open.iter().map(|check| &check.name).collect();
        assert_eq!(names, ["CI/not now", "CI/slow"]);
        assert_eq!(head.open[1].told, "check CI/slow: has not ended");
        assert!(matches!(head.gate, MergeGate::Open(_)));
        // A head without a check names too what could not be read.
        let head = head_checks(&Gate::Absent(Unshown {
            unread: Some("rules".to_owned()),
            refused: None,
        }));
        assert_eq!(head.unread.as_deref(), Some("rules"));
        assert!(matches!(head.gate, MergeGate::Open(_)));
    }

    #[test]
    fn a_pass_tells_what_of_the_requirements_was_not_read() {
        let text = |text: &str| Some(text.to_owned());
        for (unread, refused, told) in [
            (None, None, None),
            (None, text("protection"), text("protection")),
            (text("rules"), text("protection"), text("rules")),
        ] {
            let green = vec![check("green", CheckState::Done(Success))];
            assert_eq!(
                judged(green, &[], Unshown { unread, refused }),
                MergeGate::Passed { unread: told }
            );
        }
    }
}
