// `facts` and the Stop decision on temporary repositories: the exact per-turn
// baseline, HEAD moving during a turn, per-session records, review markers
// across nested roots, classification, and the fallbacks.
mod common;
use common::*;
use std::fs;
use std::path::Path;

const SESSION: &str = "01a28aa4-1341-71a0-b46d-e53578ef3aed";

fn facts_json(t: &Tmp, cwd: &Path, env: &[(&str, &str)]) -> serde_json::Value {
    let out = t.facts(cwd, &["--json", "--no-mark"], env);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn files(v: &serde_json::Value) -> Vec<(String, u64, u64, bool)> {
    v["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["path"].as_str().unwrap().into(),
                f["added"].as_u64().unwrap_or(999),
                f["removed"].as_u64().unwrap_or(999),
                f["new"].as_bool().unwrap(),
            )
        })
        .collect()
}

fn ws_dir(t: &Tmp) -> std::path::PathBuf {
    fs::read_dir(t.state())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .unwrap()
}

/// A marker in the shared drop (the only workspace there).
fn marker(t: &Tmp, session: &str) -> serde_json::Value {
    let dir = fs::read_dir(t.drop_dir())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .unwrap();
    serde_json::from_slice(&fs::read(dir.join(format!("review-{session}.json"))).unwrap()).unwrap()
}

#[test]
fn work_from_before_the_turn_is_not_counted() {
    let t = Tmp::new();
    let repo = t.repo(
        "r",
        &[
            ("src/app.py", "a = 1\n"),
            ("src/dirty.py", "d = 1\n"),
            ("src/keep.py", "k = 1\n"),
            ("tests/test_app.py", "x = 1\n"),
        ],
    );
    write(&repo, "src/dirty.py", "d = 2\nd2 = 2\n");
    write(&repo, "src/keep.py", "k = 2\n");
    write(&repo, "draft.py", "x = 1\n");
    t.turn_start(&repo, "turn-1");
    write(
        &repo,
        "src/app.py",
        "a = 1\ntry:\n    run()\nexcept Exception:\n    pass\n",
    );
    write(&repo, "src/dirty.py", "d = 2\nd2 = 3\n");
    write(&repo, "src/new.py", "def f():\n    return 1\n");
    write(&repo, "tests/test_app.py", "x = 2\n");
    write(&repo, "draft.py", "x = 1\ny = 2\n");
    let v = facts_json(&t, &repo, &[]);
    assert_eq!(v["header"], "Change since this task began");
    assert_eq!(v["turn_id"], "turn-1");
    assert_eq!(
        files(&v),
        vec![
            ("draft.py".into(), 1, 0, false),
            ("src/app.py".into(), 4, 0, false),
            ("src/dirty.py".into(), 1, 1, false),
            ("src/new.py".into(), 2, 0, true),
            ("tests/test_app.py".into(), 1, 1, false),
        ]
    );
    assert_eq!(v["totals"]["added"], 9);
    let text = t.facts_text(&repo);
    assert!(
        text.contains("  5 files changed, +9 -2   source +8 -1 | tests +1 -1"),
        "{text}"
    );
    assert!(
        text.contains("existing test lines removed or changed (1 file)"),
        "{text}"
    );
}

#[test]
fn a_commit_during_the_turn_does_not_hide_the_change() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a = 1\n")]);
    t.turn_start(&repo, "t1");
    write(&repo, "a.py", "a = 1\nb = 2\n");
    git(&repo, &["commit", "-qam", "work"]);
    assert_eq!(
        files(&facts_json(&t, &repo, &[])),
        vec![("a.py".into(), 1, 0, false)]
    );
    assert!(t.stop(&repo, "t1").contains("block"));
}

#[test]
fn a_turn_that_only_commits_existing_work_shows_no_change() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a = 1\n")]);
    write(&repo, "a.py", "a = 1\nwork = 2\n");
    write(&repo, "n.py", "n = 1\n");
    t.turn_start(&repo, "t1");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "commit the work"]);
    assert!(t.facts_text(&repo).contains("no changed files"));
    assert_eq!(t.stop(&repo, "t1"), "{}");
}

fn upstream_and_clone(t: &Tmp) -> (std::path::PathBuf, std::path::PathBuf) {
    let up = t.repo("up", &[("lib.py", "x = 1\n"), ("app.py", "a = 1\n")]);
    let clone = t.join("clone");
    git(
        &t.path,
        &["clone", "-q", up.to_str().unwrap(), clone.to_str().unwrap()],
    );
    // A teammate's commit, made before the turn begins.
    write(&up, "lib.py", "x = 1\nteammate = 2\n");
    write(&up, "team.py", "t = 1\n");
    git(&up, &["add", "-A"]);
    let hour_ago = format!(
        "@{} +0000",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 3600
    );
    let out = git_cmd(&up, &["commit", "-qm", "teammate"])
        .env("GIT_COMMITTER_DATE", &hour_ago)
        .output()
        .unwrap();
    assert!(out.status.success());
    (up, clone)
}

#[test]
fn a_turn_that_only_pulls_shows_no_change_and_does_not_block() {
    let t = Tmp::new();
    let (_up, clone) = upstream_and_clone(&t);
    write(&clone, "app.py", "a = 1\nmine_before = 1\n"); // uncommitted work from before
    t.turn_start(&clone, "t1");
    git(&clone, &["pull", "-q", "--no-rebase", "--ff-only"]);
    let text = t.facts_text(&clone);
    assert!(text.contains("no changed files"), "{text}");
    assert_eq!(t.stop(&clone, "t1"), "{}");
}

#[test]
fn a_pull_plus_one_edit_shows_only_the_edit() {
    let t = Tmp::new();
    let (_up, clone) = upstream_and_clone(&t);
    write(&clone, "app.py", "a = 1\nmine_before = 1\n");
    t.turn_start(&clone, "t1");
    git(&clone, &["pull", "-q", "--no-rebase", "--ff-only"]);
    write(&clone, "app.py", "a = 1\nmine_before = 1\nmodel_edit = 1\n");
    let v = facts_json(&t, &clone, &[]);
    assert_eq!(v["head_moved"], true);
    assert_eq!(files(&v), vec![("app.py".into(), 1, 0, false)]);
    let text = t.facts_text(&clone);
    assert!(text.contains("HEAD moved during this task by commits made elsewhere (pull, checkout or rebase); their content is not counted."), "{text}");
    assert!(t.stop(&clone, "t1").contains("block"));
}

#[test]
fn deleted_and_staged_new_files() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("old.py", "x\n")]);
    t.turn_start(&repo, "t1");
    fs::remove_file(repo.join("old.py")).unwrap();
    write(&repo, "staged.py", "y\nz\n");
    git(&repo, &["add", "staged.py"]);
    let v = facts_json(&t, &repo, &[]);
    let f = v["files"].as_array().unwrap();
    assert_eq!(
        (
            f[0]["path"].as_str(),
            f[0]["deleted"].as_bool(),
            f[0]["removed"].as_u64()
        ),
        (Some("old.py"), Some(true), Some(1))
    );
    assert_eq!(
        (
            f[1]["path"].as_str(),
            f[1]["new"].as_bool(),
            f[1]["added"].as_u64()
        ),
        (Some("staged.py"), Some(true), Some(2))
    );
}

#[test]
fn rename_counts_as_existing_with_old_path() {
    let t = Tmp::new();
    let body = "def a():\n    return 1\n\ndef b():\n    return 2\n\ndef c():\n    return 3\n";
    let repo = t.repo("r", &[("util.py", body)]);
    t.turn_start(&repo, "t1");
    fs::rename(repo.join("util.py"), repo.join("fsutil.py")).unwrap();
    let v = facts_json(&t, &repo, &[]);
    let f = &v["files"][0];
    assert_eq!(
        (
            f["path"].as_str(),
            f["renamed_from"].as_str(),
            f["new"].as_bool()
        ),
        (Some("fsutil.py"), Some("util.py"), Some(false))
    );
    assert!(t
        .facts_text(&repo)
        .contains("renamed files (1): util.py -> fsutil.py"));
}

#[test]
fn without_a_turn_record_compare_with_head_and_say_so() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a\n")]);
    write(&repo, "a.py", "a\nb\n");
    write(&repo, "n.py", "n\n");
    let out = t.facts(&t.path, &[repo.to_str().unwrap(), "--json"], &[]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["header"]
        .as_str()
        .unwrap()
        .starts_with("Uncommitted changes relative to HEAD"));
    assert_eq!(
        files(&v),
        vec![("a.py".into(), 1, 0, false), ("n.py".into(), 1, 0, true)]
    );
    for key in [
        "header",
        "message",
        "turn_id",
        "tree",
        "base_tree",
        "totals",
        "files",
        "findings",
    ] {
        assert!(v.get(key).is_some(), "{key}");
    }
    let f = &v["files"][0];
    for key in [
        "path",
        "kind",
        "added",
        "removed",
        "new",
        "deleted",
        "renamed_from",
        "lines_now",
        "parsed",
    ] {
        assert!(f.get(key).is_some(), "{key}");
    }
    let m = marker(&t, "none");
    assert_eq!(
        (m["turn_id"].is_null(), m["via"].as_str()),
        (true, Some("none"))
    );
    assert_eq!(m["root"], repo.to_string_lossy().as_ref());
}

#[test]
fn non_git_workspace() {
    let t = Tmp::new();
    let root = t.join("plain");
    write(&root, "a.py", "a\n");
    write(&root, "gone.py", "g\n");
    let out = t.facts(&root, &["--no-mark"], &[]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.trim().lines().count(), 1);
    assert!(text.starts_with(
        "No record of when this task began, and this directory is not a git repository"
    ));
    t.turn_start(&root, "t1");
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(&root, "a.py", "a\nmore\n");
    write(&root, "b.py", "b\nc\nd\n");
    fs::remove_file(root.join("gone.py")).unwrap();
    let v = facts_json(&t, &root, &[]);
    assert_eq!(
        files(&v),
        vec![
            ("a.py".into(), 999, 999, false),
            ("b.py".into(), 3, 0, true),
            ("gone.py".into(), 999, 999, false)
        ]
    );
    assert!(t
        .facts_text(&root)
        .contains("3 files changed, +3 (line counts for new files only)"));
}

#[test]
fn path_with_a_space_is_analysed() {
    let t = Tmp::new();
    let repo = t.repo(
        "r",
        &[(
            "my mod.py",
            "def load(path):\n    data = read(path)\n    return parse(data)\n",
        )],
    );
    t.turn_start(&repo, "t1");
    write(&repo, "my mod.py", "def load(path):\n    try:\n        data = read(path)\n        return parse(data)\n    except ValueError:\n        return None\n");
    let v = facts_json(&t, &repo, &[]);
    assert_eq!(v["files"][0]["parsed"], true, "{}", v["files"][0]);
    let p = &v["findings"]["protection_added"];
    assert_eq!(p[0]["path"], "my mod.py", "{v}");
    assert_eq!(p[0]["wraps_existing_lines"], 2);
}

#[test]
fn records_are_per_session_and_facts_follows_the_thread() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a\n")]);
    t.turn_start(&repo, "turn-a"); // session SESSION
    write(&repo, "a.py", "a\nfrom session a\n");
    let other = event("UserPromptSubmit", &repo, "turn-b", "").replace(SESSION, "session-b");
    t.hook("turn-start", &other, &[]);
    // Session b's newer turn does not hide session a's change.
    assert!(t.stop(&repo, "turn-a").contains("block"));
    // Without a thread id, facts takes the newest record (session b): nothing changed since.
    assert!(t.facts_text(&repo).contains("no changed files"));
    for var in ["CODEX_THREAD_ID", "CODEX_SESSION_ID"] {
        let v = facts_json(&t, &repo, &[(var, SESSION)]);
        assert_eq!(
            (v["turn_id"].as_str(), files(&v).len()),
            (Some("turn-a"), 1),
            "{var}"
        );
    }
    // The marker goes to the session of the record used, with how it was chosen.
    t.facts(&repo, &[], &[("CODEX_THREAD_ID", SESSION)]);
    let m = marker(&t, SESSION);
    assert_eq!(
        (
            m["turn_id"].as_str(),
            m["via"].as_str(),
            m["session"].as_str()
        ),
        (Some("turn-a"), Some("thread_id"), Some(SESSION))
    );
    t.facts(&repo, &[], &[]);
    assert_eq!(marker(&t, "session-b")["via"], "newest");
    assert_eq!(t.stop(&repo, "turn-a"), "{}");
}

#[test]
fn turn_records_older_than_twelve_hours_are_ignored_by_facts() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a\n")]);
    t.turn_start(&repo, "t1");
    write(&repo, "a.py", "a\nb\n");
    let path = ws_dir(&t).join(format!("turn-{SESSION}.json"));
    let mut rec: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    rec["time"] = serde_json::json!(rec["time"].as_f64().unwrap() - 13.0 * 3600.0);
    fs::write(&path, rec.to_string()).unwrap();
    let v = facts_json(&t, &repo, &[]);
    assert!(v["header"]
        .as_str()
        .unwrap()
        .starts_with("Uncommitted changes relative to HEAD"));
    assert!(v["turn_id"].is_null());
}

#[test]
fn review_from_a_nested_repository_or_parent_counts() {
    let t = Tmp::new();
    let outer = t.join("outer");
    write(&outer, "notes.md", "n\n");
    let inner = t.repo("outer/inner", &[("a.py", "a\n")]);
    // The session runs in the non-git parent; the model reviews inside the repository.
    t.turn_start(&outer, "t1");
    write(&inner, "a.py", "a\nb\n");
    assert!(t.stop(&outer, "t1").contains("block"));
    // Without a session the marker never counts for another root.
    t.facts(&inner, &[], &[]);
    assert!(t.stop(&outer, "t1").contains("block"));
    // Another session's review does not count either.
    t.facts(&inner, &[], &[("CODEX_THREAD_ID", "another-session")]);
    assert!(t.stop(&outer, "t1").contains("block"));
    t.facts(&inner, &[], &[("CODEX_THREAD_ID", SESSION)]);
    assert_eq!(t.stop(&outer, "t1"), "{}");
    // And the reverse: session in the repository, review run from the parent.
    let t2 = Tmp::new();
    let outer2 = t2.join("outer");
    write(&outer2, "notes.md", "n\n");
    let inner2 = t2.repo("outer/inner", &[("a.py", "a\n")]);
    t2.turn_start(&inner2, "t1");
    write(&inner2, "a.py", "a\nb\n");
    assert!(t2.stop(&inner2, "t1").contains("block"));
    t2.facts(&outer2, &[], &[("CODEX_THREAD_ID", SESSION)]);
    assert_eq!(t2.stop(&inner2, "t1"), "{}");
}

#[test]
fn generated_and_minified_files_are_other_and_not_parsed() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("README.md", "r\n")]);
    t.turn_start(&repo, "t1");
    write(&repo, "dist/app.min.js", "var a=1;\n");
    write(
        &repo,
        "src/bundle.js",
        &format!("var a={};\n", "1+".repeat(1500)),
    );
    write(&repo, "package-lock.json", "{}\n");
    write(&repo, "requirements.txt", "x\n");
    let v = facts_json(&t, &repo, &[]);
    for f in v["files"].as_array().unwrap() {
        assert_eq!(f["kind"], "other", "{f}");
        assert_eq!(f["parsed"], false);
    }
    assert_eq!(t.stop(&repo, "t1"), "{}"); // no source change
}

#[test]
fn not_utf8_text_is_listed_with_large_or_binary_files() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a\n")]);
    t.turn_start(&repo, "t1");
    fs::write(repo.join("latin.py"), b"name = 'caf\xe9'\n").unwrap();
    let text = t.facts_text(&repo);
    assert!(
        text.contains("Large or binary files changed, not analysed: latin.py"),
        "{text}"
    );
}

#[test]
fn home_directory_is_never_listed() {
    let t = Tmp::new();
    let home = t.join("home");
    write(&home, "a.py", "a\n");
    let env = [("HOME", home.to_str().unwrap())];
    let out = t.hook(
        "turn-start",
        &event("UserPromptSubmit", &home, "t1", ""),
        &env,
    );
    assert_eq!(out.status.code(), Some(0));
    write(&home, "b.py", "b\n");
    assert_eq!(t.stop_with(&home, "t1", "", &env), "{}");
    let out = t.facts(&home, &["--no-mark"], &env);
    assert!(String::from_utf8_lossy(&out.stdout)
        .contains("The workspace is too large to track (home directory)"));
}

#[test]
fn unusable_state_directory_still_prints_facts_with_one_stderr_line() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a\n")]);
    write(&repo, "a.py", "a\nb\n");
    let blocker = write(&t.path, "blocker", "x");
    let out = t.facts(
        &repo,
        &[],
        &[("CODE_CRAFT_DROP_DIR", blocker.to_str().unwrap())],
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stdout).starts_with("Uncommitted changes relative to HEAD")
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        "code-craft: cannot use the state directory, so this review was not recorded"
    );
}

#[test]
fn base_tree_gone_behaves_as_without_a_record() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a\n")]);
    write(&repo, "a.py", "a\ndirty\n");
    t.turn_start(&repo, "t1");
    fs::remove_dir_all(ws_dir(&t).join("git")).unwrap();
    write(&repo, "b.py", "b\n");
    assert_eq!(t.stop(&repo, "t1"), "{}");
    let v = facts_json(&t, &repo, &[]);
    assert!(v["header"]
        .as_str()
        .unwrap()
        .starts_with("Uncommitted changes relative to HEAD"));
}

#[test]
fn usage_and_version() {
    let t = Tmp::new();
    let out = t.cmd(&["--version"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("code-craft "));
    let out = t.cmd(&["facts", "--bogus"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = t.cmd(&["hook", "nonsense"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn spaced_calls_count_when_checking_new_helpers() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 0\n")]);
    let first = "def pad(value):\n    return value + 1\nx = pad(2)\n";
    write(&repo, "a.py", first);
    assert!(t
        .facts_text(&repo)
        .contains("one possible call found at a.py:3"));
    write(&repo, "a.py", &format!("{first}y = pad (3)\n"));
    assert!(!t.facts_text(&repo).contains("one possible call"));
}
