//! The panel's contract, the shipped assignments and what a table may say.

#[cfg(test)]
mod role_tests {
    use super::super::{
        call::{CallId, Duty},
        panel::*,
        subject::{Assignment, Party, Place, Unit},
    };
    use crate::{
        VendorProgram,
        implement_epic::cost::prices::{Billing, PANEL, PriceTable},
    };

    /// The reviewers of contracts 4 to 7, 13, 17 and 18 of #10465.
    const PANELS: [&str; 15] = [
        "child-generic generic propose,negotiate,check - codex gpt-6.3-astra high",
        "child-proposer generic propose - claude claude-sonnet-5-6 high",
        "child-generic-substitute generic propose,negotiate,check child-generic claude claude-opus-5-6 medium",
        "child-judge - sort - claude claude-opus-5-6 medium",
        "child-judge-substitute - sort child-judge claude claude-sonnet-5-6 high",
        "epic-generic generic propose,negotiate,check - codex gpt-6.3-astra high",
        "epic-requirements requirements propose - claude claude-sonnet-5-6 high",
        "epic-data data propose - claude claude-sonnet-5-6 high",
        "epic-state state propose - claude claude-sonnet-5-6 high",
        "epic-security security propose - claude claude-sonnet-5-6 high",
        "epic-tests tests propose - claude claude-sonnet-5-6 high",
        "epic-peer generic negotiate,check - claude claude-opus-5-6 medium",
        "epic-generic-substitute generic propose,negotiate,check epic-generic claude claude-opus-5-6 medium",
        "epic-judge - sort - claude claude-opus-5-6 medium",
        "epic-judge-substitute - sort epic-judge claude claude-sonnet-5-6 high",
    ];

    fn party(id: &str) -> Party {
        Party::new(id).expect("an id")
    }

    fn shipped() -> Panel {
        Panel::shipped().expect("the shipped panel.tsv")
    }

    fn ids<'a>(reviewers: impl IntoIterator<Item = &'a Reviewer>) -> Vec<&'static str> {
        reviewers.into_iter().map(|one| one.role.id).collect()
    }

    /// The shipped table with the row of `id` given to `change`.
    fn with(id: &str, change: impl Fn(&str) -> String) -> Result<Panel, String> {
        let row = format!("{id}\t");
        let text: String = SHIPPED
            .lines()
            .map(|line| {
                if line.starts_with(&row) {
                    change(line)
                } else {
                    format!("{line}\n")
                }
            })
            .collect();
        assert_ne!(text, SHIPPED);
        Panel::parse(&text)
    }

    /// Probes of every setup, those that `down` picks out.
    fn probes(panel: &Panel, down: impl Fn(&Setup) -> bool) -> Vec<SetupProbe> {
        panel
            .setups()
            .into_iter()
            .map(|setup| SetupProbe {
                unavailable: down(&setup).then(|| "gone".to_owned()),
                billing: match setup.cli {
                    VendorProgram::Codex => Billing::Subscription,
                    _ => Billing::Metered,
                },
                setup,
            })
            .collect()
    }

    #[test]
    fn the_shipped_table_gives_the_panels_of_the_contract() {
        let rows: Vec<String> = SHIPPED
            .lines()
            .filter(|line| !line.starts_with('#'))
            .skip(1)
            .map(|line| line.replace('\t', " "))
            .collect();
        assert_eq!(rows, PANELS);
        let panel = shipped();
        assert_eq!(
            ids(panel.finders(Level::Child)),
            ["child-generic", "child-proposer"]
        );
        assert_eq!(
            ids(panel.finders(Level::Epic)),
            [
                "epic-generic",
                "epic-requirements",
                "epic-data",
                "epic-state",
                "epic-security",
                "epic-tests"
            ]
        );
        let that =
            |holds: fn(&Role) -> bool| ids(panel.reviewers().iter().filter(|one| holds(&one.role)));
        let settling = [
            "child-generic",
            "child-generic-substitute",
            "epic-generic",
            "epic-peer",
            "epic-generic-substitute",
        ];
        assert_eq!(that(|role| role.may(Right::Negotiate)), settling);
        assert_eq!(that(|role| role.may(Right::Check)), settling);
        assert_eq!(
            that(Role::answers_for_rules),
            [
                "child-generic",
                "child-generic-substitute",
                "epic-generic",
                "epic-generic-substitute"
            ]
        );
        let sorting = that(|role| role.may(Right::Sort));
        assert_eq!(
            sorting,
            [
                "child-judge",
                "child-judge-substitute",
                "epic-judge",
                "epic-judge-substitute"
            ]
        );
        assert_eq!(that(|role| role.rights == [Right::Sort]), sorting);
        assert_eq!(
            ROLES
                .map(|role| role.specialty)
                .into_iter()
                .flatten()
                .collect::<Vec<_>>(),
            Specialty::ALL
        );
        for role in ROLES {
            let substitute = panel.substitute(&party(role.id)).map(|one| one.role.id);
            let permitted = ["child-generic", "child-judge", "epic-generic", "epic-judge"];
            let named = format!("{}-substitute", role.id);
            let want = permitted.contains(&role.id).then_some(named.as_str());
            assert_eq!(substitute, want, "{}", role.id);
        }
    }

    #[test]
    fn a_table_that_breaks_the_contract_names_the_row() {
        let replaced = |id: &str, from: &str, to: &str| {
            with(id, |line| format!("{}\n", line.replace(from, to)))
        };
        for (found, why) in [
            (
                replaced("epic-data", "\tdata\t", "\tspeed\t"),
                "line 15: epic-data: its specialty is `data`, not `speed`",
            ),
            (
                replaced("child-proposer", "\tgeneric\t", "\tdata\t"),
                "line 9: child-proposer: its specialty is `generic`, not `data`",
            ),
            (
                replaced("child-proposer", "child-proposer", "child-data"),
                "line 9: `child-data` is no reviewer of the panel",
            ),
            (
                replaced("epic-state", "\tpropose\t", "\tpropose,negotiate\t"),
                "line 16: epic-state: its rights are `propose`, not `propose,negotiate`",
            ),
            (
                replaced("epic-judge", "\tsort\t", "\tsort,propose\t"),
                "line 21: epic-judge: its rights are `sort`, not `sort,propose`",
            ),
            (
                replaced(
                    "child-generic-substitute",
                    "\tchild-generic\t",
                    "\tchild-proposer\t",
                ),
                "line 10: child-generic-substitute: it covers `child-generic`, not `child-proposer`",
            ),
            (
                replaced("epic-peer", "\tclaude\t", "\topus\t"),
                "line 19: epic-peer: `opus` is no CLI (claude, codex, cursor)",
            ),
            (
                replaced("epic-peer", "claude-opus-5-6", "claude-opus-5-6-fast"),
                "line 19: epic-peer: `claude-opus-5-6-fast` is a dearer -fast mode; name the model itself",
            ),
            (
                replaced("epic-peer", "\tmedium", "\t"),
                "line 19: epic-peer: a field is empty",
            ),
            (
                with("epic-tests", |line| format!("{line}\n{line}\n")),
                "line 19: epic-tests is assigned twice",
            ),
            (
                with("epic-tests", |_| String::new()),
                "no row assigns epic-tests",
            ),
            // An extra reviewer with a voice.
            (
                with("epic-peer", |line| {
                    format!(
                        "{line}\n{}\n",
                        line.replace("epic-peer", "epic-second-peer")
                    )
                }),
                "line 20: `epic-second-peer` is no reviewer of the panel",
            ),
        ] {
            assert_eq!(found, Err(why.to_owned()));
        }
    }

    #[test]
    fn a_new_assignment_changes_its_own_row_alone() {
        let low = with("child-generic", |line| {
            format!("{}\n", line.replace("high", "low"))
        })
        .expect("another effort");
        let changed: Vec<(Reviewer, Reviewer)> = shipped()
            .reviewers()
            .iter()
            .cloned()
            .zip(low.reviewers().iter().cloned())
            .filter(|(was, is)| was != is)
            .collect();
        let [(was, is)] = &changed[..] else {
            panic!("{changed:?}");
        };
        assert_eq!((was.role, is.role.id), (is.role, "child-generic"));
        assert_eq!(is.setup.to_string(), "codex gpt-6.3-astra low");
        // The same model at two efforts is two setups.
        assert_eq!(low.setups().len(), shipped().setups().len() + 1);
    }

    #[test]
    fn one_probe_answers_for_every_reviewer_on_its_setup() {
        let panel = shipped();
        let setups: Vec<String> = panel.setups().iter().map(ToString::to_string).collect();
        assert_eq!(
            setups,
            [
                "codex gpt-6.3-astra high",
                "claude claude-sonnet-5-6 high",
                "claude claude-opus-5-6 medium"
            ]
        );
        let sonnet = |setup: &Setup| setup.model.contains("sonnet");
        let down = panel.admit(&probes(&panel, sonnet), true).expect("goes on");
        let out: Vec<&str> = down.iter().map(|(id, _)| *id).collect();
        let on_sonnet = |one: &&Reviewer| sonnet(&one.setup);
        assert_eq!(out, ids(panel.reviewers().iter().filter(on_sonnet)));
        for id in [
            "child-proposer",
            "epic-requirements",
            "epic-data",
            "epic-state",
            "epic-security",
            "epic-tests",
        ] {
            assert!(out.contains(&id), "{id}");
        }
        assert_eq!(
            panel.admit(&probes(&panel, |_| false), true),
            Ok(Vec::new())
        );
    }

    #[test]
    fn a_new_loop_needs_an_independent_reviewer() {
        let panel = shipped();
        let astra = |setup: &Setup| setup.cli == VendorProgram::Codex;
        panel
            .admit(&probes(&panel, astra), true)
            .expect("Opus stands in");
        let frontier = |setup: &Setup| !setup.model.contains("sonnet");
        let why = panel
            .admit(&probes(&panel, frontier), true)
            .expect_err("nobody to negotiate with");
        assert_eq!(
            why,
            "no independent reviewer can be called: child-generic gone; child-generic-substitute gone"
        );
        panel
            .admit(&probes(&panel, frontier), false)
            .expect("a loop under way");
        // An answer that is missing is no good answer.
        panel.admit(&[], true).expect_err("not probed");
    }

    #[test]
    fn every_assignment_has_a_price() {
        let (panel, prices) = (shipped(), PriceTable::shipped_panel().expect("prices"));
        for billing in [Billing::Metered, Billing::Subscription] {
            let mut probes = probes(&panel, |_| true);
            for probe in &mut probes {
                if probe.setup.cli == VendorProgram::Codex {
                    probe.billing = billing;
                }
            }
            assert_eq!(panel.check_priced(&probes, &prices), Ok(()));
        }
        let rows: Vec<&str> = PANEL
            .lines()
            .filter(|line| !line.starts_with("claude-opus-5-6\t"))
            .collect();
        let without = PriceTable::parse(&rows.join("\n")).expect("prices");
        let why = panel
            .check_priced(&probes(&panel, |_| false), &without)
            .expect_err("Opus has no price");
        for id in [
            "child-generic-substitute",
            "child-judge",
            "epic-peer",
            "epic-generic-substitute",
            "epic-judge",
        ] {
            assert!(
                why.contains(&format!("{id}: model claude-opus-5-6 (metered)")),
                "{why}"
            );
        }
        assert!(!why.contains("epic-data"), "{why}");
    }

    /// A call goes only to a reviewer that has the right to it at that level,
    /// and a stand-in's only for the role it covers. So no proposer checks,
    /// negotiates or stands in.
    #[test]
    fn a_call_goes_to_nobody_without_the_right() {
        let panel = shipped();
        let child = Unit::Child {
            step: "7b".to_owned(),
        };
        let asked = |by: &str, stands_for: Option<&str>, duty, unit: &Unit| {
            let call = CallId {
                place: Place {
                    subject: "acme/widgets#7".to_owned(),
                    unit: unit.clone(),
                    round: 2,
                },
                reviewer: party(by),
                stands_for: stands_for.map(party),
                assignment: Assignment::new("whole").expect("assignment"),
                duty,
                part: 1,
                attempt: 1,
            };
            panel.asked(&call).map(|one| one.role.id)
        };
        let generic = "child-generic";
        let substitute = "child-generic-substitute";
        for duty in [Duty::Search, Duty::Position, Duty::Discuss, Duty::Check] {
            assert_eq!(asked(generic, None, duty, &child), Ok(generic));
            assert_eq!(
                asked(substitute, Some(generic), duty, &child),
                Ok(substitute)
            );
            assert!(asked("child-judge", None, duty, &child).is_err());
        }
        let checkers = |unit: &Unit| -> Vec<&str> {
            let first = ROLES.iter().filter(|role| role.covers.is_none());
            first
                .filter_map(|role| asked(role.id, None, Duty::Check, unit).ok())
                .collect()
        };
        assert_eq!(checkers(&child), [generic]);
        let epic = Unit::Epic { cycle: 1 };
        assert_eq!(checkers(&epic), ["epic-generic", "epic-peer"]);
        assert!(asked("child-proposer", None, Duty::Search, &child).is_ok());
        assert!(asked("child-judge", None, Duty::Sort, &child).is_ok());
        for (by, stands_for) in [
            ("child-proposer", None),
            ("child-proposer", Some(generic)),
            (substitute, None),
            (substitute, Some("child-proposer")),
            (generic, Some("child-proposer")),
            ("epic-generic", None),
            ("nobody", None),
        ] {
            assert!(asked(by, stands_for, Duty::Check, &child).is_err(), "{by}");
        }
        let role = |id: &str| panel.reviewer(&party(id)).map(|one| one.role);
        assert!(role(substitute).expect("a role").answers_for_rules());
    }
}
