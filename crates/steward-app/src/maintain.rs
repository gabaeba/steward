//! Maintenance (ADR-029 item 2 as amended before pass 4): the actions prepared for approval that
//! an active standing authorization covers, run one at a time through `apply::approved` after one
//! yes for the whole list. Nothing here runs on its own: a front end starts it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::Result;
use steward_store::ActionState;

use crate::actions::{Plan, action_heading};
use crate::apply::{self, Applied, Cancel, Prepared};
use crate::updates::Updates;

/// What `steward maintain` lists before it asks.
#[derive(Debug, Default)]
pub struct Listed {
    /// Covered and ready to run, in plan order, each with its authorization set.
    pub run: Vec<Prepared>,
    /// Covered, but `apply::prepare` refused it (such as on answers older than 24 hours): its
    /// id, heading and why.
    pub skipped: Vec<(String, String, String)>,
}

/// Every action of `plan` that an authorization covers, in plan order. Reinstalls are never
/// covered.
pub fn list(plan: &Plan, updates: &Updates, now_ms: i64) -> Listed {
    let mut listed = Listed::default();
    for a in plan.actions.iter().filter(|a| a.authorization.is_some()) {
        match apply::prepare(plan, updates, &a.id, now_ms) {
            Ok(p) => listed.run.push(Prepared {
                authorization: a.authorization.clone(),
                ..p
            }),
            Err(e) => {
                let skipped = (a.id.clone(), action_heading(a), format!("{e:#}"));
                listed.skipped.push(skipped);
            }
        }
    }
    listed
}

/// How a maintenance run ended: the result of each item that ran, in order, and the ids of the
/// rest.
pub struct Ran {
    pub results: Vec<Result<Applied>>,
    pub not_run: Vec<String>,
}

/// Runs `items` in order with `one`, which gets the item and its own [`Cancel`]. Each item's
/// `Cancel` goes into `slot` before `stop` is read, so a Ctrl+C that [`interrupt`] handles after
/// that read reaches the item about to run. Stops before the next item once `stop` is set, and
/// after the first result that is an error or does not end verified.
pub fn run_all(
    items: &[Prepared],
    stop: &AtomicBool,
    slot: &Mutex<Arc<Cancel>>,
    mut one: impl FnMut(&Prepared, &Cancel) -> Result<Applied>,
) -> Ran {
    let mut results = Vec::new();
    for p in items {
        let cancel = Arc::new(Cancel::default());
        *slot.lock().unwrap_or_else(PoisonError::into_inner) = cancel.clone();
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let result = one(p, &cancel);
        let verified = matches!(&result, Ok(a) if a.outcome.state == ActionState::Verified);
        results.push(result);
        if !verified {
            break;
        }
    }
    let not_run = items[results.len()..]
        .iter()
        .map(|p| p.spec.id.clone())
        .collect();
    Ran { results, not_run }
}

/// Ctrl+C during maintenance: no further action starts, and the current one is cancelled unless
/// its command started, which `Some(start)` says.
pub fn interrupt(stop: &AtomicBool, slot: &Mutex<Arc<Cancel>>) -> Option<i64> {
    stop.store(true, Ordering::SeqCst);
    slot.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .request()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use std::cell::RefCell;

    use super::*;
    use crate::actions::{Action, Command, Status};
    use crate::apply::{Outcome, Spec};
    use crate::authorize::Authorized;
    use crate::authorize::tests::{T0, action};
    use crate::check::{DAY_MS, ItemReport};
    use crate::settings::UpdateSettings;
    use crate::updates::{Judged, judge};

    fn authorized(id: &str) -> Option<Authorized> {
        Some(Authorized {
            id: id.into(),
            text: "host npm semver".into(),
        })
    }

    /// Three actions in plan order: the first and third covered, the second not.
    fn plan() -> Plan {
        let a = |id: &str, auth| Action {
            id: id.into(),
            key: format!("npm:{id}"),
            command: Some(Command {
                argv: vec![r"C:\n\npm.cmd".into(), "install".into()],
                line: String::new(),
                run_in: String::new(),
            }),
            authorization: auth,
            ..action()
        };
        Plan {
            environments: vec![("host".into(), 0)],
            actions: vec![
                a("111111111111", authorized("aaaaaaaaaaaa")),
                a("222222222222", None),
                a("333333333333", authorized("bbbbbbbbbbbb")),
                Action {
                    status: Status::Recommended,
                    ..a("444444444444", authorized("aaaaaaaaaaaa"))
                },
            ],
            ..Plan::default()
        }
    }

    /// The answers behind each action, from `at`.
    fn answered(plan: &Plan, at: &[(&str, i64)]) -> Updates {
        let items = at
            .iter()
            .map(|(id, ms)| {
                let report = ItemReport {
                    environment: "host".into(),
                    key: format!("npm:{id}"),
                    ..ItemReport::default()
                };
                Judged {
                    verdict: judge(&report, &UpdateSettings::default(), 0),
                    report,
                    answered_ms: Some(*ms),
                }
            })
            .collect();
        Updates {
            environments: plan.environments.clone(),
            items,
            not_asked: Vec::new(),
            evidence: Default::default(),
        }
    }

    #[test]
    fn list_takes_the_covered_actions_in_plan_order_and_says_why_one_cannot_run() {
        let plan = plan();
        let now = T0;
        let u = answered(
            &plan,
            &[
                ("111111111111", now),
                ("222222222222", now),
                ("333333333333", now - 2 * DAY_MS),
                ("444444444444", now),
            ],
        );
        let listed = list(&plan, &u, now);
        let run: Vec<(&str, Option<&str>)> = listed
            .run
            .iter()
            .map(|p| {
                let by = p.authorization.as_ref().map(|x| x.id.as_str());
                (p.spec.id.as_str(), by)
            })
            .collect();
        assert_eq!(run, [("111111111111", Some("aaaaaaaaaaaa"))]);
        assert!(listed.run[0].disclosure.starts_with("Action 111111111111:"));
        let skipped: Vec<(&str, &str)> = listed
            .skipped
            .iter()
            .map(|(id, _, why)| (id.as_str(), why.as_str()))
            .collect();
        assert_eq!(skipped.len(), 2, "{skipped:?}");
        assert_eq!(skipped[0].0, "333333333333");
        assert!(
            skipped[0]
                .1
                .starts_with("the answers behind this action are from"),
            "{}",
            skipped[0].1
        );
        // A covered action the plan did not prepare is refused by `prepare` too.
        assert_eq!(skipped[1].0, "444444444444");
        assert!(skipped[1].1.contains("is recommended"), "{}", skipped[1].1);
        // In plan order, whatever the authorization's id.
        let u = answered(&plan, &[("111111111111", now), ("333333333333", now)]);
        let ids: Vec<String> = list(&plan, &u, now)
            .run
            .into_iter()
            .map(|p| p.spec.id)
            .collect();
        assert_eq!(ids, ["111111111111", "333333333333"]);
    }

    fn item(id: &str) -> Prepared {
        Prepared {
            spec: Spec::of_action(&Action {
                id: id.into(),
                command: Some(Command {
                    argv: vec![r"C:\n\npm.cmd".into()],
                    line: String::new(),
                    run_in: String::new(),
                }),
                ..action()
            })
            .unwrap(),
            disclosure: String::new(),
            reinstall_of: None,
            authorization: authorized("aaaaaaaaaaaa"),
        }
    }

    fn ended(state: ActionState) -> Result<Applied> {
        Ok(Applied {
            outcome: Outcome {
                state,
                exit_code: None,
                duration_ms: None,
                detail: None,
                ran: false,
            },
            scan: None,
            reinstall: Ok(None),
        })
    }

    fn items() -> Vec<Prepared> {
        ["1", "2", "3"].map(item).to_vec()
    }

    /// Runs the three items with `answer` giving each one's result; returns the ids `one` got
    /// and the ids not run.
    fn run_with(
        stop: &AtomicBool,
        answer: impl Fn(&str, &Cancel) -> Result<Applied>,
    ) -> (Vec<String>, Vec<String>) {
        let slot = Mutex::new(Arc::new(Cancel::default()));
        let seen = RefCell::new(Vec::new());
        let ran = run_all(&items(), stop, &slot, |p, cancel| {
            seen.borrow_mut().push(p.spec.id.clone());
            answer(&p.spec.id, cancel)
        });
        assert_eq!(ran.results.len(), seen.borrow().len());
        (seen.into_inner(), ran.not_run)
    }

    #[test]
    fn run_all_runs_in_order_and_stops_at_the_first_that_does_not_end_verified() {
        let go = AtomicBool::new(false);
        let all = run_with(&go, |_, _| ended(ActionState::Verified));
        assert_eq!(all, (vec!["1".into(), "2".into(), "3".into()], vec![]));
        for state in [
            ActionState::Failed,
            ActionState::Refused,
            ActionState::Cancelled,
            ActionState::Interrupted,
        ] {
            let (ran, not_run) = run_with(&go, |id, _| match id {
                "2" => ended(state),
                _ => ended(ActionState::Verified),
            });
            assert_eq!(
                (ran, not_run),
                (vec!["1".into(), "2".into()], vec!["3".into()]),
                "{state:?}"
            );
        }
        let (ran, not_run) = run_with(&go, |id, _| match id {
            "1" => Err(anyhow::anyhow!("another steward action is running")),
            _ => ended(ActionState::Verified),
        });
        assert_eq!(
            (ran, not_run),
            (vec!["1".into()], vec!["2".into(), "3".into()])
        );
        let stopped = AtomicBool::new(true);
        let (ran, not_run) = run_with(&stopped, |_, _| ended(ActionState::Verified));
        assert!(ran.is_empty());
        assert_eq!(not_run, ["1", "2", "3"]);
    }

    /// Ctrl+C during the first action: its own Cancel is requested, and no further action starts.
    #[test]
    fn ctrl_c_reaches_the_current_action_and_stops_the_rest() {
        let stop = AtomicBool::new(false);
        let slot = Mutex::new(Arc::new(Cancel::default()));
        let mut seen = Vec::new();
        let ran = run_all(&items(), &stop, &slot, |p, cancel| {
            // `one` gets the Cancel the slot holds, which Ctrl+C requests.
            assert!(std::ptr::eq(cancel, &**slot.lock().unwrap()));
            seen.push(p.spec.id.clone());
            assert_eq!(interrupt(&stop, &slot), None, "not started: cancelled");
            assert!(cancel.requested());
            // The command had started: it ends as it ends, verified here.
            ended(ActionState::Verified)
        });
        assert_eq!(seen, ["1"]);
        assert_eq!(ran.not_run, ["2", "3"]);
        // Each item gets a new Cancel before stop is read: one set before the run already sits
        // in the slot, so a Ctrl+C after that read reaches the item about to run.
        let first = Arc::new(Cancel::default());
        let slot = Mutex::new(first.clone());
        run_all(&items(), &AtomicBool::new(true), &slot, |_, _| {
            ended(ActionState::Verified)
        });
        assert!(!Arc::ptr_eq(&first, &slot.lock().unwrap()));
    }
}
