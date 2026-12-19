// Owns the hook process contract and what each hook does: read the event JSON
// from stdin, print the answer, the on/off switches, and the fail-open wrapper
// (panics, errors and overruns end in the neutral answer and exit status 0;
// errors and panics also leave one line in errors.log, the watchdog does not).
// The hooks write only the private state directory; they read the review
// markers in the shared drop as untrusted data. The Stop decision steps are
// pure functions.
use crate::classify::{classify_text, Kind};
use crate::error::{Error, Res};
use crate::facts::{self, MAX_TEXT_BYTES};
use crate::render;
use crate::snapshot::{self, os, Snapshot, Store, Workspace, KIND_GIT};
use crate::state::{self, set_stage, ReviewRecord, TurnRecord};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::{BufRead, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const SWITCH_ALL: &str = "CODE_CRAFT";
pub const SWITCH_FINISH_CHECK: &str = "CODE_CRAFT_FINISH_CHECK";
pub const CONTEXT_EVENTS: &[&str] = &["SessionStart", "SubagentStart"];
/// Entries of the drop scanned for markers of nested or enclosing roots.
pub const MAX_OTHER_WORKSPACES: usize = 200;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hook {
    SessionStart,
    TurnStart,
    FinishCheck,
}

impl Hook {
    pub fn from_name(name: &str) -> Option<Hook> {
        match name {
            "session-start" => Some(Hook::SessionStart),
            "turn-start" => Some(Hook::TurnStart),
            "finish-check" => Some(Hook::FinishCheck),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Hook::SessionStart => "session_start",
            Hook::TurnStart => "turn_start",
            Hook::FinishCheck => "finish_check",
        }
    }

    /// Answer before Codex's own timeout (10, 15 and 30 seconds in hooks.json).
    pub fn deadline(self) -> Duration {
        let secs = std::env::var("CODE_CRAFT_TEST_DEADLINE")
            .ok()
            .and_then(|s| s.parse().ok());
        Duration::from_secs_f64(secs.unwrap_or(match self {
            Hook::SessionStart => 5.0,
            Hook::TurnStart => 12.0,
            Hook::FinishCheck => 25.0,
        }))
    }

    fn fallback(self) -> &'static str {
        match self {
            Hook::FinishCheck => "{}",
            _ => "",
        }
    }
}

// ---------------------------------------------------------------- failures

static LAST_PANIC: Mutex<String> = Mutex::new(String::new());
static LAST_PANIC_AT: Mutex<String> = Mutex::new(String::new());
static ANSWERED: AtomicBool = AtomicBool::new(false);

/// Keep panic messages instead of printing them. The message (which may hold
/// workspace text) goes only to stderr from `facts`; errors.log gets the
/// source location.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "panic".to_string()
        };
        let at = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        if let Ok(mut last) = LAST_PANIC.lock() {
            *last = format!("{msg} at {at}");
        }
        if let Ok(mut last) = LAST_PANIC_AT.lock() {
            *last = at;
        }
    }));
}

pub fn last_panic() -> String {
    LAST_PANIC.lock().map(|s| s.clone()).unwrap_or_default()
}

fn last_panic_at() -> String {
    LAST_PANIC_AT.lock().map(|s| s.clone()).unwrap_or_default()
}

/// A parser panicked on one file: the hook logs where in our code; `facts`
/// tells stderr which file.
pub fn note_panic_in(place: &'static str, path: &str) {
    if state::IN_HOOK.load(Ordering::SeqCst) {
        state::log_error("hook", place, &format!("panic at {}", last_panic_at()));
    } else {
        eprintln!(
            "code-craft: {place}: panic while analysing {path}: {}",
            last_panic()
        );
    }
}

fn answer(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

/// Print once: whoever comes first (handler or watchdog) answers.
fn claim() -> bool {
    !ANSWERED.swap(true, Ordering::SeqCst)
}

/// At the deadline: print the neutral answer, kill the running git child's
/// process group and exit. It does not log: nothing it does can block.
fn start_watchdog(hook: Hook) {
    let deadline = hook.deadline();
    std::thread::spawn(move || {
        std::thread::sleep(deadline);
        if claim() {
            answer(hook.fallback());
            crate::proc::kill_current_child();
            std::process::exit(0);
        }
    });
}

pub fn switched_off(name: &str) -> bool {
    std::env::var(name).map_or(false, |v| v.trim().eq_ignore_ascii_case("off"))
}

/// Run a hook; always exits 0.
pub fn run(hook: Hook) -> i32 {
    state::IN_HOOK.store(true, Ordering::SeqCst);
    start_watchdog(hook);
    let result = catch_unwind(AssertUnwindSafe(|| -> Res<Option<String>> {
        set_stage("input");
        let mut input = Vec::new();
        std::io::stdin().read_to_end(&mut input)?;
        let event: Value = serde_json::from_slice(&input)?;
        if !event.is_object() {
            return Err(Error::with_kind(
                "not an object",
                "hook input is not a JSON object",
            ));
        }
        let off = switched_off(SWITCH_ALL);
        match hook {
            Hook::SessionStart if off => Ok(None),
            Hook::SessionStart => session_start(&event),
            Hook::TurnStart => turn_start(&event, off).map(|_| None),
            Hook::FinishCheck if off => Ok(None),
            Hook::FinishCheck => finish_check(&event).map(|v| Some(v.to_string())),
        }
    }));
    let output = match result {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            state::log_error(hook.label(), state::stage(), &e.kind);
            None
        }
        Err(_) => {
            state::log_error(
                hook.label(),
                state::stage(),
                &format!("panic at {}", last_panic_at()),
            );
            None
        }
    };
    if claim() {
        answer(output.as_deref().unwrap_or(hook.fallback()));
        0
    } else {
        // The watchdog answered and is exiting.
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

// -------------------------------------------------------------- the hooks

pub fn plugin_root() -> Res<PathBuf> {
    if let Some(root) = std::env::var_os("PLUGIN_ROOT").filter(|r| !r.is_empty()) {
        return Ok(PathBuf::from(root));
    }
    let exe = std::env::current_exe()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    exe.parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| Error::new("cannot locate the plugin directory"))
}

fn read_context(name: &str) -> Res<String> {
    let path = plugin_root()?.join("context").join(name);
    std::fs::read_to_string(&path).map_err(|e| {
        Error::with_kind(
            format!("context file {:?}", e.kind()),
            format!("{}: {e}", path.display()),
        )
    })
}

fn str_field<'a>(event: &'a Value, key: &str) -> Option<&'a str> {
    event
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn event_cwd(event: &Value) -> Res<PathBuf> {
    match str_field(event, "cwd") {
        Some(cwd) => Ok(PathBuf::from(cwd)),
        None => Ok(std::env::current_dir()?),
    }
}

/// Most of a transcript that `transcript_has_rules` reads.
const MAX_TRANSCRIPT_BYTES: u64 = 256 * 1024 * 1024;

/// Whether the subagent's own transcript (JSON Lines, an inherited
/// conversation already in it) holds a developer message that starts with the
/// rules' heading. Any failure to open or read means no.
fn transcript_has_rules(event: &Value, rules: &str) -> bool {
    let heading = rules.lines().next().unwrap_or("").trim();
    let Some(path) = str_field(event, "transcript_path")
        .map(Path::new)
        .filter(|p| p.is_absolute())
    else {
        return false;
    };
    if heading.is_empty() {
        return false;
    }
    let Some(file) = crate::safefs::open_regular(path) else {
        return false;
    };
    let quoted = serde_json::to_string(heading).unwrap_or_default();
    let needle = quoted.trim_matches('"').as_bytes();
    if needle.is_empty() {
        return false;
    }
    let mut reader = std::io::BufReader::new(file.take(MAX_TRANSCRIPT_BYTES));
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return false,
            Ok(_) => {}
        }
        let mentions = line
            .windows(needle.len())
            .any(|w| w[0] == needle[0] && w == needle);
        if mentions && is_rules_record(&line, heading) {
            return true;
        }
    }
}

/// A `response_item` developer message with a text starting with `heading`.
fn is_rules_record(line: &[u8], heading: &str) -> bool {
    let Ok(record) = serde_json::from_slice::<Value>(line) else {
        return false;
    };
    let payload = &record["payload"];
    record["type"] == "response_item"
        && payload["type"] == "message"
        && payload["role"] == "developer"
        && payload["content"].as_array().map_or(false, |items| {
            items.iter().any(|item| {
                item["text"]
                    .as_str()
                    .map_or(false, |t| t.trim_start().starts_with(heading))
            })
        })
}

/// The rules as context; for a subagent whose inherited conversation already
/// holds them, nothing.
pub fn session_start(event: &Value) -> Res<Option<String>> {
    set_stage("context");
    let name = str_field(event, "hook_event_name")
        .filter(|n| CONTEXT_EVENTS.contains(n))
        .unwrap_or("SessionStart");
    let rules = read_context("session-rules.md")?;
    if name == "SubagentStart" && transcript_has_rules(event, &rules) {
        return Ok(None);
    }
    Ok(Some(
        json!({"hookSpecificOutput": {"hookEventName": name, "additionalContext": rules}})
            .to_string(),
    ))
}

/// The private state directory and this workspace's directory in it; None
/// when the workspace overlaps the state directory (the hooks then do nothing).
fn private_dirs(
    ws: &Workspace,
    create: bool,
) -> Res<Option<(crate::safefs::Dir, crate::safefs::Dir)>> {
    set_stage("state");
    let state_dir = state::open_state(create)?;
    if state::overlaps(&ws.root, &state_dir.path) {
        return Ok(None);
    }
    let key = state::workspace_key(&ws.root);
    let ws_dir = if create {
        state_dir.sub_create(&key)?
    } else {
        state_dir.sub(&key)?
    };
    Ok(Some((state_dir, ws_dir)))
}

/// A snapshot that failed because git timed out leaves the `slow` marker, so
/// `turn_start` does not wait for git again at once. The error goes on.
fn note_slow(ws_dir: &crate::safefs::Dir, err: Error) -> Error {
    if err.is_timeout() {
        let _ = ws_dir.touch(state::SLOW_MARK);
    }
    err
}

pub fn turn_start(event: &Value, off: bool) -> Res<()> {
    let session = state::session_key(str_field(event, "session_id"));
    set_stage("workspace");
    let ws = snapshot::resolve(&event_cwd(event)?)?;
    let Some((state_dir, ws_dir)) = private_dirs(&ws, true)? else {
        return Ok(());
    };
    if state::state_path().1 {
        state::log_error(
            Hook::TurnStart.label(),
            "state",
            "relative CODE_CRAFT_STATE_DIR ignored",
        );
    }
    if off {
        ws_dir.remove(&state::turn_name(&session));
        return Ok(());
    }
    let turn_id = str_field(event, "turn_id").ok_or_else(|| {
        Error::with_kind(
            "no turn_id in event",
            "UserPromptSubmit event without turn_id",
        )
    })?;
    set_stage("prune");
    state::prune_stale(&state_dir);
    state::prune_store(&ws_dir);
    let time = state::now();
    if ws_dir
        .age(state::SLOW_MARK)
        .map_or(false, |a| a < state::SLOW_BACKOFF)
    {
        ws_dir.remove(&state::turn_name(&session));
        return Ok(());
    }
    set_stage("snapshot");
    let store = Store::private(&ws_dir, ws.repo.as_ref())?;
    let snap = snapshot::take(&ws, &store).map_err(|e| note_slow(&ws_dir, e))?;
    let record = TurnRecord {
        turn_id: turn_id.into(),
        session_id: str_field(event, "session_id").map(String::from),
        session: session.clone(),
        time,
        root: ws.root.to_string_lossy().into_owned(),
        snapshot: snap,
    };
    set_stage("record");
    state::save(&ws_dir, &state::turn_name(&session), &record)
}

// ------------------------------------------------- Stop decision (pure steps)
// Each step returns why the turn may end, or None to go on to the next step.

pub fn check_switches(
    stop_hook_active: bool,
    all_off: bool,
    finish_off: bool,
) -> Option<&'static str> {
    if stop_hook_active {
        return Some("already continued once by this check");
    }
    if all_off || finish_off {
        return Some("switched off");
    }
    None
}

pub fn check_turn_record(turn: Option<&TurnRecord>, turn_id: Option<&str>) -> Option<&'static str> {
    let Some(turn) = turn else {
        return Some("no turn record");
    };
    if turn_id != Some(turn.turn_id.as_str()) {
        return Some("turn record belongs to another turn");
    }
    if turn.snapshot.too_large {
        return Some("workspace too large to track at turn start");
    }
    None
}

fn contains(outer: &str, inner: &str) -> bool {
    Path::new(inner).starts_with(Path::new(outer))
}

/// The review ran after the change began: this workspace's marker for this
/// session and turn, taken from a state other than the turn's start; or a
/// marker of this session in a nested or enclosing root, written after the
/// turn began. A marker without a session never counts for another root.
pub fn review_done(turn: &TurnRecord, own: Option<&ReviewRecord>, others: &[ReviewRecord]) -> bool {
    let start = turn.snapshot.state_id();
    let own_done = own.map_or(false, |m| {
        m.turn_id.as_deref() == Some(turn.turn_id.as_str())
            && m.tree.as_deref().map_or(false, |t| t != start)
    });
    own_done
        || others.iter().any(|m| {
            m.session.as_deref() == Some(turn.session.as_str())
                && m.time >= turn.time
                && m.root != turn.root
                && (contains(&turn.root, &m.root) || contains(&m.root, &turn.root))
        })
}

/// `changed`: kinds of the changed paths (nested repositories left out).
pub fn check_change(
    turn: &TurnRecord,
    current: &Snapshot,
    unchanged: bool,
    changed: &BTreeSet<Kind>,
    reviewed: bool,
) -> Option<&'static str> {
    if current.too_large {
        return Some("workspace too large to track now");
    }
    if current.kind != turn.snapshot.kind {
        return Some("workspace kind changed during the turn");
    }
    if unchanged {
        return Some("nothing changed this turn");
    }
    if !changed.contains(&Kind::Source) && !changed.contains(&Kind::Test) {
        return Some("no source or test files changed");
    }
    if reviewed {
        return Some("the change was reviewed with the facts command");
    }
    None
}

fn kind_of_changed(root: &Path, raw: &[u8]) -> Kind {
    let path = snapshot::lossy(raw);
    let full = root.join(os(raw));
    let text = crate::safefs::read_file(&full, MAX_TEXT_BYTES);
    classify_text(&path, text.as_deref())
}

pub fn finish_check(event: &Value) -> Res<Value> {
    let started = Instant::now();
    let active = event
        .get("stop_hook_active")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if check_switches(
        active,
        switched_off(SWITCH_ALL),
        switched_off(SWITCH_FINISH_CHECK),
    )
    .is_some()
    {
        return Ok(json!({}));
    }
    set_stage("workspace");
    let ws: Workspace = snapshot::resolve(&event_cwd(event)?)?;
    // No private state, or none for this workspace: no turn record.
    let Ok(Some((_, ws_dir))) = private_dirs(&ws, false) else {
        return Ok(json!({}));
    };
    let session = state::session_key(str_field(event, "session_id"));
    set_stage("record");
    let turn: Option<TurnRecord> = state::load(
        &ws_dir,
        &state::turn_name(&session),
        state::MAX_RECORD_BYTES,
    );
    if check_turn_record(turn.as_ref(), str_field(event, "turn_id")).is_some() {
        return Ok(json!({}));
    }
    let turn = turn.unwrap();
    set_stage("snapshot");
    let store = Store::private(&ws_dir, ws.repo.as_ref())?;
    let current = snapshot::take(&ws, &store).map_err(|e| note_slow(&ws_dir, e))?;
    set_stage("base");
    let mut unchanged = false;
    let mut kinds = BTreeSet::new();
    let mut baseline = None;
    if !current.too_large && current.kind == turn.snapshot.kind {
        if current.kind == KIND_GIT {
            let Some(base) = snapshot::turn_base(&ws, &store, &turn.snapshot, turn.time, &current)
            else {
                return Ok(json!({})); // the base tree is gone: as without a turn record
            };
            unchanged = current.tree.as_deref() == Some(base.tree.as_str())
                && current.tokens == base.tokens;
            if !unchanged {
                let (paths, _nested) = snapshot::changed_paths_git(&ws, &store, &base, &current)?;
                kinds = paths.iter().map(|p| kind_of_changed(&ws.root, p)).collect();
            }
            baseline = Some(facts::Baseline::Git(base));
        } else {
            unchanged = current.entries == turn.snapshot.entries;
            for key in turn.snapshot.entries.keys().chain(current.entries.keys()) {
                if turn.snapshot.entries.get(key) != current.entries.get(key) {
                    let raw = current
                        .raw
                        .get(key)
                        .cloned()
                        .unwrap_or_else(|| key.as_bytes().to_vec());
                    kinds.insert(kind_of_changed(&ws.root, &raw));
                }
            }
            baseline = Some(facts::Baseline::Dir(turn.snapshot.entries.clone()));
        }
    }
    set_stage("markers");
    let drop = state::open_drop();
    let own = drop
        .as_ref()
        .and_then(|d| state::read_marker(d, &ws.root, &session));
    let others = drop
        .as_ref()
        .map(|d| state::other_markers(d, &ws.root, &session, MAX_OTHER_WORKSPACES))
        .unwrap_or_default();
    let reviewed = review_done(&turn, own.as_ref(), &others);
    if check_change(&turn, &current, unchanged, &kinds, reviewed).is_some() {
        return Ok(json!({}));
    }
    set_stage("facts");
    let header = facts::HEADER_TURN;
    let facts = facts::gather(
        &ws,
        &store,
        header,
        Some(turn.turn_id.clone()),
        baseline.as_ref().unwrap(),
        &current,
        started,
    )?;
    set_stage("context");
    let template = read_context("finish-check.md")?;
    Ok(json!({"decision": "block", "reason": template.replace("{facts}", &render::text(&facts))}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(tree: &str) -> Snapshot {
        Snapshot {
            kind: KIND_GIT.into(),
            tree: Some(tree.into()),
            ..Default::default()
        }
    }

    fn turn() -> TurnRecord {
        TurnRecord {
            turn_id: "t1".into(),
            session_id: None,
            session: "s".into(),
            time: 100.0,
            root: "/w/repo".into(),
            snapshot: snap("T0"),
        }
    }

    fn marker(turn_id: &str, tree: &str, root: &str, time: f64) -> ReviewRecord {
        ReviewRecord {
            time,
            turn_id: Some(turn_id.into()),
            session: Some("s".into()),
            root: root.into(),
            tree: Some(tree.into()),
            via: "newest".into(),
        }
    }

    #[test]
    fn continuation_or_switch_allows() {
        assert!(check_switches(true, false, false).is_some());
        assert!(check_switches(false, true, false).is_some());
        assert!(check_switches(false, false, true).is_some());
        assert!(check_switches(false, false, false).is_none());
    }

    #[test]
    fn missing_foreign_or_untrackable_record_allows() {
        let t = turn();
        assert!(check_turn_record(None, Some("t1")).is_some());
        assert!(check_turn_record(Some(&t), Some("t2")).is_some());
        assert!(check_turn_record(Some(&t), None).is_some());
        let mut big = turn();
        big.snapshot.too_large = true;
        assert!(check_turn_record(Some(&big), Some("t1")).is_some());
        assert!(check_turn_record(Some(&t), Some("t1")).is_none());
        let large_now = Snapshot::too_large(KIND_GIT, "x");
        assert!(check_change(
            &t,
            &large_now,
            false,
            &BTreeSet::from([Kind::Source]),
            false
        )
        .is_some());
    }

    #[test]
    fn nothing_changed_or_only_docs_allows() {
        let t = turn();
        assert_eq!(
            check_change(&t, &snap("T0"), true, &BTreeSet::new(), false),
            Some("nothing changed this turn")
        );
        assert_eq!(
            check_change(
                &t,
                &snap("T1"),
                false,
                &BTreeSet::from([Kind::Docs, Kind::Other]),
                false
            ),
            Some("no source or test files changed")
        );
        assert!(check_change(
            &t,
            &snap("T1"),
            false,
            &BTreeSet::from([Kind::Docs, Kind::Test]),
            false
        )
        .is_none());
    }

    #[test]
    fn review_after_change_allows_and_other_markers_do_not() {
        let t = turn();
        assert!(review_done(
            &t,
            Some(&marker("t1", "T1", "/w/repo", 150.0)),
            &[]
        ));
        assert!(!review_done(
            &t,
            Some(&marker("t1", "T0", "/w/repo", 150.0)),
            &[]
        ));
        assert!(!review_done(
            &t,
            Some(&marker("t0", "T1", "/w/repo", 150.0)),
            &[]
        ));
        assert!(!review_done(&t, None, &[]));
    }

    #[test]
    fn marker_of_nested_or_enclosing_root_counts_when_after_turn_start() {
        let t = turn();
        assert!(review_done(
            &t,
            None,
            &[marker("x", "S", "/w/repo/sub", 150.0)]
        ));
        assert!(review_done(&t, None, &[marker("x", "S", "/w", 150.0)]));
        assert!(!review_done(
            &t,
            None,
            &[marker("x", "S", "/w/repo/sub", 50.0)]
        ));
        assert!(!review_done(
            &t,
            None,
            &[marker("x", "S", "/w/repo2", 150.0)]
        ));
        assert!(!review_done(
            &t,
            None,
            &[marker("x", "S", "/elsewhere", 150.0)]
        ));
    }

    #[test]
    fn marker_of_another_root_counts_only_for_the_same_session() {
        let t = turn();
        let mut other = marker("x", "S", "/w", 150.0);
        other.session = Some("someone-else".into());
        assert!(!review_done(&t, None, &[other.clone()]));
        other.session = None;
        assert!(!review_done(&t, None, &[other]));
        let mut own = marker("t1", "T1", "/w/repo", 150.0);
        own.tree = None;
        assert!(!review_done(&t, Some(&own), &[]));
    }
}
