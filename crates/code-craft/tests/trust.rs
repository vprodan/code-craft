// What the agent's sandbox could plant cannot make the hooks write outside
// their directories, block, or run programs; where state lives; the limits.
mod common;
use common::*;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SESSION: &str = "01a28aa4-1341-71a0-b46d-e53578ef3aed";

fn ws_dir(t: &Tmp) -> PathBuf {
    fs::read_dir(t.state())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .unwrap()
}

fn mkfifo(path: &Path) {
    let c = CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(
        unsafe { libc::mkfifo(c.as_ptr(), 0o600) },
        0,
        "{}",
        path.display()
    );
}

/// Give a symlink itself an old modification time.
fn age_link(path: &Path, secs: i64) {
    let c = CString::new(path.as_os_str().as_bytes()).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let t = libc::timeval {
        tv_sec: (now - secs) as libc::time_t,
        tv_usec: 0,
    };
    assert_eq!(unsafe { libc::lutimes(c.as_ptr(), [t, t].as_ptr()) }, 0);
}

fn dir_size(p: &Path) -> u64 {
    let Ok(m) = fs::symlink_metadata(p) else {
        return 0;
    };
    if !m.is_dir() {
        return m.len();
    }
    fs::read_dir(p)
        .unwrap()
        .flatten()
        .map(|e| dir_size(&e.path()))
        .sum()
}

// ------------------------------------------------------------ 1.1 private state

#[test]
fn planted_symlinks_in_the_state_directory_are_never_followed() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    symlink("a.py", repo.join("link.py")).unwrap(); // a dirty symlink: hashed through a scratch directory
    t.turn_start(&repo, "t1");
    let ws = ws_dir(&t);
    let outside = write(&t.path, "outside/file", "keep\n");
    let outside_dir = t.join("outside/dir");
    fs::create_dir_all(&outside_dir).unwrap();
    for link in [
        t.state().join("errors.log"),
        t.state().join("pruned"),
        ws.join("store-checked"),
    ] {
        let _ = fs::remove_file(&link);
        symlink(&outside, &link).unwrap();
        age_link(&link, 3 * 24 * 3600);
    }
    fs::rename(ws.join("git"), ws.join("git-real")).unwrap();
    symlink(&outside_dir, ws.join("git")).unwrap();
    // turn-start (prune, store check, snapshot), a failing hook (log), finish-check.
    let out = t.hook(
        "turn-start",
        &event("UserPromptSubmit", &repo, "t2", ""),
        &[],
    );
    assert_eq!((out.status.code(), out.stdout), (Some(0), vec![]));
    t.hook("finish-check", "not json", &[]);
    t.stop(&repo, "t2");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "keep\n");
    assert_eq!(
        fs::read_dir(&outside_dir).unwrap().count(),
        0,
        "objects landed outside the state directory"
    );
    // The turn record written over a planted symlink replaces the link.
    fs::remove_file(ws.join("git")).unwrap();
    fs::rename(ws.join("git-real"), ws.join("git")).unwrap();
    let record = ws.join(format!("turn-{SESSION}.json"));
    fs::remove_file(&record).unwrap();
    symlink(&outside, &record).unwrap();
    t.turn_start(&repo, "t3");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "keep\n");
    assert!(fs::symlink_metadata(&record).unwrap().is_file());
    // No scratch directory left behind.
    assert!(fs::read_dir(ws.join("git"))
        .unwrap()
        .flatten()
        .all(|e| !e.file_name().to_string_lossy().starts_with("scratch")));
}

#[test]
fn planted_fifos_never_block_a_hook() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    t.turn_start(&repo, "t1");
    write(&repo, "a.py", "x = 2\n");
    t.facts(&repo, &["--no-mark"], &[]);
    // A marker directory in the drop, then FIFOs where the hooks read and log.
    t.facts(&repo, &[], &[("CODEX_THREAD_ID", SESSION)]);
    let drop_ws = fs::read_dir(t.drop_dir())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .unwrap();
    let marker = drop_ws.join(format!("review-{SESSION}.json"));
    fs::remove_file(&marker).unwrap();
    mkfifo(&marker);
    let _ = fs::remove_file(t.state().join("errors.log"));
    mkfifo(&t.state().join("errors.log"));
    let started = Instant::now();
    assert!(t.stop(&repo, "t1").contains("block")); // a FIFO is no marker
    t.hook("turn-start", "not json", &[]); // logging into a FIFO
    let record = ws_dir(&t).join(format!("turn-{SESSION}.json"));
    fs::remove_file(&record).unwrap();
    mkfifo(&record);
    assert_eq!(t.stop(&repo, "t1"), "{}"); // a FIFO is no turn record
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn an_existing_directory_without_the_sentinel_is_left_alone() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    let theirs = t.join("theirs");
    fs::create_dir_all(theirs.join("0123456789abcdef")).unwrap();
    write(&theirs, "0123456789abcdef/turn-x.json", "{}");
    fs::set_permissions(&theirs, fs::Permissions::from_mode(0o755)).unwrap();
    let env = [("CODE_CRAFT_STATE_DIR", theirs.to_str().unwrap())];
    let out = t.hook(
        "turn-start",
        &event("UserPromptSubmit", &repo, "t1", ""),
        &env,
    );
    assert_eq!((out.status.code(), out.stdout), (Some(0), vec![]));
    assert_eq!(
        fs::metadata(&theirs).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert!(!theirs.join(".code-craft-state").exists());
    assert_eq!(fs::read_dir(&theirs).unwrap().count(), 1);
    assert!(theirs.join("0123456789abcdef/turn-x.json").exists());
}

#[test]
fn default_location_and_a_relative_state_dir_is_ignored() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    let home = t.join("home");
    fs::create_dir_all(&home).unwrap();
    let mut c = t.cmd(&["hook", "turn-start"]);
    c.env("CODE_CRAFT_STATE_DIR", "rel-state")
        .env("HOME", &home)
        .env_remove("XDG_CACHE_HOME")
        .current_dir(&repo);
    let out = run_with_input(c, event("UserPromptSubmit", &repo, "t1", "").as_bytes());
    assert_eq!(out.status.code(), Some(0));
    assert!(!repo.join("rel-state").exists() && !t.join("rel-state").exists());
    let state = home.join(".cache/code-craft");
    assert!(state.join(".code-craft-state").is_file());
    assert!(fs::read_dir(&state)
        .unwrap()
        .flatten()
        .any(|e| e.path().is_dir()));
    let log = fs::read_to_string(state.join("errors.log")).unwrap();
    assert!(
        log.contains("relative CODE_CRAFT_STATE_DIR ignored"),
        "{log}"
    );
    // XDG_CACHE_HOME, when absolute, wins over HOME.
    let xdg = t.join("xdg");
    let mut c = t.cmd(&["hook", "turn-start"]);
    c.env_remove("CODE_CRAFT_STATE_DIR")
        .env("HOME", &home)
        .env("XDG_CACHE_HOME", &xdg);
    run_with_input(c, event("UserPromptSubmit", &repo, "t1", "").as_bytes());
    assert!(xdg.join("code-craft/.code-craft-state").is_file());
}

#[test]
fn hooks_do_nothing_when_the_workspace_contains_or_is_the_state_directory() {
    let t = Tmp::new();
    let home = t.join("home");
    write(&home, "notes.py", "x = 1\n");
    let state = home.join(".cache/code-craft");
    for cwd in [home.clone(), state.clone()] {
        let mut c = t.cmd(&["hook", "turn-start"]);
        c.env_remove("CODE_CRAFT_STATE_DIR")
            .env("HOME", &home)
            .env_remove("XDG_CACHE_HOME");
        let out = run_with_input(c, event("UserPromptSubmit", &cwd, "t1", "").as_bytes());
        assert_eq!(out.status.code(), Some(0));
        let dirs = fs::read_dir(&state)
            .map(|rd| rd.flatten().filter(|e| e.path().is_dir()).count())
            .unwrap_or(0);
        assert_eq!(
            dirs,
            0,
            "a workspace directory was made for {}",
            cwd.display()
        );
    }
}

#[test]
fn errors_log_holds_no_workspace_text() {
    let t = Tmp::new();
    let repo = t.repo("secret-name", &[("a.py", "x = 1\n")]);
    // git fails inside the repository: its message would name the path.
    fs::write(repo.join(".git/HEAD"), "garbage\n").unwrap();
    t.hook(
        "turn-start",
        &event("UserPromptSubmit", &repo, "t1", ""),
        &[],
    );
    t.hook(
        "turn-start",
        "{\"cwd\": \"/no/such/secret-name\", \"turn_id\": \"x\"}",
        &[],
    );
    let log = t.errors_log();
    assert!(!log.is_empty());
    assert!(!log.contains("secret-name"), "{log}");
    for line in log.lines() {
        assert!(
            line.chars().count() <= 200 && !line.chars().any(|c| c.is_control()),
            "{line}"
        );
    }
}

// ------------------------------------------------------------ 1.2 the drop, 1.3 facts

#[test]
fn hooks_never_write_the_drop_and_facts_leaves_the_private_state_as_it_was() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    t.turn_start(&repo, "t1");
    write(&repo, "a.py", "x = 2\n");
    write(&repo, "new.py", "n = 1\n");
    t.stop(&repo, "t1");
    assert!(!t.drop_dir().exists(), "a hook wrote the drop");
    // Files only: facts makes and removes its temporary store in the
    // workspace's private directory, which changes that directory's times.
    let files = |root: &Path| -> std::collections::BTreeMap<PathBuf, String> {
        listing(root)
            .into_iter()
            .filter(|(p, _)| fs::symlink_metadata(root.join(p)).map_or(true, |m| !m.is_dir()))
            .collect()
    };
    let before = files(&t.state());
    let temps = || -> std::collections::BTreeSet<String> {
        fs::read_dir("/tmp")
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("code-craft-facts-"))
            .collect()
    };
    let temps_before = temps();
    let out = t.facts(&repo, &[], &[("CODEX_THREAD_ID", SESSION)]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("new files (1): new.py"));
    assert_same(&before, &files(&t.state()), "private state");
    assert!(fs::read_dir(ws_dir(&t))
        .unwrap()
        .flatten()
        .all(|e| !e.file_name().to_string_lossy().starts_with("tmp-")));
    // Other tests run `facts` at the same time: wait for their stores to go.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !temps().is_subset(&temps_before) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        temps().is_subset(&temps_before),
        "a temporary store was left in /tmp"
    );
    // The marker: six fields, in the drop.
    let drop_ws = fs::read_dir(t.drop_dir())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .unwrap();
    let m: serde_json::Value =
        serde_json::from_slice(&fs::read(drop_ws.join(format!("review-{SESSION}.json"))).unwrap())
            .unwrap();
    let mut keys: Vec<&str> = m.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(
        keys,
        vec!["root", "session", "time", "tree", "turn_id", "via"]
    );
    assert_eq!(t.stop(&repo, "t1"), "{}");
}

#[test]
fn facts_refuses_a_drop_reached_through_a_symlink() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    let outside = t.join("outside");
    fs::create_dir_all(&outside).unwrap();
    let link = t.join("drop-link");
    symlink(&outside, &link).unwrap();
    let out = t.facts(
        &repo,
        &[],
        &[("CODE_CRAFT_DROP_DIR", link.to_str().unwrap())],
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        "code-craft: cannot use the state directory, so this review was not recorded"
    );
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    // A workspace directory inside the drop that is a symlink.
    t.facts(&repo, &[], &[]);
    let drop_ws = fs::read_dir(t.drop_dir())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .unwrap();
    fs::remove_dir_all(&drop_ws).unwrap();
    symlink(&outside, &drop_ws).unwrap();
    let out = t.facts(&repo, &[], &[]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot use the state directory"));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn a_marker_that_is_a_symlink_or_too_large_is_no_marker() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    t.turn_start(&repo, "t1");
    write(&repo, "a.py", "x = 2\n");
    t.facts(&repo, &[], &[("CODEX_THREAD_ID", SESSION)]);
    assert_eq!(t.stop(&repo, "t1"), "{}");
    let drop_ws = fs::read_dir(t.drop_dir())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .unwrap();
    let marker = drop_ws.join(format!("review-{SESSION}.json"));
    let copy = t.join("copy.json");
    fs::rename(&marker, &copy).unwrap();
    symlink(&copy, &marker).unwrap();
    assert!(t.stop(&repo, "t1").contains("block"));
    fs::remove_file(&marker).unwrap();
    let mut big: serde_json::Value = serde_json::from_slice(&fs::read(&copy).unwrap()).unwrap();
    big["padding"] = serde_json::json!("x".repeat(5000));
    fs::write(&marker, big.to_string()).unwrap();
    assert!(t.stop(&repo, "t1").contains("block"));
}

// ------------------------------------------------------------ 2. git

fn marker_script(t: &Tmp, name: &str) -> (PathBuf, PathBuf) {
    let marker = t.join(&format!("{name}-ran"));
    let script = write(
        &t.path,
        &format!("{name}.sh"),
        &format!("#!/bin/sh\necho ran >> '{}'\ncat\n", marker.display()),
    );
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    (script, marker)
}

#[test]
fn a_filter_driver_named_with_an_equals_sign_does_not_run() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("x.txt", "a\n"), ("a.py", "x = 1\n")]);
    let (script, marker) = marker_script(&t, "filter");
    write(&repo, ".gitattributes", "*.txt filter=a=b\n");
    git(
        &repo,
        &["config", "filter.a=b.clean", script.to_str().unwrap()],
    );
    git(&repo, &["config", "filter.a=b.required", "true"]);
    t.turn_start(&repo, "t1");
    write(&repo, "x.txt", "b\n");
    write(&repo, "a.py", "x = 2\n");
    assert!(t.stop(&repo, "t1").contains("block"));
    t.facts_text(&repo);
    assert!(!marker.exists(), "the filter ran");
}

#[test]
fn no_git_command_runs_inside_a_submodule() {
    let t = Tmp::new();
    let sub = t.repo("sub-src", &[("s.txt", "s\n")]);
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    git(
        &repo,
        &["submodule", "add", "-q", sub.to_str().unwrap(), "sub"],
    );
    git(&repo, &["commit", "-qm", "add submodule"]);
    let (script, marker) = marker_script(&t, "subfilter");
    let inner = repo.join("sub");
    write(&inner, ".gitattributes", "*.txt filter=f\n");
    git(
        &inner,
        &["config", "filter.f.clean", script.to_str().unwrap()],
    );
    git(&inner, &["config", "filter.f.required", "true"]);
    t.turn_start(&repo, "t1");
    write(&inner, "s.txt", "changed\n");
    write(&repo, "a.py", "x = 2\n");
    let v: serde_json::Value =
        serde_json::from_slice(&t.facts(&repo, &["--json", "--no-mark"], &[]).stdout).unwrap();
    assert_eq!(v["nested_repos"], serde_json::json!(["sub"]));
    assert!(t.stop(&repo, "t1").contains("block"));
    assert!(!marker.exists(), "the submodule's filter ran");
}

#[test]
fn a_signature_program_from_the_repository_config_does_not_run() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    let marker = t.join("gpg-ran");
    let gpg = write(
        &t.path,
        "gpg.sh",
        &format!(
            "#!/bin/sh\necho ran >> '{}'\ncat > /dev/null\necho '[GNUPG:] SIG_CREATED ' >&2\nprintf -- '-----BEGIN PGP SIGNATURE-----\\n\\nAAAA\\n-----END PGP SIGNATURE-----\\n'\n",
            marker.display()
        ),
    );
    fs::set_permissions(&gpg, fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["config", "gpg.program", gpg.to_str().unwrap()]);
    git(&repo, &["config", "log.showSignature", "true"]);
    for fallback in [false, true] {
        if fallback {
            git(&repo, &["config", "core.logAllRefUpdates", "false"]);
            let _ = fs::remove_dir_all(repo.join(".git/logs"));
        }
        t.turn_start(&repo, "t1");
        write(&repo, "a.py", &format!("x = 1\ny = {fallback}\n"));
        git(&repo, &["commit", "-qa", "-S", "-m", "signed"]);
        let _ = fs::remove_file(&marker);
        t.facts_text(&repo);
        // Without a reflog a HEAD move means no record: the turn may end.
        assert_eq!(t.stop(&repo, "t1").contains("block"), !fallback);
        assert!(
            !marker.exists(),
            "a signature program ran (no reflog: {fallback})"
        );
    }
}

#[test]
fn a_repository_below_a_path_with_a_colon_is_tracked() {
    let t = Tmp::new();
    let repo = t.repo("a:b/r", &[("a.py", "x = 1\n")]);
    write(&repo, "a.py", "x = 1\nbefore = 1\n");
    t.turn_start(&repo, "t1");
    write(&repo, "a.py", "x = 1\nbefore = 1\nduring = 1\n");
    let v: serde_json::Value =
        serde_json::from_slice(&t.facts(&repo, &["--json", "--no-mark"], &[]).stdout).unwrap();
    assert_eq!(v["header"], "Change since this task began");
    assert_eq!(v["files"][0]["added"], 1);
    assert!(t.stop(&repo, "t1").contains("block"));
}

#[test]
fn an_unreadable_dirty_file_does_not_stop_tracking() {
    if unsafe { libc::getuid() } == 0 {
        return; // root reads everything
    }
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n"), ("locked.py", "l = 1\n")]);
    let locked = write(&repo, "locked.py", "l = 2\n");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    t.turn_start(&repo, "t1");
    write(&repo, "a.py", "x = 2\n");
    let out = t.stop(&repo, "t1");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(out.contains("block"), "{out}");
    let rec: serde_json::Value =
        serde_json::from_slice(&fs::read(ws_dir(&t).join(format!("turn-{SESSION}.json"))).unwrap())
            .unwrap();
    assert_eq!(rec["snapshot"]["tokens"]["locked.py"], "unreadable");
    assert_eq!(t.errors_log(), "");
}

#[test]
fn one_snapshot_hashes_at_most_32_mb() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    // 40 untracked files of 1,000,000 incompressible bytes, and two over 1 MB.
    let mut seed: u64 = 0x9e3779b97f4a7c15;
    let mut noise = |n: usize| -> Vec<u8> {
        (0..n)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect()
    };
    for i in 0..40 {
        fs::write(repo.join(format!("data{i:02}.bin")), noise(1_000_000)).unwrap();
    }
    for i in 0..2 {
        fs::write(repo.join(format!("big{i}.bin")), noise(1_500_000)).unwrap();
    }
    t.turn_start(&repo, "t1");
    let store = dir_size(&ws_dir(&t).join("git"));
    assert!(store < 33 * 1024 * 1024, "store holds {store} bytes");
    let rec: serde_json::Value =
        serde_json::from_slice(&fs::read(ws_dir(&t).join(format!("turn-{SESSION}.json"))).unwrap())
            .unwrap();
    let tokens = rec["snapshot"]["tokens"].as_object().unwrap();
    assert!(tokens.contains_key("big0.bin") && tokens.contains_key("big1.bin"));
    assert!(tokens.len() >= 2 + 7, "{}", tokens.len());
}

#[test]
fn facts_keeps_its_temporary_store_in_the_private_directory_when_it_can() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    t.turn_start(&repo, "t1");
    write(&repo, "a.py", "x = 2\n");
    let ws = ws_dir(&t);
    let mtime = || fs::metadata(&ws).unwrap().modified().unwrap();
    let before = mtime();
    std::thread::sleep(Duration::from_millis(20));
    assert!(t.facts_text(&repo).contains("1 file changed"));
    assert_ne!(
        mtime(),
        before,
        "the store was not made in the private directory"
    );
    // Not writable (as inside the sandbox): the store goes under /tmp.
    fs::set_permissions(&ws, fs::Permissions::from_mode(0o500)).unwrap();
    let before = mtime();
    std::thread::sleep(Duration::from_millis(20));
    let out = t.facts(&repo, &["--no-mark"], &[]);
    fs::set_permissions(&ws, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 file changed"));
    assert_eq!(mtime(), before);
}

#[test]
fn a_special_ignore_or_attributes_file_skips_tracking_at_once() {
    for name in [".gitignore", ".gitattributes", ".git/info/exclude"] {
        let t = Tmp::new();
        let repo = t.repo("r", &[("a.py", "x = 1\n")]);
        let path = repo.join(name);
        let _ = fs::remove_file(&path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        mkfifo(&path);
        let started = Instant::now();
        t.turn_start(&repo, "t1");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{name}: {:?}",
            started.elapsed()
        );
        let rec: serde_json::Value = serde_json::from_slice(
            &fs::read(ws_dir(&t).join(format!("turn-{SESSION}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(rec["snapshot"]["too_large"], true, "{name}");
        write(&repo, "a.py", "x = 2\n");
        assert_eq!(t.stop(&repo, "t1"), "{}");
        fs::remove_file(&path).unwrap();
    }
}

#[test]
fn the_leak_check_finds_a_record_of_a_test_directory() {
    let t = Tmp::new();
    let other = Tmp::new();
    let place = other.join("fake-drop");
    write(
        &place,
        "0123456789abcdef/review-x.json",
        &format!("{{\"root\": \"{}/r\"}}", t.path.display()),
    );
    assert_eq!(t.leaked_in(&[place.clone()]).len(), 1);
    assert!(other.leaked_in(&[place]).is_empty());
}
