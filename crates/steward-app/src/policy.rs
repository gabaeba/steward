//! Policies (ADR-029 items 2 to 4): `policies.json` beside `config.json`, parsed strictly, and
//! which rule decides an action. Contacts nothing and writes nothing.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use steward_discovery::exec::valid_distro_name;

use crate::actions::Manager;

pub const FILE_NAME: &str = "policies.json";

/// The level a missing file, or a file without a matching rule, gives every action.
pub const DEFAULT_LEVEL: u8 = 1;

/// `policies.json` in the folder of the settings file at `config`.
pub fn path(config: &Path) -> PathBuf {
    config.with_file_name(FILE_NAME)
}

/// How rules decide, in words, under the list of rules.
pub const PRECEDENCE: &str = "A rule overrides another only when it names everything the other \
                              names, and more. Of the others, a block beats a level and the lower \
                              level wins. Without a matching rule an action gets Level 1.";

/// `Policies: <path>`, or that the file does not exist and what that means.
pub fn note(path: &Path, exists: bool) -> String {
    if exists {
        format!("Policies: {}", path.display())
    } else {
        format!(
            "Policies: {} does not exist, so every action gets Level 1 (recommend)",
            path.display()
        )
    }
}

/// One rule. It names any of environment, manager and package (a package needs its manager),
/// and gives exactly one of a level or a block.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<u8>,
    /// The reason for the block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    rules: Vec<Rule>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Policy {
    pub rules: Vec<Rule>,
    /// False: no file, so every action gets the default level.
    pub exists: bool,
}

impl Rule {
    /// The fields it names, in the order of the file format.
    fn named(&self) -> [Option<&str>; 3] {
        [
            self.environment.as_deref(),
            self.manager.as_deref(),
            self.package.as_deref(),
        ]
    }

    /// What it names, such as `environment + manager`, or `global`.
    pub fn specificity(&self) -> String {
        let names = ["environment", "manager", "package"];
        let named: Vec<&str> = self
            .named()
            .iter()
            .zip(names)
            .filter_map(|(v, n)| v.map(|_| n))
            .collect();
        if named.is_empty() {
            "global".into()
        } else {
            named.join(" + ")
        }
    }

    /// It names everything `other` names, with the same values, and more (ADR-029 item 4).
    pub fn refines(&self, other: &Rule) -> bool {
        let (mine, theirs) = (self.named(), other.named());
        let count = |n: &[Option<&str>; 3]| n.iter().flatten().count();
        theirs.iter().zip(&mine).all(|(t, m)| t.is_none() || t == m)
            && count(&mine) > count(&theirs)
    }

    fn matches(&self, environment: &str, manager: Manager, package: &str) -> bool {
        self.environment
            .as_deref()
            .is_none_or(|e| e.eq_ignore_ascii_case(environment))
            && self.manager.as_deref().is_none_or(|m| m == manager.id())
            && self
                .package
                .as_deref()
                .is_none_or(|p| manager.same_package(p, package))
    }

    pub fn outcome(&self) -> Outcome {
        match &self.block {
            Some(reason) => Outcome::Blocked(reason.clone()),
            None => Outcome::Level(self.level.unwrap_or(DEFAULT_LEVEL)),
        }
    }

    /// `environment wsl:work, manager npm: Level 2`.
    pub fn describe(&self) -> String {
        let fields: Vec<String> = ["environment", "manager", "package"]
            .iter()
            .zip(self.named())
            .filter_map(|(n, v)| Some(format!("{n} {}", v?)))
            .collect();
        let scope = if fields.is_empty() {
            "global".to_string()
        } else {
            fields.join(", ")
        };
        format!("{scope}: {}", self.outcome().text())
    }

    fn validate(&self) -> Result<()> {
        match (self.level, &self.block) {
            (Some(_), Some(_)) => bail!("a rule gives a level or a block, not both"),
            (None, None) => bail!("a rule needs a level or a block"),
            (Some(3), None) => bail!(
                "Level 3 is not a policy level: give a policy Level 2 and create a standing \
                 authorization with `steward authorization add`"
            ),
            (Some(l), None) if l > 3 => bail!("level must be 0, 1 or 2, not {l}"),
            (None, Some(reason)) if reason.trim().is_empty() => {
                bail!("a block needs its reason")
            }
            _ => {}
        }
        if let Some(e) = &self.environment {
            let distro = e.strip_prefix("wsl:");
            if e != "host" && !distro.is_some_and(valid_distro_name) {
                bail!("environment must be \"host\" or \"wsl:<distro>\", not {e:?}");
            }
        }
        if let Some(m) = &self.manager
            && Manager::from_id(m).is_none()
        {
            let known: Vec<&str> = Manager::ALL.iter().map(|m| m.id()).collect();
            bail!("unknown manager {m:?}; known: {}", known.join(", "));
        }
        if self.package.is_some() && self.manager.is_none() {
            bail!("a package rule names its manager");
        }
        Ok(())
    }
}

/// What a policy allows for an action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Level(u8),
    /// With the rule's reason.
    Blocked(String),
}

impl Outcome {
    pub fn text(&self) -> String {
        match self {
            Self::Level(l) => format!("Level {l}"),
            Self::Blocked(reason) => format!("blocked ({reason})"),
        }
    }

    /// Lower first: a block beats a level, the lower level beats the higher.
    fn rank(&self) -> (u8, u8) {
        match self {
            Self::Blocked(_) => (0, 0),
            Self::Level(l) => (1, *l),
        }
    }
}

/// The policy's decision for one action, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    pub outcome: Outcome,
    /// The deciding rule, numbered from 1 in file order. `None`: the default.
    pub rule: Option<usize>,
    pub why: String,
}

impl Policy {
    /// Reads the file at `path`. A missing file is the default; anything the format does not
    /// have, or a value it does not allow, is an error naming the file, since an ignored
    /// restriction would fail open (ADR-029 item 3).
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(e).with_context(|| format!("reading policy file {}", path.display()));
            }
        };
        let invalid = || format!("invalid policy file {}", path.display());
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let file: File = serde_json::from_str(text).with_context(invalid)?;
        for (n, rule) in file.rules.iter().enumerate() {
            rule.validate()
                .with_context(|| format!("rule {}", n + 1))
                .with_context(invalid)?;
        }
        Ok(Self {
            rules: file.rules,
            exists: true,
        })
    }

    /// The rules numbered from 1, most specific first, then blocks, then the lower level.
    pub fn in_precedence_order(&self) -> Vec<(usize, &Rule)> {
        let mut rules: Vec<(usize, &Rule)> = self
            .rules
            .iter()
            .enumerate()
            .map(|(i, r)| (i + 1, r))
            .collect();
        rules.sort_by_key(|(n, r)| {
            let named = r.named().iter().flatten().count();
            (std::cmp::Reverse(named), r.outcome().rank(), *n)
        });
        rules
    }

    /// Which rule decides an action (ADR-029 item 4 as amended on 2026-12-18): a rule overrides
    /// another only when it refines it. Of the matching rules, those no other matching rule
    /// refines decide; among them a block beats a level and the lower level beats the higher.
    /// The order of the file never changes the outcome.
    pub fn evaluate(&self, environment: &str, manager: Manager, package: &str) -> Decision {
        let matching: Vec<(usize, &Rule)> = self
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| r.matches(environment, manager, package))
            .map(|(i, r)| (i + 1, r))
            .collect();
        let refined = |r: &Rule| matching.iter().any(|(_, o)| o.refines(r));
        let mut deciding: Vec<(usize, &Rule)> = matching
            .iter()
            .copied()
            .filter(|(_, r)| !refined(r))
            .collect();
        // Rules with the same outcome are ordered by their content, not their place in the file.
        deciding.sort_by(|a, b| (a.1.outcome().rank(), a.1).cmp(&(b.1.outcome().rank(), b.1)));
        let Some(&(n, rule)) = deciding.first() else {
            let why = if self.exists {
                "no rule matches; the default is Level 1"
            } else {
                "no policy file; the default is Level 1"
            };
            return Decision {
                outcome: Outcome::Level(DEFAULT_LEVEL),
                rule: None,
                why: why.into(),
            };
        };
        let outcome = rule.outcome();
        let mut why = format!("rule {n} ({}) decides", rule.describe());
        if let Some(&(m, other)) = deciding.get(1) {
            let them = format!("rule {m} ({})", other.describe());
            if other.outcome() == outcome {
                why.push_str(&format!("; it ties with {them}"));
            } else {
                let because = match outcome {
                    Outcome::Blocked(_) => "a block beats a level",
                    Outcome::Level(_) => "the lower level wins",
                };
                why.push_str(&format!(
                    "; it beats {them}: neither refines the other, and {because}"
                ));
            }
        } else if let Some(&(m, other)) = matching.iter().find(|(_, o)| rule.refines(o)) {
            why.push_str(&format!("; it refines rule {m} ({})", other.describe()));
        }
        Decision {
            outcome,
            rule: Some(n),
            why,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;

    fn rule(environment: Option<&str>, manager: Option<&str>, package: Option<&str>) -> Rule {
        Rule {
            environment: environment.map(Into::into),
            manager: manager.map(Into::into),
            package: package.map(Into::into),
            ..Rule::default()
        }
    }

    fn level(r: Rule, l: u8) -> Rule {
        Rule {
            level: Some(l),
            ..r
        }
    }

    fn block(r: Rule) -> Rule {
        Rule {
            block: Some("not here".into()),
            ..r
        }
    }

    fn policy(rules: Vec<Rule>) -> Policy {
        Policy {
            rules,
            exists: true,
        }
    }

    /// The outcome and the deciding rule, the same whatever the order of the file.
    fn decide(rules: Vec<Rule>) -> (Outcome, Option<Rule>) {
        let at = |rules: &[Rule]| {
            let d = policy(rules.to_vec()).evaluate("wsl:work", Manager::Npm, "eslint");
            (d.outcome, d.rule.map(|n| rules[n - 1].clone()))
        };
        let forward = at(&rules);
        let reversed: Vec<Rule> = rules.into_iter().rev().collect();
        assert_eq!(at(&reversed), forward, "the order of the file decided");
        forward
    }

    #[test]
    fn missing_file_or_no_matching_rule_gives_level_1() {
        let dir = tempfile::tempdir().unwrap();
        let p = Policy::load(&path(&dir.path().join("config.json"))).unwrap();
        assert!(!p.exists && p.rules.is_empty());
        let d = p.evaluate("host", Manager::Npm, "x");
        assert_eq!((d.outcome, d.rule), (Outcome::Level(1), None));
        assert_eq!(d.why, "no policy file; the default is Level 1");
        let other = policy(vec![level(rule(Some("host"), None, None), 2)]);
        let d = other.evaluate("wsl:work", Manager::Npm, "x");
        assert_eq!((d.outcome, d.rule), (Outcome::Level(1), None));
        assert_eq!(d.why, "no rule matches; the default is Level 1");
    }

    #[test]
    fn the_file_is_parsed_strictly_and_errors_name_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(&dir.path().join("config.json"));
        std::fs::write(
            &file,
            "\u{feff}{\"rules\":[{\"environment\":\"wsl:Ubuntu-26.04\",\"manager\":\"npm\",\
             \"package\":\"eslint\",\"block\":\"pinned for work\"},{\"level\":0}]}",
        )
        .unwrap();
        let p = Policy::load(&file).unwrap();
        assert_eq!(p.rules.len(), 2);
        assert_eq!(p.rules[1].level, Some(0));
        for (text, says) in [
            ("{not json", "invalid policy file"),
            ("{}", "rules"),
            ("{\"rules\":[],\"extra\":1}", "extra"),
            ("{\"rules\":[{\"level\":1,\"extra\":1}]}", "extra"),
            (
                "{\"rules\":[{\"manager\":\"brew\",\"level\":1}]}",
                "unknown manager",
            ),
            (
                "{\"rules\":[{\"level\":3}]}",
                "Level 3 is not a policy level: give a policy Level 2 and create a standing \
                 authorization with `steward authorization add`",
            ),
            ("{\"rules\":[{\"level\":7}]}", "level must be 0, 1 or 2"),
            ("{\"rules\":[{\"level\":-1}]}", "invalid policy file"),
            ("{\"rules\":[{\"level\":1,\"block\":\"x\"}]}", "not both"),
            ("{\"rules\":[{}]}", "needs a level or a block"),
            ("{\"rules\":[{\"block\":\" \"}]}", "needs its reason"),
            (
                "{\"rules\":[{\"package\":\"x\",\"level\":1}]}",
                "names its manager",
            ),
            (
                "{\"rules\":[{\"environment\":\"wsl\",\"level\":1}]}",
                "environment must be",
            ),
            (
                "{\"rules\":[{\"environment\":\"wsl:a b\",\"level\":1}]}",
                "environment must be",
            ),
            (
                "{\"rules\":[{\"environment\":\"Host\",\"level\":1}]}",
                "environment must be",
            ),
        ] {
            std::fs::write(&file, text).unwrap();
            let e = format!("{:#}", Policy::load(&file).unwrap_err());
            assert!(e.contains(&file.display().to_string()), "{e}");
            assert!(e.contains(says), "{text}: {e}");
        }
    }

    /// Each pair of levels both ways: the one that refines the other decides.
    #[test]
    fn a_rule_that_refines_another_overrides_it() {
        let npm = || rule(None, Some("npm"), None);
        let work = || rule(Some("wsl:work"), None, None);
        let both = || rule(Some("wsl:work"), Some("npm"), None);
        let package = || rule(None, Some("npm"), Some("eslint"));
        let all = || rule(Some("wsl:work"), Some("npm"), Some("eslint"));
        let global = Rule::default;
        for (general, specific) in [
            (global(), npm()),
            (global(), work()),
            (npm(), package()),
            (npm(), both()),
            (work(), both()),
            (both(), all()),
            (package(), all()),
            (global(), all()),
        ] {
            for (g, s) in [(0, 2), (2, 0)] {
                let (outcome, by) =
                    decide(vec![level(general.clone(), g), level(specific.clone(), s)]);
                assert_eq!(outcome, Outcome::Level(s), "{general:?} {specific:?}");
                assert_eq!(by, Some(level(specific.clone(), s)));
            }
            // A refining level lifts a block, and a refining block stops a level.
            let (outcome, _) = decide(vec![block(general.clone()), level(specific.clone(), 2)]);
            assert_eq!(outcome, Outcome::Level(2), "{general:?} {specific:?}");
            let (outcome, _) = decide(vec![level(general.clone(), 2), block(specific.clone())]);
            assert!(matches!(outcome, Outcome::Blocked(_)));
        }
        // The values count, not only which fields are named.
        let other = rule(Some("wsl:other"), Some("npm"), None);
        assert!(!other.refines(&work()) && !work().refines(&other));
        assert!(both().refines(&work()) && !work().refines(&both()));
    }

    /// The case that amended ADR-029 item 4: an allow for a manager everywhere does not lift a
    /// block for one environment; a rule naming that environment too does.
    #[test]
    fn a_block_is_lifted_only_by_a_rule_that_refines_it() {
        let allow = level(rule(None, Some("npm"), None), 2);
        let stop = block(rule(Some("wsl:work"), None, None));
        let (outcome, by) = decide(vec![allow.clone(), stop.clone()]);
        assert_eq!(outcome, Outcome::Blocked("not here".into()));
        assert_eq!(by, Some(stop.clone()));
        // Naming more fields is not refining: a package rule leaves out the environment.
        let package = level(rule(None, Some("npm"), Some("eslint")), 2);
        let (outcome, by) = decide(vec![package, stop.clone()]);
        assert_eq!(outcome, Outcome::Blocked("not here".into()));
        assert_eq!(by, Some(stop.clone()));
        let d = policy(vec![allow.clone(), stop.clone()]).evaluate("wsl:work", Manager::Npm, "x");
        assert_eq!(
            d.why,
            "rule 2 (environment wsl:work: blocked (not here)) decides; it beats rule 1 \
             (manager npm: Level 2): neither refines the other, and a block beats a level"
        );
        let lift = level(rule(Some("wsl:work"), Some("npm"), None), 2);
        let rules = vec![allow, stop, lift.clone()];
        assert_eq!(decide(rules.clone()), (Outcome::Level(2), Some(lift)));
        let d = policy(rules).evaluate("wsl:work", Manager::Npm, "x");
        assert_eq!(d.rule, Some(3));
        assert!(d.why.contains("; it refines rule"), "{}", d.why);
    }

    #[test]
    fn ties_go_to_the_block_then_the_lower_level() {
        let npm = || rule(None, Some("npm"), None);
        let work = || rule(Some("wsl:work"), None, None);
        assert_eq!(
            decide(vec![level(npm(), 2), level(work(), 0)]).0,
            Outcome::Level(0)
        );
        assert_eq!(
            decide(vec![level(npm(), 0), level(work(), 2)]).0,
            Outcome::Level(0)
        );
        assert_eq!(
            decide(vec![level(npm(), 1), level(npm(), 2)]).0,
            Outcome::Level(1)
        );
        assert!(matches!(
            decide(vec![block(npm()), level(npm(), 0)]).0,
            Outcome::Blocked(_)
        ));
        // Two blocks: the same one decides whatever their order, and so its reason is shown.
        let first = Rule {
            block: Some("a".into()),
            ..npm()
        };
        let second = Rule {
            block: Some("b".into()),
            ..work()
        };
        decide(vec![first, second]);
        let d =
            policy(vec![level(npm(), 1), level(work(), 1)]).evaluate("wsl:work", Manager::Npm, "x");
        assert!(d.why.contains("ties with"), "{}", d.why);
        let d =
            policy(vec![level(npm(), 2), level(work(), 1)]).evaluate("wsl:work", Manager::Npm, "x");
        assert!(d.why.ends_with("the lower level wins"), "{}", d.why);
    }

    #[test]
    fn rules_match_by_environment_manager_and_package() {
        let p = policy(vec![
            block(rule(
                Some("wsl:Work"),
                Some("pipx"),
                Some("Black_Formatter"),
            )),
            level(rule(Some("host"), None, None), 0),
        ]);
        let blocked = |env, m, pkg| matches!(p.evaluate(env, m, pkg).outcome, Outcome::Blocked(_));
        assert!(
            blocked("wsl:work", Manager::Pipx, "black-formatter"),
            "PyPI names"
        );
        assert!(
            !blocked("wsl:work", Manager::Uv, "black-formatter"),
            "another manager"
        );
        assert!(
            !blocked("wsl:work", Manager::Pipx, "black"),
            "another package"
        );
        assert!(!blocked("wsl:other", Manager::Pipx, "black-formatter"));
        assert_eq!(
            p.evaluate("host", Manager::Pipx, "black-formatter").outcome,
            Outcome::Level(0)
        );
    }

    #[test]
    fn precedence_order_lists_the_most_specific_first() {
        let p = policy(vec![
            level(Rule::default(), 1),
            level(rule(None, Some("npm"), None), 2),
            block(rule(Some("host"), None, None)),
            level(rule(Some("host"), Some("npm"), Some("x")), 0),
        ]);
        let order: Vec<(usize, String)> = p
            .in_precedence_order()
            .into_iter()
            .map(|(n, r)| (n, r.specificity()))
            .collect();
        assert_eq!(
            order,
            [
                (4, "environment + manager + package".to_string()),
                (3, "environment".into()),
                (2, "manager".into()),
                (1, "global".into()),
            ]
        );
    }
}
