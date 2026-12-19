// Snapshots never write inside the user's repository: every scenario compares
// a recursive listing (mode, size, mtime, ctime, inode, content hash) of `.git`
// and of the work tree before and after each hook and `facts` call.
mod common;
use common::*;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Run turn-start, then `edit`, then facts and finish-check; prove that none
/// of the program's calls changed anything under `watched`. Returns the facts JSON.
fn exercise(t: &Tmp, cwd: &Path, watched: &[PathBuf], edit: impl FnOnce()) -> serde_json::Value {
    exercise_except(t, cwd, watched, edit, |_, _, _| false)
}

fn exercise_except(
    t: &Tmp,
    cwd: &Path,
    watched: &[PathBuf],
    edit: impl FnOnce(),
    allowed: impl Fn(&Path, Option<&String>, Option<&String>) -> bool + Copy,
) -> serde_json::Value {
    let snap = |w: &[PathBuf]| w.iter().map(|p| listing(p)).collect::<Vec<_>>();
    let before = snap(watched);
    t.turn_start(cwd, "t1");
    for (b, a) in before.iter().zip(snap(watched)) {
        assert_same_except(b, &a, "turn-start", allowed);
    }
    assert_eq!(t.errors_log(), "", "turn-start logged an error");
    edit();
    let before = snap(watched);
    let out = t.facts(cwd, &["--json", "--no-mark"], &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stop = t.stop(cwd, "t1");
    for (b, a) in before.iter().zip(snap(watched)) {
        assert_same_except(b, &a, "facts and finish-check", allowed);
    }
    assert_eq!(t.errors_log(), "", "an error was logged");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        stop == "{}" || stop.contains("\"decision\":\"block\""),
        "{stop}"
    );
    v
}

fn paths(v: &serde_json::Value) -> Vec<(String, u64, u64, bool, bool)> {
    v["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["path"].as_str().unwrap().to_string(),
                f["added"].as_u64().unwrap_or(999),
                f["removed"].as_u64().unwrap_or(999),
                f["new"].as_bool().unwrap(),
                f["deleted"].as_bool().unwrap(),
            )
        })
        .collect()
}

fn header(v: &serde_json::Value) -> &str {
    v["header"].as_str().unwrap()
}

#[test]
fn staged_changes_including_content_already_packed() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "v1\n"), ("b.py", "b\n")]);
    write(&repo, "a.py", "v2\n");
    git(&repo, &["commit", "-qam", "v2"]);
    git(&repo, &["gc", "-q"]);
    // Staged content identical to a packed blob, and a staged-then-edited file.
    write(&repo, "a.py", "v1\n");
    git(&repo, &["add", "a.py"]);
    write(&repo, "b.py", "b staged\n");
    git(&repo, &["add", "b.py"]);
    write(&repo, "b.py", "b staged\nand edited\n");
    let v = exercise(&t, &repo, &[repo.clone()], || {
        write(&repo, "b.py", "b staged\nand edited\nduring the turn\n");
    });
    assert_eq!(header(&v), "Change since this task began");
    assert_eq!(paths(&v), vec![("b.py".into(), 1, 0, false, false)]);
}

#[test]
fn staged_deletions_untracked_files_and_index_lock() {
    let t = Tmp::new();
    let repo = t.repo(
        "r",
        &[("keep.py", "k\n"), ("gone.py", "g\n"), ("cached.py", "c\n")],
    );
    git(&repo, &["rm", "-q", "gone.py"]);
    git(&repo, &["rm", "-q", "--cached", "cached.py"]);
    write(&repo, "draft.py", "d\n");
    fs::write(repo.join(".git/index.lock"), "held by another process").unwrap();
    let v = exercise(&t, &repo, &[repo.clone()], || {
        write(&repo, "draft.py", "d\ne\n");
        write(&repo, "new/deep/n.py", "n\n");
        fs::remove_file(repo.join("keep.py")).unwrap();
    });
    assert_eq!(
        paths(&v),
        vec![
            ("draft.py".into(), 1, 0, false, false),
            ("keep.py".into(), 0, 1, false, true),
            ("new/deep/n.py".into(), 1, 0, true, false),
        ]
    );
}

#[test]
fn unborn_repository() {
    let t = Tmp::new();
    let repo = t.join("fresh");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    write(&repo, "pre.py", "p\n");
    let v = exercise(&t, &repo, &[repo.clone()], || {
        write(&repo, "a.py", "a\n");
        git(&repo, &["add", "a.py"]);
    });
    assert_eq!(paths(&v), vec![("a.py".into(), 1, 0, true, false)]);
    // Without a turn record: everything against the empty tree.
    let text = t.facts_text(&t.join("fresh"));
    assert!(text.contains("Change since this task began"), "{text}");
}

#[test]
fn detached_head_and_cwd_below_top_level() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("src/a.py", "a\n"), ("src/b.py", "b\n")]);
    write(&repo, "src/a.py", "a2\n");
    git(&repo, &["commit", "-qam", "two"]);
    git(&repo, &["checkout", "-q", "--detach", "HEAD~1"]);
    let v = exercise(&t, &repo.join("src"), &[repo.clone()], || {
        write(&repo, "src/b.py", "b\nmore\n");
    });
    assert_eq!(paths(&v), vec![("src/b.py".into(), 1, 0, false, false)]);
}

#[test]
fn linked_worktree() {
    let t = Tmp::new();
    let main = t.repo("main", &[("a.py", "a\n")]);
    let wt = t.join("wt");
    git(
        &main,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "side"],
    );
    write(&wt, "a.py", "a dirty\n");
    let v = exercise(&t, &wt, &[main.clone(), wt.clone()], || {
        write(&wt, "b.py", "b\n");
    });
    assert_eq!(paths(&v), vec![("b.py".into(), 1, 0, true, false)]);
}

#[test]
fn file_replaced_by_directory_symlinks_crlf_and_binary() {
    let t = Tmp::new();
    let repo = t.repo(
        "r",
        &[
            ("thing", "was a file\n"),
            ("crlf.py", "a\r\nb\r\n"),
            ("img.bin", "x"),
        ],
    );
    let v = exercise(&t, &repo, &[repo.clone()], || {
        fs::remove_file(repo.join("thing")).unwrap();
        write(&repo, "thing/inside.py", "x = 1\n");
        std::os::unix::fs::symlink("crlf.py", repo.join("link.py")).unwrap();
        fs::write(repo.join("crlf.py"), "a\r\nb\r\nc\r\n").unwrap();
        fs::write(repo.join("img.bin"), [0u8, 1, 2, 0, 255]).unwrap();
    });
    let files = paths(&v);
    assert!(
        files.contains(&("thing".into(), 0, 1, false, true)),
        "{files:?}"
    );
    assert!(
        files.contains(&("thing/inside.py".into(), 1, 0, true, false)),
        "{files:?}"
    );
    assert!(
        files.contains(&("crlf.py".into(), 1, 0, false, false)),
        "{files:?}"
    );
    assert!(files.iter().any(|f| f.0 == "link.py" && f.3), "{files:?}");
    let img = v["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "img.bin")
        .unwrap();
    assert_eq!(img["not_analysed"], true);
}

#[test]
fn awkward_file_names() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("-dash.py", "a\n"), ("sp ace.py", "b\n")]);
    let names: Vec<&[u8]> = vec![
        b"q\"uote.py",
        b"new\nline.py",
        b"back\\slash.py",
        b"bad\xff.py",
        b"\"lead.py",
    ];
    let v = exercise(&t, &repo, &[repo.clone()], || {
        write(&repo, "-dash.py", "a\nb\n");
        write(&repo, "sp ace.py", "b\nc\n");
        for n in &names {
            // APFS refuses names that are not UTF-8 (EILSEQ); other file systems take them.
            let made = fs::write(repo.join(std::ffi::OsStr::from_bytes(n)), "x = 1\n");
            if let Err(e) = made {
                assert_eq!(e.raw_os_error(), Some(92), "{n:?}: {e}");
            }
        }
    });
    let got: Vec<String> = paths(&v).into_iter().map(|p| p.0).collect();
    for n in names
        .iter()
        .filter(|n| repo.join(std::ffi::OsStr::from_bytes(n)).exists())
    {
        assert!(
            got.contains(&String::from_utf8_lossy(n).into_owned()),
            "{n:?} missing from {got:?}"
        );
    }
    assert!(got.contains(&"-dash.py".to_string()) && got.contains(&"sp ace.py".to_string()));
}

#[test]
fn split_index_repository() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a\n")]);
    git(&repo, &["config", "core.splitIndex", "true"]);
    git(&repo, &["update-index", "--split-index"]);
    write(&repo, "a.py", "a\nb\n");
    // Every git command that reads a split index (the user's own `git status`
    // too) refreshes the mtime of .git/sharedindex.*; its content stays the same.
    let same_content = |p: &Path, a: Option<&String>, b: Option<&String>| {
        let tail = |s: Option<&String>| {
            s.map(|s| {
                let f: Vec<&str> = s.split(' ').collect();
                (f[0].to_string(), f[1].to_string(), f[5].to_string())
            })
        };
        p.to_string_lossy().starts_with(".git/sharedindex.") && tail(a) == tail(b)
    };
    let v = exercise_except(
        &t,
        &repo,
        &[repo.clone()],
        || {
            write(&repo, "c.py", "c\n");
        },
        same_content,
    );
    assert_eq!(paths(&v), vec![("c.py".into(), 1, 0, true, false)]);
}

#[test]
fn safecrlf_and_filtered_files() {
    let t = Tmp::new();
    let repo = t.repo(
        "r",
        &[
            (".gitattributes", "*.dat filter=lfs\n"),
            ("a.dat", "pointer\n"),
            ("m.py", "x\n"),
        ],
    );
    git(&repo, &["config", "core.safecrlf", "true"]);
    git(&repo, &["config", "core.autocrlf", "input"]);
    git(
        &repo,
        &[
            "config",
            "filter.lfs.clean",
            "sh -c 'echo ran > ran-clean-filter; cat'",
        ],
    );
    let v = exercise(&t, &repo, &[repo.clone()], || {
        fs::write(repo.join("m.py"), "x\r\ny\n").unwrap(); // mixed line endings
        write(&repo, "a.dat", "big content\n");
    });
    assert!(
        !repo.join("ran-clean-filter").exists(),
        "the clean filter ran"
    );
    let files = paths(&v);
    assert!(files.iter().any(|f| f.0 == "m.py"), "{files:?}");
    let dat = v["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "a.dat")
        .unwrap();
    assert_eq!(dat["not_analysed"], true);
}

#[test]
fn nested_repository_and_submodule_get_a_token_and_a_closing_line() {
    let t = Tmp::new();
    let lib = t.repo("lib", &[("l.py", "l\n")]);
    let repo = t.repo("r", &[("a.py", "a\n")]);
    git(
        &repo,
        &[
            "submodule",
            "add",
            "-q",
            lib.to_str().unwrap(),
            "vendor/lib",
        ],
    );
    git(&repo, &["commit", "-qm", "sub"]);
    let nested = repo.join("nested");
    fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    write(&nested, "n.py", "n\n");
    t.turn_start(&repo, "t1");
    let v = exercise(&t, &repo, &[repo.clone()], || {
        write(&repo.join("vendor/lib"), "l.py", "l changed\n");
        write(&nested, "n.py", "n changed\n");
    });
    let nested_repos: Vec<&str> = v["nested_repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    assert_eq!(nested_repos, vec!["nested", "vendor/lib"]);
    assert!(paths(&v).is_empty(), "{:?}", paths(&v));
    // Not a source change for the Stop decision, and one closing line in the text.
    assert_eq!(t.stop(&repo, "t1"), "{}");
    let text = t.facts_text(&repo);
    assert!(text.contains("Nested repositories changed, not analysed here: nested, vendor/lib. Run this command with that directory as PATH to review it."), "{text}");
    // Without a turn record a submodule is not listed: nothing earlier to compare.
    let fresh = Tmp::new();
    let text = fresh.facts_text(&repo);
    assert!(
        text.contains("Nested repositories changed, not analysed here: nested."),
        "{text}"
    );
}

#[test]
fn not_a_repository_and_vanished_file() {
    let t = Tmp::new();
    let plain = t.join("plain");
    write(&plain, "a.py", "a\n");
    let v = exercise(&t, &plain, &[plain.clone()], || {
        write(&plain, "b.py", "b\n");
        fs::remove_file(plain.join("a.py")).unwrap();
    });
    assert_eq!(
        paths(&v),
        vec![
            ("a.py".into(), 999, 999, false, true),
            ("b.py".into(), 1, 0, true, false)
        ]
    );
    // A staged file deleted from disk ("AD"): recorded as gone, no error.
    let repo = t.repo("r", &[("a.py", "a\n")]);
    write(&repo, "staged.py", "s\n");
    git(&repo, &["add", "staged.py"]);
    fs::remove_file(repo.join("staged.py")).unwrap();
    t.turn_start(&repo, "t2");
    assert_eq!(t.errors_log(), "");
}

#[test]
fn snapshot_of_reverted_work_equals_the_start() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a\n")]);
    write(&repo, "a.py", "dirty\n");
    t.turn_start(&repo, "t1");
    write(&repo, "a.py", "changed\n");
    write(&repo, "a.py", "dirty\n");
    assert_eq!(t.stop(&repo, "t1"), "{}");
    assert!(t.facts_text(&repo).contains("no changed files"));
}

#[test]
fn too_many_paths_is_too_large() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "a\n")]);
    for i in 0..2001 {
        fs::write(repo.join(format!("f{i}.txt")), "x").unwrap();
    }
    t.turn_start(&repo, "t1");
    write(&repo, "a.py", "b\n");
    assert_eq!(t.stop(&repo, "t1"), "{}");
    assert!(t
        .facts_text(&repo)
        .contains("The workspace is too large to track (more than 2000 changed paths)"));
}
