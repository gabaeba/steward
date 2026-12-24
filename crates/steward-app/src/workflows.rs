//! What GitHub's tags say about the reference a workflow uses an action by (ADR-038). Pure.

use std::cmp::Ordering;

use steward_core::evidence::{Advisory, Releases};
use steward_core::repo::is_commit;
use steward_core::version::{Scheme, compare, is_release_tag};

/// The version `reference` stands for, or why that is not known. `pinned_elsewhere`: a lock file steward did not read says
/// which commit a tag stands for.
pub(crate) fn stands_for(
    releases: &Releases,
    reference: &str,
    pinned_elsewhere: bool,
) -> Result<String, String> {
    if pinned_elsewhere && !is_commit(reference) {
        return Err("actions.lock pins it to a commit, and steward does not read that file".into());
    }
    // A tag that is not in a list that was cut can still be there.
    let cut = releases.older_left_out;
    let Some(commit) = commit(releases, reference) else {
        return Err(match cut {
            true => "it is a branch, or a tag that is not among the first 100 GitHub gives",
            false => "it is a branch, or a tag that is gone: GitHub lists no tag of that name",
        }
        .into());
    };
    if is_release_tag(reference) {
        return Ok(reference.into());
    }
    let on = releases.tags.iter().filter(|t| t.commit == commit);
    let versions = on.map(|t| &t.name).filter(|n| is_release_tag(n));
    let order = |a: &&String, b: &&String| compare(Scheme::Tag, a, b).unwrap_or(Ordering::Equal);
    versions.max_by(order).cloned().ok_or_else(|| {
        match cut {
            true => "none of the first 100 tags GitHub gives is a version on its commit",
            false => "no tag on its commit is a version",
        }
        .into()
    })
}

/// The commit a reference is on.
fn commit(releases: &Releases, reference: &str) -> Option<String> {
    let tag = releases.tags.iter().find(|t| t.name == reference);
    tag.map(|t| t.commit.clone())
        .or_else(|| is_commit(reference).then(|| reference.to_ascii_lowercase()))
}

/// Whether an advisory covers `version` of the action `package`, which `reference` stands for. `None`: its record does not
/// say it in a way steward can read.
pub(crate) fn covers(
    advisory: &Advisory,
    package: &str,
    releases: &Releases,
    reference: &str,
    version: &str,
) -> Option<bool> {
    let commit = commit(releases, reference);
    let tags = releases
        .tags
        .iter()
        .filter(|t| Some(&t.commit) == commit.as_ref());
    let mut names: Vec<&str> = tags.map(|t| t.name.as_str()).collect();
    names.push(reference);
    let affected = advisory.affected.iter().flatten();
    let mut of = affected.filter(|a| a.package == package).peekable();
    of.peek()?;
    let all: Vec<Option<bool>> = of.map(|a| a.covers(version, &names)).collect();
    if all.contains(&Some(true)) {
        return Some(true);
    }
    (!all.contains(&None)).then_some(false)
}
