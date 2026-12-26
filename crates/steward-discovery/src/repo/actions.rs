//! GitHub Actions: which actions and reusable workflows a repository's workflows, and its own actions, use.
//! <https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax>
//!
//! Nothing in these files says whether an action is public: a workflow can use one of a private repository, and it looks
//! like any other. So none is ever [`Origin::Public`]. What stands behind the `@`, a tag, a branch or a commit, is no
//! version, and is kept as the package's reference.

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;
use steward_core::repo::{LeftOut, Manager, Origin, Package, Project, Use, UseKind};

use super::docker::{self, Images};
use super::{ODD_ENTRIES, Parsed, dir_of, file_name, join, text, valid_name, yaml};

/// Where GitHub looks for workflows, and only there: not in folders below it.
pub const WORKFLOWS: &str = ".github/workflows";
/// GitHub's lock file for them. steward names it and does not read it.
pub const LOCK: &str = ".github/workflows/actions.lock";
/// The metadata of an action, in the folder of the action.
pub const ACTION: [&str; 2] = ["action.yml", "action.yaml"];

const NOT_READ: &str = "actions of the repository's own that steward read no file of";

pub fn is_workflow(path: &str) -> bool {
    dir_of(path) == WORKFLOWS && (path.ends_with(".yml") || path.ends_with(".yaml"))
}

/// What a `uses` names.
#[derive(Debug, PartialEq)]
enum Used<'a> {
    /// `owner/repository`, without the path of the action in it, and the reference.
    Action(String, &'a str),
    /// A folder or a workflow of the repository itself, by its path from the top.
    Own(&'a str),
    Image(&'a str),
}

/// `None`: no form GitHub documents, or one that is only known when it runs.
fn used(uses: &str) -> Option<Used<'_>> {
    if let Some(image) = uses.strip_prefix("docker://") {
        return Some(Used::Image(image));
    }
    if let Some(own) = uses.strip_prefix("./").or_else(|| uses.strip_prefix("$/")) {
        return Some(Used::Own(own));
    }
    let (path, reference) = uses.split_once('@')?;
    let mut parts = path.split('/');
    let name = format!("{}/{}", parts.next()?, parts.next()?);
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-+/@".contains(c);
    let known = valid_name(Manager::GithubActions, &name)
        && (1..=200).contains(&reference.len())
        && reference.chars().all(plain);
    known.then_some(Used::Action(name, reference))
}

/// What a workflow or the metadata of an action uses, and the images it names besides, as it is written.
#[derive(Default)]
struct Asks {
    uses: Vec<String>,
    images: Images,
}

fn asks(path: &str, content: &str) -> Result<Asks, String> {
    let mut out = Asks::default();
    let mut known = false;
    let of = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(String::from);
    let steps = |v: &Value| -> Vec<String> {
        let steps = v.get("steps").and_then(Value::as_array);
        let steps = steps.into_iter().flatten();
        steps.filter_map(|s| of(s, "uses")).collect()
    };
    for document in yaml::documents(content)? {
        if is_workflow(path) {
            let jobs = document.get("jobs").and_then(Value::as_object);
            known |= jobs.is_some();
            for job in jobs.into_iter().flat_map(|j| j.values()) {
                out.uses.extend(of(job, "uses"));
                out.uses.extend(steps(job));
                // The name alone, or with more about it. None at all stands for no container.
                let services = job.get("services").and_then(Value::as_object);
                let services = services.into_iter().flat_map(|s| s.values());
                let containers = job.get("container").into_iter().chain(services);
                let images = containers.filter_map(|c| match c {
                    Value::String(image) => Some(image.clone()),
                    more => of(more, "image"),
                });
                out.images
                    .extend(images.filter(|i| !i.is_empty()).map(Some));
            }
        } else if let Some(runs) = document.get("runs").filter(|r| r.is_object()) {
            known = true;
            out.uses.extend(steps(runs));
            // Or a Dockerfile of the action, which is read by itself.
            let image = of(runs, "image");
            let image = image.as_deref().and_then(|i| i.strip_prefix("docker://"));
            out.images.extend(image.map(|i| Some(i.to_string())));
        }
    }
    match (known, is_workflow(path)) {
        (true, _) => Ok(out),
        (false, true) => Err("no workflow: it has no `jobs`".into()),
        (false, false) => Err("not the metadata of an action: it has no `runs`".into()),
    }
}

/// `locked`: there is a [`LOCK`]. Returns the images they ask for, by file.
pub fn project(
    files: &[(String, Vec<u8>)],
    locked: bool,
    out: &mut Parsed,
) -> Vec<(String, Images)> {
    let is_one = |path: &str| is_workflow(path) || ACTION.contains(&file_name(path));
    let (mut found, mut members, mut own) = (Vec::new(), Vec::new(), Vec::new());
    let mut asked = Vec::new();
    // An action can be a Dockerfile alone.
    let dockerfiles = files.iter().map(|(p, _)| p.as_str());
    let dockerfiles = dockerfiles.filter(|p| file_name(p) == docker::DOCKERFILE);
    let mut read: HashSet<&str> = dockerfiles.map(dir_of).collect();
    for (path, bytes) in files.iter().filter(|(p, _)| is_one(p)) {
        let mut count = out.uses;
        let all = text(bytes).and_then(|t| asks(path, t));
        let named = |all: Asks| {
            let n = all.uses.len() + all.images.len();
            count.count(n).map(|()| all)
        };
        let all = match all.and_then(named) {
            Ok(all) => all,
            Err(why) => {
                out.left_out.push(LeftOut::new(path, why));
                continue;
            }
        };
        out.uses = count;
        read.insert(match is_workflow(path) {
            true => path.as_str(),
            false => dir_of(path),
        });
        let (mut odd, mut images) = (0, all.images);
        for uses in &all.uses {
            match used(uses.trim()) {
                Some(Used::Action(name, reference)) => {
                    members.push(path.clone());
                    found.push(Package {
                        name,
                        version: None,
                        reference: Some(reference.to_string()),
                        origin: Origin::Unnamed,
                        needed_by: None,
                        used_by: vec![Use {
                            member: path.clone(),
                            kind: UseKind::Named,
                            file: None,
                            requirement: None,
                        }],
                    });
                }
                Some(Used::Own(at)) => own.push((path, join(".", at))),
                Some(Used::Image(image)) => images.push(Some(image.to_string())),
                None => odd += 1,
            }
        }
        if odd > 0 {
            out.left_out
                .push(LeftOut::new(path, format!("{ODD_ENTRIES}: {odd}")));
        }
        if !images.is_empty() {
            asked.push((path.clone(), images));
        }
    }
    // One that a step puts there first, in a folder steward does not search, or that is only known when it runs. Counted
    // under the file that uses it: its own path is text of the file, and could be the name of one that counts.
    let mut missing: BTreeMap<&String, usize> = BTreeMap::new();
    for (path, at) in own {
        if !at.is_some_and(|at| read.contains(at.as_str())) {
            *missing.entry(path).or_default() += 1;
        }
    }
    for (path, n) in missing {
        out.left_out
            .push(LeftOut::new(path, format!("{NOT_READ}: {n}")));
    }
    if found.is_empty() {
        return asked;
    }
    let project = Project {
        manager: Manager::GithubActions,
        dir: ".".into(),
        lock: None,
        members,
        packages: Vec::new(),
        covers_others: false,
        unread: locked.then(|| LOCK.to_string()).into_iter().collect(),
    };
    out.add(WORKFLOWS, project, found, 0);
    asked
}
