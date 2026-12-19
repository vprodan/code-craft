// The hooks as Codex runs them: event JSON on stdin, answer on stdout, exit 0
// always, fail open on every error; and the hooks.json command strings.
mod common;
use common::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn rules() -> String {
    fs::read_to_string(plugin_dir().join("context/session-rules.md")).unwrap()
}

#[test]
fn session_start_injects_rules() {
    let t = Tmp::new();
    let out = t.hook(
        "session-start",
        &event("SessionStart", &t.path, "", ""),
        &[],
    );
    assert_eq!(out.status.code(), Some(0));
    let v = json(&String::from_utf8(out.stdout).unwrap());
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
    assert_eq!(v["hookSpecificOutput"]["additionalContext"], rules());
}

#[test]
fn subagent_start_names_its_event() {
    let t = Tmp::new();
    let out = t.hook(
        "session-start",
        &event("SubagentStart", &t.path, "t", ""),
        &[],
    );
    let v = json(&String::from_utf8(out.stdout).unwrap());
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SubagentStart");
}

// ------------------------------------------- SubagentStart and the transcript

fn rules_record(role: &str) -> String {
    serde_json::json!({
        "timestamp": "2026-12-19T10:00:00Z",
        "ordinal": 11,
        "type": "response_item",
        "payload": {
            "type": "message",
            "id": "msg_1",
            "role": role,
            "content": [{"type": "input_text", "text": rules()}],
        }
    })
    .to_string()
}

fn other_record(text: &str) -> String {
    serde_json::json!({
        "type": "response_item",
        "payload": {
            "type": "message",
            "role": "user",
            "content": [{"type": "input_text", "text": text}],
        }
    })
    .to_string()
}

fn subagent_event(t: &Tmp, transcript: Option<&str>) -> String {
    let extra = transcript.map_or(String::new(), |p| {
        format!("\"transcript_path\": {}", serde_json::to_string(p).unwrap())
    });
    // The common event already carries a (relative to nothing real) transcript
    // path; replace it so that only the requested one is present.
    let base = event("SubagentStart", &t.path, "t", "");
    let mut v: serde_json::Value = serde_json::from_str(&base).unwrap();
    v.as_object_mut().unwrap().remove("transcript_path");
    let mut text = v.to_string();
    if !extra.is_empty() {
        text.pop();
        text.push_str(&format!(", {extra}}}"));
    }
    text
}

/// The answer's `additionalContext`, or None when the hook printed nothing.
fn added_context(out: &std::process::Output) -> Option<String> {
    assert_eq!(out.status.code(), Some(0));
    if out.stdout.is_empty() {
        return None;
    }
    let v = json(&String::from_utf8(out.stdout.clone()).unwrap());
    v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .map(str::to_string)
}

fn subagent(t: &Tmp, transcript: Option<&str>) -> Option<String> {
    let out = t.hook("session-start", &subagent_event(t, transcript), &[]);
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    let got = added_context(&out);
    assert_eq!(t.errors_log(), "", "nothing is logged");
    got
}

fn transcript(t: &Tmp, name: &str, lines: &[String]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    write(&t.path, name, &text).to_string_lossy().into_owned()
}

#[test]
fn subagent_start_adds_nothing_when_the_transcript_holds_the_rules() {
    let t = Tmp::new();
    let path = transcript(
        &t,
        "t.jsonl",
        &[other_record("hello"), rules_record("developer")],
    );
    assert_eq!(subagent(&t, Some(&path)), None);
}

#[test]
fn subagent_start_adds_the_rules_when_the_transcript_lacks_them() {
    let t = Tmp::new();
    let path = transcript(&t, "t.jsonl", &[other_record("hello"), other_record("bye")]);
    assert_eq!(subagent(&t, Some(&path)), Some(rules()));
}

#[test]
fn only_a_developer_message_counts_as_the_rules() {
    let t = Tmp::new();
    let output = serde_json::json!({
        "type": "response_item",
        "payload": {"type": "custom_tool_call_output", "call_id": "c",
                    "output": [{"type": "input_text", "text": rules()}]}
    })
    .to_string();
    for (name, record) in [
        ("tool", output),
        ("user", rules_record("user")),
        ("assistant", rules_record("assistant")),
    ] {
        let path = transcript(&t, &format!("{name}.jsonl"), &[record]);
        assert_eq!(subagent(&t, Some(&path)), Some(rules()), "{name}");
    }
}

#[test]
fn an_unusable_transcript_path_means_the_rules_are_added() {
    let t = Tmp::new();
    let good = transcript(&t, "good.jsonl", &[rules_record("developer")]);
    assert_eq!(subagent(&t, None), Some(rules()), "no path");
    assert_eq!(subagent(&t, Some("good.jsonl")), Some(rules()), "relative");
    let missing = t.join("missing.jsonl").to_string_lossy().into_owned();
    assert_eq!(subagent(&t, Some(&missing)), Some(rules()), "missing");
    let link = t.join("link.jsonl");
    std::os::unix::fs::symlink(&good, &link).unwrap();
    let link = link.to_string_lossy().into_owned();
    assert_eq!(subagent(&t, Some(&link)), Some(rules()), "symlink");
    assert_eq!(subagent(&t, Some(&good)), None, "the target itself works");
    let fifo = t.join("fifo.jsonl");
    let c = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let fifo = fifo.to_string_lossy().into_owned();
    let started = Instant::now();
    assert_eq!(subagent(&t, Some(&fifo)), Some(rules()), "fifo");
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn session_start_ignores_the_transcript() {
    let t = Tmp::new();
    let path = transcript(&t, "t.jsonl", &[rules_record("developer")]);
    for source in ["startup", "compact"] {
        let extra = format!(
            "\"transcript_path\": {}, \"source\": \"{source}\"",
            serde_json::to_string(&path).unwrap()
        );
        let out = t.hook(
            "session-start",
            &event("SessionStart", &t.path, "", &extra),
            &[],
        );
        assert_eq!(added_context(&out), Some(rules()), "{source}");
    }
}

#[test]
fn malformed_and_cut_lines_are_skipped() {
    let t = Tmp::new();
    let record = rules_record("developer");
    let text = format!(
        "not json {{\n{record}\n{}",
        &record[..record.len() / 2] // the last line is cut, with no newline
    );
    let path = write(&t.path, "t.jsonl", &text)
        .to_string_lossy()
        .into_owned();
    assert_eq!(subagent(&t, Some(&path)), None);
}

#[test]
fn the_rules_after_a_huge_line_are_still_found() {
    let t = Tmp::new();
    let huge = other_record(&"x".repeat(2 * 1024 * 1024));
    let path = transcript(&t, "t.jsonl", &[huge, rules_record("developer")]);
    assert_eq!(subagent(&t, Some(&path)), None);
}

#[test]
fn garbage_stdin_fails_open_with_one_log_line() {
    let t = Tmp::new();
    for (hook, expected) in [
        ("session-start", ""),
        ("turn-start", ""),
        ("finish-check", "{}"),
    ] {
        let out = t.hook(hook, "not json {", &[]);
        assert_eq!(out.status.code(), Some(0), "{hook}");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), expected, "{hook}");
    }
    assert_eq!(t.errors_log().lines().count(), 3, "{}", t.errors_log());
    let out = t.hook("finish-check", "[]", &[]);
    assert_eq!(out.stdout, b"{}");
}

#[test]
fn switched_off_prints_the_neutral_answer() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    let off = [("CODE_CRAFT", "off")];
    assert_eq!(
        t.hook("session-start", &event("SessionStart", &repo, "", ""), &off)
            .stdout,
        b""
    );
    t.turn_start(&repo, "t1");
    write(&repo, "a.py", "x = 2\n");
    assert_eq!(t.stop_with(&repo, "t1", "", &off), "{}");
    assert_eq!(
        t.stop_with(&repo, "t1", "", &[("CODE_CRAFT_FINISH_CHECK", "OFF")]),
        "{}"
    );
    assert!(t.stop(&repo, "t1").contains("\"decision\":\"block\""));
}

#[test]
fn turn_start_records_the_turn_per_session_in_a_private_directory() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    t.turn_start(&repo.join("."), "t-9");
    assert_eq!(t.errors_log(), "");
    let records: Vec<_> = fs::read_dir(t.state())
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_dir())
        .collect();
    assert_eq!(records.len(), 1);
    let ws = records[0].path();
    let rec: serde_json::Value = serde_json::from_slice(
        &fs::read(ws.join("turn-01a28aa4-1341-71a0-b46d-e53578ef3aed.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(rec["turn_id"], "t-9");
    assert_eq!(rec["root"], repo.to_string_lossy().as_ref());
    assert_eq!(rec["snapshot"]["kind"], "git");
    assert!(rec["snapshot"]["tree"].as_str().unwrap().len() >= 40);
    assert_eq!(
        fs::metadata(t.state()).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&ws).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn turn_start_switched_off_removes_this_sessions_record() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    t.turn_start(&repo, "t1");
    let count = || {
        fs::read_dir(t.state())
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_dir())
            .flat_map(|d| fs::read_dir(d.path()).unwrap().flatten())
            .filter(|f| f.file_name().to_string_lossy().starts_with("turn-"))
            .count()
    };
    assert_eq!(count(), 1);
    let out = t.hook(
        "turn-start",
        &event("UserPromptSubmit", &repo, "t2", ""),
        &[("CODE_CRAFT", "off")],
    );
    assert_eq!((out.status.code(), out.stdout), (Some(0), vec![]));
    assert_eq!(count(), 0);
}

#[test]
fn missing_turn_id_is_logged() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x\n")]);
    let out = t.hook(
        "turn-start",
        &format!("{{\"cwd\": {:?}}}", repo.to_string_lossy()),
        &[],
    );
    assert_eq!((out.status.code(), out.stdout), (Some(0), vec![]));
    assert!(
        t.errors_log()
            .contains("turn_start state no turn_id in event")
            || t.errors_log().contains("no turn_id in event"),
        "{}",
        t.errors_log()
    );
}

#[test]
fn unusable_state_dir_fails_open() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x\n")]);
    let blocker = write(&t.path, "not-a-dir", "x");
    let env = [("CODE_CRAFT_STATE_DIR", blocker.to_str().unwrap())];
    let out = t.hook(
        "turn-start",
        &event("UserPromptSubmit", &repo, "t1", ""),
        &env,
    );
    assert_eq!((out.status.code(), out.stdout), (Some(0), vec![]));
    let out = t.hook("finish-check", &event("Stop", &repo, "t1", ""), &env);
    assert_eq!((out.status.code(), out.stdout), (Some(0), b"{}".to_vec()));
}

#[test]
fn full_cycle_blocks_once_then_allows_after_review() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("app.py", "def f():\n    return 1\n")]);
    t.turn_start(&repo, "turn-1");
    assert_eq!(t.stop(&repo, "turn-1"), "{}"); // nothing changed yet
    write(
        &repo,
        "app.py",
        "def f():\n    try:\n        return 1\n    except Exception:\n        pass\n",
    );
    let v = json(&t.stop(&repo, "turn-1"));
    assert_eq!(v["decision"], "block");
    let reason = v["reason"].as_str().unwrap();
    assert!(reason.contains("Change since this task began"), "{reason}");
    assert!(reason.contains("code-craft:review-own-diff"));
    assert!(!reason.contains("{facts}"));
    assert_eq!(
        t.stop_with(&repo, "turn-1", "\"stop_hook_active\": true", &[])
            .trim(),
        "{}"
    );
    let out = t.facts(&repo, &[], &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(t.stop(&repo, "turn-1"), "{}"); // reviewed after the change
    assert_eq!(t.errors_log(), "");
}

#[test]
fn facts_with_no_mark_does_not_count_as_review() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("app.py", "x = 1\n")]);
    t.turn_start(&repo, "t1");
    write(&repo, "app.py", "x = 2\n");
    t.facts_text(&repo);
    assert!(t.stop(&repo, "t1").contains("block"));
}

#[test]
fn docs_only_and_other_turns_are_allowed() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("README.md", "hi\n")]);
    t.turn_start(&repo, "t1");
    write(&repo, "README.md", "changed\n");
    write(&repo, "config.yaml", "a: 1\n");
    write(&repo, "CMakeLists.txt", "x\n");
    assert_eq!(t.stop(&repo, "t1"), "{}");
    write(&repo, "a.py", "x = 1\n");
    assert_eq!(t.stop(&repo, "t2"), "{}");
}

#[test]
fn missing_cwd_allows() {
    let t = Tmp::new();
    assert_eq!(t.stop(&t.join("does-not-exist"), "t1"), "{}");
}

#[test]
fn deleted_cwd_fails_open() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x\n")]);
    t.turn_start(&repo, "t1");
    fs::remove_dir_all(&repo).unwrap();
    assert_eq!(t.stop(&repo, "t1"), "{}");
    let out = t.hook(
        "turn-start",
        &event("UserPromptSubmit", &repo, "t2", ""),
        &[],
    );
    assert_eq!((out.status.code(), out.stdout), (Some(0), vec![]));
}

#[test]
fn non_git_workspace_blocks_with_listing_facts() {
    let t = Tmp::new();
    let root = t.join("plain");
    write(&root, "a.py", "a\n");
    t.turn_start(&root, "t1");
    write(&root, "b.py", "b\n");
    let v = json(&t.stop(&root, "t1"));
    assert_eq!(v["decision"], "block");
    assert!(
        v["reason"]
            .as_str()
            .unwrap()
            .contains("new files (1): b.py 1 lines"),
        "{}",
        v["reason"]
    );
}

#[test]
fn watchdog_answers_and_exits_when_the_handler_hangs() {
    let t = Tmp::new();
    // stdin never closes, so the handler blocks reading the event.
    let mut c = t.cmd(&["hook", "finish-check"]);
    c.env("CODE_CRAFT_TEST_DEADLINE", "0.5")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let mut child = c.spawn().unwrap();
    let _stdin = child.stdin.take();
    let out = child.wait_with_output().unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!((out.status.code(), out.stdout), (Some(0), b"{}".to_vec()));
    // The watchdog does not log: nothing it does may block.
    assert_eq!(t.errors_log(), "");
}

// ------------------------------------------------------- hooks.json commands

fn commands() -> Vec<(String, String)> {
    let cfg: serde_json::Value =
        serde_json::from_slice(&fs::read(plugin_dir().join("hooks/hooks.json")).unwrap()).unwrap();
    let mut out = Vec::new();
    for (name, groups) in cfg["hooks"].as_object().unwrap() {
        for g in groups.as_array().unwrap() {
            for h in g["hooks"].as_array().unwrap() {
                out.push((name.clone(), h["command"].as_str().unwrap().to_string()));
            }
        }
    }
    out
}

fn sh(
    t: &Tmp,
    command: &str,
    name: &str,
    plugin_root: &std::path::Path,
    path: Option<&str>,
) -> std::process::Output {
    let mut c = Command::new("/bin/sh");
    c.arg("-c")
        .arg(command)
        .env("PLUGIN_ROOT", plugin_root)
        .current_dir(&t.path);
    t.isolate(&mut c);
    if let Some(p) = path {
        c.env("PATH", p);
    }
    run_with_input(c, event(name, &t.path, "t1", "").as_bytes())
}

const MISSING: &str = "The Code Craft plugin is installed but its program is missing. Tell the user once: run scripts/build.sh in the Code Craft repository, then reinstall the plugin.";

#[test]
fn every_event_has_a_command() {
    let mut names: Vec<String> = commands().into_iter().map(|(n, _)| n).collect();
    names.sort();
    assert_eq!(
        names,
        ["SessionStart", "Stop", "SubagentStart", "UserPromptSubmit"]
    );
}

#[test]
fn commands_with_the_program_missing() {
    let t = Tmp::new();
    let empty = t.join("empty-plugin");
    fs::create_dir_all(&empty).unwrap();
    for (name, command) in commands() {
        for path in [None, Some("/nonexistent")] {
            let out = sh(&t, &command, &name, &empty, path);
            assert_eq!(out.status.code(), Some(0), "{name}");
            let stdout = String::from_utf8(out.stdout).unwrap();
            match name.as_str() {
                "SessionStart" | "SubagentStart" => {
                    let v = json(&stdout);
                    assert_eq!(v["hookSpecificOutput"]["hookEventName"], name.as_str());
                    assert_eq!(v["hookSpecificOutput"]["additionalContext"], MISSING);
                }
                "Stop" => assert_eq!(stdout.trim(), "{}"),
                _ => assert_eq!(stdout, ""),
            }
        }
    }
}

fn installed_plugin(t: &Tmp) -> std::path::PathBuf {
    let root = t.join("installed-plugin");
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::create_dir_all(root.join("context")).unwrap();
    for f in ["session-rules.md", "finish-check.md"] {
        fs::copy(
            plugin_dir().join("context").join(f),
            root.join("context").join(f),
        )
        .unwrap();
    }
    fs::copy(BIN, root.join("bin/code-craft")).unwrap();
    root
}

#[test]
fn commands_with_the_program_installed() {
    let t = Tmp::new();
    let root = installed_plugin(&t);
    for (name, command) in commands() {
        let out = sh(&t, &command, &name, &root, None);
        assert_eq!(out.status.code(), Some(0), "{name}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        match name.as_str() {
            "SessionStart" | "SubagentStart" => assert_eq!(
                json(&stdout)["hookSpecificOutput"]["additionalContext"],
                rules()
            ),
            "Stop" => assert_eq!(stdout, "{}"),
            _ => assert_eq!(stdout, ""),
        }
    }
    assert_eq!(t.errors_log(), "");
}

#[test]
fn stop_command_prints_empty_object_when_the_program_fails() {
    let t = Tmp::new();
    let root = t.join("broken-plugin");
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::write(root.join("bin/code-craft"), "#!/bin/sh\nexit 3\n").unwrap();
    fs::set_permissions(
        root.join("bin/code-craft"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    for (name, command) in commands() {
        let out = sh(&t, &command, &name, &root, None);
        assert_eq!(out.status.code(), Some(0), "{name}");
        if name == "Stop" {
            assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "{}");
        }
    }
}

#[test]
fn launcher_runs_the_program_or_says_it_is_missing() {
    let t = Tmp::new();
    let root = installed_plugin(&t);
    let scripts = root.join("skills/review-own-diff/scripts");
    fs::create_dir_all(&scripts).unwrap();
    let launcher = scripts.join("change-facts");
    fs::copy(
        plugin_dir().join("skills/review-own-diff/scripts/change-facts"),
        &launcher,
    )
    .unwrap();
    assert_eq!(
        fs::metadata(plugin_dir().join("skills/review-own-diff/scripts/change-facts"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    let repo = t.repo("r", &[("a.py", "a\n")]);
    write(&repo, "a.py", "a\nb\n");
    let out = t
        .isolate(Command::new(&launcher).args([repo.to_str().unwrap(), "--no-mark"]))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stdout).starts_with("Uncommitted changes relative to HEAD")
    );
    fs::remove_file(root.join("bin/code-craft")).unwrap();
    let out = t.isolate(&mut Command::new(&launcher)).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(err.lines().count(), 1);
    assert!(err.contains("program is missing"));
}

const SESSION_ID: &str = "01a28aa4-1341-71a0-b46d-e53578ef3aed";

fn ws_dir(t: &Tmp) -> std::path::PathBuf {
    fs::read_dir(t.state())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .unwrap()
}

fn age_file(path: &std::path::Path, secs: u64) {
    let f = fs::File::options().read(true).open(path).unwrap();
    f.set_modified(std::time::SystemTime::now() - Duration::from_secs(secs))
        .unwrap();
}

#[test]
fn a_fresh_slow_marker_skips_the_snapshot_and_drops_the_turn_record() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    t.turn_start(&repo, "t1");
    let ws = ws_dir(&t);
    let record = ws.join(format!("turn-{SESSION_ID}.json"));
    assert!(record.exists());
    write(&ws, "slow", "");
    write(&repo, "a.py", "x = 2\n");
    let started = Instant::now();
    t.turn_start(&repo, "t2");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(!record.exists());
    assert_eq!(t.stop(&repo, "t2"), "{}");
    assert_eq!(t.errors_log(), "");
}

#[test]
fn an_old_slow_marker_is_ignored() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    t.turn_start(&repo, "t1");
    let ws = ws_dir(&t);
    let record = ws.join(format!("turn-{SESSION_ID}.json"));
    fs::remove_file(&record).unwrap();
    write(&ws, "slow", "");
    age_file(&ws.join("slow"), 11 * 60);
    t.turn_start(&repo, "t2");
    let rec: serde_json::Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    assert_eq!(rec["turn_id"], "t2");
}

#[test]
fn a_git_timeout_leaves_the_marker_and_the_next_turn_does_not_wait() {
    let t = Tmp::new();
    let repo = t.repo("r", &[("a.py", "x = 1\n")]);
    // git reads `sub/.gitignore` while listing the work tree and blocks on the FIFO.
    fs::create_dir_all(repo.join("sub")).unwrap();
    let c = std::ffi::CString::new(repo.join("sub/.gitignore").to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let first = Instant::now();
    t.turn_start(&repo, "t1");
    let first = first.elapsed();
    let ws = ws_dir(&t);
    assert!(ws.join("slow").is_file());
    assert!(!ws.join(format!("turn-{SESSION_ID}.json")).exists());
    assert_eq!(t.errors_log().lines().count(), 1, "{}", t.errors_log());
    assert!(
        t.errors_log().contains("git status timeout"),
        "{}",
        t.errors_log()
    );
    let second = Instant::now();
    t.turn_start(&repo, "t2");
    let second = second.elapsed();
    eprintln!("first turn-start {first:?}, second turn-start {second:?}");
    assert!(first >= Duration::from_secs(7), "{first:?}");
    assert!(second < Duration::from_secs(2), "{second:?}");
    assert_eq!(t.errors_log().lines().count(), 1, "{}", t.errors_log());
    assert_eq!(t.stop(&repo, "t2"), "{}");
}
