// What counts as the turn's change when HEAD moves during the turn. Each of
// the nine cases runs four ways: from the reflog; with a `git branch -M` of
// the current branch just before the prompt; with one during the turn; and
// with no reflog, where any HEAD movement means "no record".
mod common;
use common::*;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Way {
    Reflog,
    RenameBefore,
    RenameDuring,
    NoReflog,
}

const WAYS: [Way; 4] = [
    Way::Reflog,
    Way::RenameBefore,
    Way::RenameDuring,
    Way::NoReflog,
];

fn facts_json(t: &Tmp, cwd: &Path) -> serde_json::Value {
    let out = t.facts(cwd, &["--json", "--no-mark"], &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn paths(v: &serde_json::Value) -> Vec<String> {
    v["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect()
}

fn branch(repo: &Path) -> String {
    git(repo, &["rev-parse", "--abbrev-ref", "HEAD"])
        .trim()
        .to_string()
}

/// Prepare the repository for a way, then start the turn.
fn start(t: &Tmp, repo: &Path, way: Way) {
    match way {
        Way::NoReflog => {
            git(repo, &["config", "core.logAllRefUpdates", "false"]);
            let _ = fs::remove_dir_all(repo.join(".git/logs"));
        }
        Way::RenameBefore => {
            git(repo, &["branch", "-M", &branch(repo)]);
        }
        _ => {}
    }
    t.turn_start(repo, "t1");
    if way == Way::RenameDuring {
        git(repo, &["branch", "-M", &branch(repo)]);
    }
}

/// The expected outcome: `None` for "nothing changed", else the changed paths.
fn expect(t: &Tmp, repo: &Path, way: Way, changed: Option<&[&str]>, head_moved: bool) {
    let v = facts_json(t, repo);
    let stop = t.stop(repo, "t1");
    if way == Way::NoReflog {
        assert!(
            v["header"]
                .as_str()
                .unwrap()
                .starts_with("Uncommitted changes relative to HEAD"),
            "{way:?}: {}",
            v["header"]
        );
        assert_eq!(stop, "{}", "{way:?}");
        return;
    }
    assert_eq!(v["header"], "Change since this task began", "{way:?}");
    match changed {
        None => {
            assert!(paths(&v).is_empty(), "{way:?}: {:?}", paths(&v));
            assert_eq!(stop, "{}", "{way:?}");
        }
        Some(p) => {
            assert_eq!(paths(&v), p, "{way:?}");
            assert!(stop.contains("block"), "{way:?}: {stop}");
        }
    }
    assert_eq!(v["head_moved"], head_moved, "{way:?}");
}

#[test]
fn commit_only_turn() {
    for way in WAYS {
        let t = Tmp::new();
        let repo = t.repo("r", &[("a.py", "a = 1\n")]);
        write(&repo, "a.py", "a = 1\nwork = 2\n");
        write(&repo, "n.py", "n = 1\n");
        start(&t, &repo, way);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "commit the work"]);
        expect(&t, &repo, way, None, false);
    }
}

#[test]
fn amend_that_adds_a_function() {
    for way in WAYS {
        let t = Tmp::new();
        let repo = t.repo("r", &[("a.py", "def f():\n    return 1\n")]);
        start(&t, &repo, way);
        write(
            &repo,
            "a.py",
            "def f():\n    return 1\n\n\ndef g():\n    return 2\n",
        );
        git(&repo, &["commit", "-qa", "--amend", "--no-edit"]);
        expect(&t, &repo, way, Some(&["a.py"]), false);
        if way != Way::NoReflog {
            assert_eq!(facts_json(&t, &repo)["files"][0]["added"], 4);
        }
    }
}

/// An upstream and a clone of it.
fn upstream_and_clone(t: &Tmp) -> (PathBuf, PathBuf) {
    let up = t.repo("up", &[("lib.py", "x = 1\n"), ("app.py", "a = 1\n")]);
    let clone = t.join("clone");
    git(
        &t.path,
        &["clone", "-q", up.to_str().unwrap(), clone.to_str().unwrap()],
    );
    (up, clone)
}

fn teammate_commit(up: &Path) {
    write(up, "lib.py", "x = 1\nteammate = 2\n");
    write(up, "team.py", "t = 1\n");
    git(up, &["add", "-A"]);
    git(up, &["commit", "-qm", "teammate"]);
}

#[test]
fn fast_forward_pull_of_a_teammates_commit_made_after_the_turn_began() {
    for way in WAYS {
        let t = Tmp::new();
        let (up, clone) = upstream_and_clone(&t);
        write(&clone, "app.py", "a = 1\nmine_before = 1\n");
        start(&t, &clone, way);
        teammate_commit(&up);
        git(&clone, &["pull", "-q", "--no-rebase", "--ff-only"]);
        expect(&t, &clone, way, None, true);
    }
}

#[test]
fn pull_plus_one_edit_shows_only_the_edit() {
    for way in WAYS {
        let t = Tmp::new();
        let (up, clone) = upstream_and_clone(&t);
        write(&clone, "app.py", "a = 1\nmine_before = 1\n");
        start(&t, &clone, way);
        teammate_commit(&up);
        git(&clone, &["pull", "-q", "--no-rebase", "--ff-only"]);
        write(&clone, "app.py", "a = 1\nmine_before = 1\nmodel_edit = 1\n");
        expect(&t, &clone, way, Some(&["app.py"]), true);
        if way != Way::NoReflog {
            assert_eq!(facts_json(&t, &clone)["files"][0]["added"], 1);
        }
    }
}

#[test]
fn checkout_of_another_branch() {
    for way in WAYS {
        let t = Tmp::new();
        let repo = t.repo("r", &[("a.py", "a = 1\n")]);
        git(&repo, &["checkout", "-qb", "other"]);
        write(&repo, "a.py", "a = 2\n");
        write(&repo, "o.py", "o = 1\n");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "other"]);
        git(&repo, &["checkout", "-q", "main"]);
        write(&repo, "draft.md", "uncommitted\n");
        start(&t, &repo, way);
        git(&repo, &["checkout", "-q", "other"]);
        expect(&t, &repo, way, None, true);
    }
}

#[test]
fn rebase_onto_an_updated_upstream() {
    for way in WAYS {
        let t = Tmp::new();
        let (up, clone) = upstream_and_clone(&t);
        write(&clone, "app.py", "a = 1\nlocal = 1\n");
        git(&clone, &["commit", "-qam", "local work"]);
        teammate_commit(&up);
        start(&t, &clone, way);
        git(&clone, &["fetch", "-q"]);
        git(&clone, &["rebase", "-q", "origin/main"]);
        expect(&t, &clone, way, None, true);
    }
}

#[test]
fn soft_reset() {
    for way in WAYS {
        let t = Tmp::new();
        let repo = t.repo("r", &[("a.py", "a = 1\n")]);
        write(&repo, "a.py", "a = 1\nb = 2\n");
        git(&repo, &["commit", "-qam", "second"]);
        start(&t, &repo, way);
        git(&repo, &["reset", "-q", "--soft", "HEAD~1"]);
        expect(&t, &repo, way, None, false);
    }
}

#[test]
fn hard_reset_to_the_parent_shows_the_removal() {
    for way in WAYS {
        let t = Tmp::new();
        let repo = t.repo("r", &[("a.py", "a = 1\n")]);
        write(&repo, "a.py", "a = 1\nb = 2\n");
        write(&repo, "n.py", "n = 1\n");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "second"]);
        start(&t, &repo, way);
        git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
        expect(&t, &repo, way, Some(&["a.py", "n.py"]), false);
        if way != Way::NoReflog {
            let v = facts_json(&t, &repo);
            assert_eq!(
                (
                    v["files"][0]["removed"].as_u64(),
                    v["files"][1]["deleted"].as_bool()
                ),
                (Some(1), Some(true))
            );
        }
    }
}

#[test]
fn commit_then_pull() {
    for way in WAYS {
        let t = Tmp::new();
        let (up, clone) = upstream_and_clone(&t);
        write(&clone, "app.py", "a = 1\nmine_before = 1\n");
        start(&t, &clone, way);
        git(&clone, &["commit", "-qam", "commit the earlier work"]);
        teammate_commit(&up);
        git(&clone, &["pull", "-q", "--no-rebase", "--no-edit"]);
        expect(&t, &clone, way, None, true);
    }
}

#[test]
fn reflog_format_is_what_the_program_parses() {
    // The rules themselves have unit tests in snapshot.rs; this checks the
    // format git writes.
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a\n")]);
    let log = fs::read_to_string(repo.join(".git/logs/HEAD")).unwrap();
    let line = log.lines().last().unwrap();
    let (head, message) = line.split_once('\t').unwrap();
    assert!(message.starts_with("commit (initial)"), "{message}");
    assert!(
        head.split(' ').rev().nth(1).unwrap().parse::<u64>().is_ok(),
        "{head}"
    );
}
