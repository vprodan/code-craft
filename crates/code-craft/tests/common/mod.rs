// Shared helpers for the integration tests: temporary directories, git
// repositories isolated from the user's configuration, running the program
// with a private state directory, and listings that prove nothing changed.
#![allow(dead_code)]
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

pub const BIN: &str = env!("CARGO_BIN_EXE_code-craft");

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

pub fn plugin_dir() -> PathBuf {
    repo_root().join("plugins/code-craft")
}

static COUNTER: AtomicUsize = AtomicUsize::new(0);

pub struct Tmp {
    pub path: PathBuf,
}

impl Tmp {
    pub fn new() -> Tmp {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("code-craft-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Tmp {
            path: path.canonicalize().unwrap(),
        }
    }

    pub fn state(&self) -> PathBuf {
        self.path.join("state")
    }

    /// The shared drop where `facts` leaves its markers.
    pub fn drop_dir(&self) -> PathBuf {
        self.path.join("drop")
    }

    pub fn join(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }

    pub fn errors_log(&self) -> String {
        fs::read_to_string(self.state().join("errors.log")).unwrap_or_default()
    }

    /// Point a spawned program at this test's state and drop directories,
    /// away from the user's git configuration and from any Codex session.
    pub fn isolate<'a>(&self, c: &'a mut Command) -> &'a mut Command {
        c.env("CODE_CRAFT_STATE_DIR", self.state())
            .env("CODE_CRAFT_DROP_DIR", self.drop_dir())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("CODE_CRAFT")
            .env_remove("CODE_CRAFT_FINISH_CHECK")
            .env_remove("CODEX_THREAD_ID")
            .env_remove("CODEX_SESSION_ID")
    }

    /// Run the program with this test's state directory.
    pub fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(BIN);
        c.args(args)
            .env("PLUGIN_ROOT", plugin_dir())
            .current_dir(&self.path);
        self.isolate(&mut c);
        c
    }

    /// Turn records and review markers of this test's directories found in
    /// the real state and drop locations: there must be none.
    pub fn leaked(&self) -> Vec<PathBuf> {
        let uid = unsafe { libc::getuid() };
        let mut places = vec![PathBuf::from(format!("/tmp/code-craft-{uid}"))];
        if let Some(home) = std::env::var_os("HOME") {
            places.push(PathBuf::from(home).join(".cache/code-craft"));
        }
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
            places.push(PathBuf::from(xdg).join("code-craft"));
        }
        self.leaked_in(&places)
    }

    pub fn leaked_in(&self, places: &[PathBuf]) -> Vec<PathBuf> {
        let needle = self.path.to_string_lossy().into_owned();
        let mut out = Vec::new();
        for place in places {
            let Ok(dirs) = fs::read_dir(&place) else {
                continue;
            };
            for ws in dirs
                .flatten()
                .filter(|e| e.file_type().map_or(false, |t| t.is_dir()))
            {
                let Ok(files) = fs::read_dir(ws.path()) else {
                    continue;
                };
                for f in files.flatten() {
                    let name = f.file_name().to_string_lossy().into_owned();
                    let is_record = (name.starts_with("turn-") || name.starts_with("review-"))
                        && name.ends_with(".json");
                    if is_record && f.file_type().map_or(false, |t| t.is_file()) {
                        if fs::read_to_string(f.path()).map_or(false, |t| t.contains(&needle)) {
                            out.push(f.path());
                        }
                    }
                }
            }
        }
        out
    }

    pub fn hook(&self, name: &str, event: &str, env: &[(&str, &str)]) -> Output {
        let mut c = self.cmd(&["hook", name]);
        for (k, v) in env {
            c.env(k, v);
        }
        run_with_input(c, event.as_bytes())
    }

    pub fn turn_start(&self, cwd: &Path, turn: &str) {
        let out = self.hook("turn-start", &event("UserPromptSubmit", cwd, turn, ""), &[]);
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(out.stdout, b"");
    }

    /// The Stop hook's answer as JSON text.
    pub fn stop(&self, cwd: &Path, turn: &str) -> String {
        self.stop_with(cwd, turn, "", &[])
    }

    pub fn stop_with(&self, cwd: &Path, turn: &str, extra: &str, env: &[(&str, &str)]) -> String {
        let out = self.hook("finish-check", &event("Stop", cwd, turn, extra), env);
        assert_eq!(out.status.code(), Some(0));
        String::from_utf8(out.stdout).unwrap()
    }

    pub fn facts(&self, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut all = vec!["facts"];
        all.extend_from_slice(args);
        let mut c = self.cmd(&all);
        c.current_dir(cwd);
        for (k, v) in env {
            c.env(k, v);
        }
        c.output().unwrap()
    }

    pub fn facts_text(&self, cwd: &Path) -> String {
        let out = self.facts(cwd, &["--no-mark"], &[]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    pub fn repo(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = self.join(name);
        fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        for (rel, text) in files {
            write(&root, rel, text);
        }
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "initial"]);
        root
    }
}

impl Drop for Tmp {
    /// Removes the directory, and fails the test when it left a record or
    /// marker in the real state or drop location.
    fn drop(&mut self) {
        let leaked = self.leaked();
        let _ = fs::remove_dir_all(&self.path);
        if !std::thread::panicking() {
            assert!(
                leaked.is_empty(),
                "the test wrote outside its directories: {leaked:?}"
            );
        }
    }
}

pub fn run_with_input(mut c: Command, input: &[u8]) -> Output {
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    // A hook with no installed program can exit before reading the event.
    if let Err(err) = child.stdin.take().unwrap().write_all(input) {
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe, "{err}");
    }
    child.wait_with_output().unwrap()
}

pub fn event(name: &str, cwd: &Path, turn: &str, extra: &str) -> String {
    let mut fields = vec![
        format!("\"session_id\": \"01a28aa4-1341-71a0-b46d-e53578ef3aed\""),
        format!("\"transcript_path\": \"/Users/u/.codex/sessions/rollout.jsonl\""),
        format!(
            "\"cwd\": {}",
            serde_json::to_string(&cwd.to_string_lossy()).unwrap()
        ),
        format!("\"hook_event_name\": \"{name}\""),
        format!("\"model\": \"gpt-6.2-sol\""),
    ];
    match name {
        "SessionStart" => fields.push("\"source\": \"startup\"".into()),
        "UserPromptSubmit" => fields.push(format!("\"turn_id\": \"{turn}\", \"prompt\": \"Fix it\"")),
        "Stop" => fields.push(format!("\"turn_id\": \"{turn}\", \"stop_hook_active\": false, \"last_assistant_message\": \"Done.\"")),
        "SubagentStart" => fields.push(format!("\"turn_id\": \"{turn}\", \"agent_id\": \"a1\"")),
        _ => {}
    }
    if !extra.is_empty() {
        fields.push(extra.to_string());
    }
    format!("{{{}}}", fields.join(", "))
}

pub fn git(root: &Path, args: &[&str]) -> String {
    let out = git_cmd(root, args).output().unwrap();
    assert!(
        out.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn git_cmd(root: &Path, args: &[&str]) -> Command {
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(root)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "protocol.file.allow=always",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    c
}

pub fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

/// Recursive listing: path -> (kind, size, mtime ns, ctime ns, inode, content hash).
pub fn listing(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(dir: &Path, base: &Path, out: &mut BTreeMap<PathBuf, String>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(m) = fs::symlink_metadata(&p) else {
                out.insert(
                    p.strip_prefix(base).unwrap().to_path_buf(),
                    "vanished while listing".into(),
                );
                continue;
            };
            let content = if m.is_file() {
                let data = fs::read(&p).unwrap_or_default();
                let mut h: u64 = 0xcbf29ce484222325;
                for b in data {
                    h = (h ^ b as u64).wrapping_mul(0x100000001b3);
                }
                format!("{h:x}")
            } else {
                String::new()
            };
            out.insert(
                p.strip_prefix(base).unwrap().to_path_buf(),
                format!(
                    "{:o} {} {}.{} {}.{} {} {content}",
                    m.mode(),
                    m.len(),
                    m.mtime(),
                    m.mtime_nsec(),
                    m.ctime(),
                    m.ctime_nsec(),
                    m.ino()
                ),
            );
            if m.is_dir() {
                walk(&p, base, out);
            }
        }
        // The directory itself.
        if let Ok(m) = fs::symlink_metadata(dir) {
            out.insert(
                dir.strip_prefix(base).unwrap().join("."),
                format!("{:o} {}.{}", m.mode(), m.mtime(), m.mtime_nsec()),
            );
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

pub fn assert_same(
    before: &BTreeMap<PathBuf, String>,
    after: &BTreeMap<PathBuf, String>,
    what: &str,
) {
    assert_same_except(before, after, what, |_, _, _| false)
}

/// Like assert_same, but `allowed(path, before, after)` may excuse a difference.
pub fn assert_same_except(
    before: &BTreeMap<PathBuf, String>,
    after: &BTreeMap<PathBuf, String>,
    what: &str,
    allowed: impl Fn(&Path, Option<&String>, Option<&String>) -> bool,
) {
    let differs = before
        .keys()
        .chain(after.keys())
        .any(|k| before.get(k) != after.get(k) && !allowed(k, before.get(k), after.get(k)));
    if differs {
        let mut diffs = Vec::new();
        for k in before.keys().chain(after.keys()) {
            if before.get(k) != after.get(k) {
                diffs.push(format!(
                    "{}: {:?} -> {:?}",
                    k.display(),
                    before.get(k),
                    after.get(k)
                ));
            }
        }
        diffs.dedup();
        panic!("{what} changed:\n{}", diffs.join("\n"));
    }
}

/// The JSON object printed by a hook.
pub fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("not JSON ({e}): {text:?}"))
}
