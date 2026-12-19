// Owns where the program keeps what it knows, and who may write there.
//
// Private state (`$CODE_CRAFT_STATE_DIR`, else `$XDG_CACHE_HOME/code-craft`,
// else `~/.cache/code-craft`): written only by the hooks, which run
// unsandboxed; outside what the agent's sandbox can write. It holds, per
// workspace `<key>/`, the turn records `turn-<sid>.json`, the snapshot store
// `git/objects` and time markers, and `errors.log` at the top.
//
// Shared drop (`$CODE_CRAFT_DROP_DIR`, else `/tmp/code-craft-<uid>`): written
// only by `facts` (which may run in the sandbox), `<key>/review-<sid>.json`.
// The hooks only read it, as untrusted data.
use crate::error::{Error, Res};
use crate::safefs::{self, Dir};
use crate::snapshot::Snapshot;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const ENV_STATE_DIR: &str = "CODE_CRAFT_STATE_DIR";
pub const ENV_DROP_DIR: &str = "CODE_CRAFT_DROP_DIR";
pub const SENTINEL: &str = ".code-craft-state";
pub const ERRORS_FILE: &str = "errors.log";
const MAX_ERRORS_LOG_BYTES: u64 = 256 * 1024;
const MAX_LOG_LINE_CHARS: usize = 200;
/// Turn records are read up to this size.
pub const MAX_RECORD_BYTES: u64 = 1024 * 1024;
/// Review markers in the drop are read up to this size.
pub const MAX_MARKER_BYTES: u64 = 4096;
/// The snapshot store of a workspace is deleted past this size.
pub const MAX_STORE_BYTES: u64 = 256 * 1024 * 1024;
const STORE_CHECK_EVERY: Duration = Duration::from_secs(600);
const STALE_CHECK_EVERY: Duration = Duration::from_secs(24 * 3600);
/// Session records and workspace directories untouched this long are removed.
pub const STALE_AFTER: Duration = Duration::from_secs(14 * 24 * 3600);
/// A `tmp-` directory of a workspace (left by a killed `facts`) is removed past this age.
const TEMP_STORE_AFTER: Duration = Duration::from_secs(3600);
const STORE_CHECKED_MARK: &str = "store-checked";
/// Touched when git timed out taking a snapshot; `turn-start` then skips snapshots for a while.
pub const SLOW_MARK: &str = "slow";
/// How long a `slow` marker keeps `turn-start` from running git.
pub const SLOW_BACKOFF: Duration = Duration::from_secs(600);
const PRUNED_MARK: &str = "pruned";
const SESSION_ID_MAX: usize = 80;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TurnRecord {
    pub turn_id: String,
    pub session_id: Option<String>,
    /// File-name form of the session id.
    pub session: String,
    /// Seconds since the epoch when the user's prompt arrived.
    pub time: f64,
    pub root: String,
    pub snapshot: Snapshot,
}

/// What `facts` leaves in the drop. Data to compare, nothing more.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ReviewRecord {
    pub time: f64,
    pub turn_id: Option<String>,
    /// File-name form of the session id; None when `facts` knew no session.
    pub session: Option<String>,
    pub root: String,
    /// The workspace state when `facts` ran (snapshot tree plus tokens, or listing).
    pub tree: Option<String>,
    /// How `facts` chose its turn record: "thread_id", "newest" or "none".
    pub via: String,
}

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ------------------------------------------------------------ locations

/// Where the private state lives, and whether a relative CODE_CRAFT_STATE_DIR was ignored.
pub fn state_path() -> (Option<PathBuf>, bool) {
    let mut ignored = false;
    if let Some(v) = std::env::var_os(ENV_STATE_DIR).filter(|v| !v.is_empty()) {
        let p = PathBuf::from(v);
        if p.is_absolute() {
            return (Some(p), false);
        }
        ignored = true;
    }
    if let Some(v) = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return (Some(v.join("code-craft")), ignored);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    (home.map(|h| h.join(".cache").join("code-craft")), ignored)
}

pub fn drop_path() -> PathBuf {
    std::env::var_os(ENV_DROP_DIR)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/code-craft-{}", safefs::uid())))
}

/// Open the private state directory. With `create`, make it (mode 0700, with
/// the sentinel) when missing, and adopt an existing empty directory. A
/// directory is used only when it is a real directory of this user with the
/// sentinel; it is never chmodded.
pub fn open_state(create: bool) -> Res<Dir> {
    let (path, _) = state_path();
    let path = path
        .ok_or_else(|| Error::with_kind("no state location", "no HOME for the state directory"))?;
    open_state_at(&path, create)
}

pub fn open_state_at(path: &Path, create: bool) -> Res<Dir> {
    let dir = if create {
        if let Some(parent) = path.parent() {
            if std::fs::symlink_metadata(parent).is_err() {
                std::fs::create_dir_all(parent)?;
            }
        }
        Dir::create(path)?
    } else {
        Dir::open(path)?
    };
    if dir.exists(SENTINEL) {
        return Ok(dir);
    }
    if create && dir.names().is_empty() {
        dir.write(SENTINEL, b"code-craft state directory\n")?;
        return Ok(dir);
    }
    Err(Error::with_kind(
        "state directory without sentinel",
        format!("{} is not a code-craft state directory", path.display()),
    ))
}

/// The canonical path of a directory, for comparing with workspace roots.
pub fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The workspace root is the state directory, inside it, or contains it.
pub fn overlaps(root: &Path, state: &Path) -> bool {
    let state = canonical(state);
    root.starts_with(&state) || state.starts_with(root)
}

pub fn workspace_key(root: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    sha256_hex(root.as_os_str().as_bytes())[..16].to_string()
}

fn is_workspace_name(name: &str) -> bool {
    name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// File-name form of a session id: as is when it is plain, else a hash.
pub fn session_key(session_id: Option<&str>) -> String {
    let id = session_id.unwrap_or("");
    let plain = !id.is_empty()
        && id.len() <= SESSION_ID_MAX
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-');
    if plain {
        id.to_string()
    } else {
        sha256_hex(id.as_bytes())[..16].to_string()
    }
}

pub fn turn_name(session: &str) -> String {
    format!("turn-{session}.json")
}

pub fn review_name(session: &str) -> String {
    format!("review-{session}.json")
}

// ------------------------------------------------------------ records

pub fn load<T: DeserializeOwned>(dir: &Dir, name: &str, max: u64) -> Option<T> {
    serde_json::from_slice(&dir.read(name, max)?).ok()
}

pub fn save<T: Serialize>(dir: &Dir, name: &str, value: &T) -> Res<()> {
    dir.write(name, &serde_json::to_vec(value)?)
}

/// The newest turn record of a workspace (by its `time`).
pub fn newest_turn(ws: &Dir) -> Option<TurnRecord> {
    let mut best: Option<TurnRecord> = None;
    for name in ws.names() {
        if !(name.starts_with("turn-") && name.ends_with(".json")) {
            continue;
        }
        if let Some(rec) = load::<TurnRecord>(ws, &name, MAX_RECORD_BYTES) {
            if best.as_ref().map_or(true, |b| rec.time > b.time) {
                best = Some(rec);
            }
        }
    }
    best
}

// ------------------------------------------------------------ the drop

/// `facts`: write its marker, walking to it one checked directory at a time.
pub fn write_marker(root: &Path, marker: &ReviewRecord) -> Res<()> {
    let drop = Dir::create(&drop_path())?;
    let ws = drop.sub_create(&workspace_key(root))?;
    save(
        &ws,
        &review_name(marker.session.as_deref().unwrap_or("none")),
        marker,
    )
}

/// Hooks: open the drop for reading; never create anything there.
pub fn open_drop() -> Option<Dir> {
    Dir::open(&drop_path()).ok()
}

pub fn read_marker(drop: &Dir, root: &Path, session: &str) -> Option<ReviewRecord> {
    let ws = drop.sub(&workspace_key(root)).ok()?;
    load(&ws, &review_name(session), MAX_MARKER_BYTES)
}

/// This session's markers in other workspace directories (at most `limit` entries scanned).
pub fn other_markers(drop: &Dir, root: &Path, session: &str, limit: usize) -> Vec<ReviewRecord> {
    let own = workspace_key(root);
    let mut out = Vec::new();
    for name in drop.names().into_iter().take(limit) {
        if name == own || !is_workspace_name(&name) {
            continue;
        }
        let Ok(ws) = drop.sub(&name) else { continue };
        if let Some(m) = load::<ReviewRecord>(&ws, &review_name(session), MAX_MARKER_BYTES) {
            out.push(m);
        }
    }
    out
}

// ------------------------------------------------------------ pruning

fn tree_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|rd| rd.flatten().map(|e| tree_size(&e.path())).sum())
        .unwrap_or(0)
}

/// Delete the workspace's snapshot store when it has grown past the cap
/// (measured when the last measurement is older than ten minutes), and the
/// `tmp-` directories a killed `facts` left behind.
pub fn prune_store(ws: &Dir) {
    prune_store_with(ws, MAX_STORE_BYTES)
}

pub fn prune_store_with(ws: &Dir, cap: u64) {
    if ws
        .age(STORE_CHECKED_MARK)
        .map_or(false, |a| a < STORE_CHECK_EVERY)
    {
        return;
    }
    if ws.is_own_dir("git") && tree_size(&ws.path.join("git")) > cap {
        ws.remove_tree("git");
    }
    for name in ws.names() {
        if name.starts_with("tmp-")
            && ws.is_own_dir(&name)
            && ws.age(&name).map_or(false, |a| a >= TEMP_STORE_AFTER)
        {
            ws.remove_tree(&name);
        }
    }
    let _ = ws.touch(STORE_CHECKED_MARK);
}

/// Remove session records and workspace directories untouched for
/// STALE_AFTER (checked at most daily). Only inside a directory with the sentinel.
pub fn prune_stale(state: &Dir) {
    if !state.exists(SENTINEL)
        || state
            .age(PRUNED_MARK)
            .map_or(false, |a| a < STALE_CHECK_EVERY)
    {
        return;
    }
    let _ = state.touch(PRUNED_MARK);
    for name in state.names() {
        if !is_workspace_name(&name) || !state.is_own_dir(&name) {
            continue;
        }
        // Read the directory's age first: removing records inside updates its mtime.
        let dir_stale = state.age(&name).map_or(false, |a| a >= STALE_AFTER);
        let Ok(ws) = state.sub(&name) else { continue };
        let mut records_left = 0;
        for file in ws.names() {
            if file.starts_with("turn-") && file.ends_with(".json") {
                if ws.age(&file).map_or(false, |a| a >= STALE_AFTER) {
                    ws.remove(&file);
                } else {
                    records_left += 1;
                }
            }
        }
        if records_left == 0 && dir_stale {
            state.remove_tree(&name);
        }
    }
}

// ------------------------------------------------------------ errors.log

/// Set by the hooks: errors go to errors.log. Otherwise (facts) to stderr.
pub static IN_HOOK: AtomicBool = AtomicBool::new(false);
/// What the hook is doing, for the log line.
static STAGE: Mutex<&'static str> = Mutex::new("start");

pub fn set_stage(stage: &'static str) {
    if let Ok(mut s) = STAGE.lock() {
        *s = stage;
    }
}

pub fn stage() -> &'static str {
    STAGE.lock().map(|s| *s).unwrap_or("unknown")
}

fn timestamp() -> String {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return t.to_string();
        }
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

/// One log line: time, hook, operation, kind of error; control characters
/// removed, at most 200 characters. The parts are the program's own words.
pub fn log_line(hook: &str, op: &str, kind: &str) -> String {
    let text = format!("{} {hook} {op} {kind}", timestamp());
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_LOG_LINE_CHARS)
        .collect();
    format!("{clean}\n")
}

/// Append one line to errors.log (hooks only). Never fails: it runs on the
/// failure path.
pub fn log_error(hook: &str, op: &str, kind: &str) {
    let Ok(dir) = open_state(true) else { return };
    let _ = dir.append(
        ERRORS_FILE,
        log_line(hook, op, kind).as_bytes(),
        MAX_ERRORS_LOG_BYTES,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "code-craft-state-test-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn set_old(path: &Path, days: u64) {
        let t = SystemTime::now() - Duration::from_secs(days * 24 * 3600);
        let f = fs::File::options().read(true).open(path).unwrap();
        f.set_modified(t).unwrap();
    }

    #[test]
    fn session_keys() {
        assert_eq!(session_key(Some("01a28aa4-1341.x_y")), "01a28aa4-1341.x_y");
        assert_eq!(session_key(Some("a/b")).len(), 16);
        assert_eq!(session_key(None).len(), 16);
        assert_eq!(session_key(Some(&"x".repeat(81))).len(), 16);
    }

    #[test]
    fn state_dir_needs_the_sentinel_and_is_never_chmodded() {
        let base = tmp("sentinel");
        // New: created 0700 with the sentinel.
        let d = open_state_at(&base.join("new"), true).unwrap();
        assert!(d.exists(SENTINEL));
        assert_eq!(
            fs::metadata(base.join("new")).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // Existing and empty: adopted, mode kept.
        let empty = base.join("empty");
        fs::create_dir(&empty).unwrap();
        fs::set_permissions(&empty, fs::Permissions::from_mode(0o755)).unwrap();
        open_state_at(&empty, true).unwrap();
        assert_eq!(
            fs::metadata(&empty).unwrap().permissions().mode() & 0o777,
            0o755
        );
        // Existing with other content and no sentinel: refused, untouched.
        let busy = base.join("busy");
        fs::create_dir_all(busy.join("0123456789abcdef")).unwrap();
        fs::set_permissions(&busy, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(open_state_at(&busy, true).is_err());
        assert!(!busy.join(SENTINEL).exists());
        assert_eq!(
            fs::metadata(&busy).unwrap().permissions().mode() & 0o777,
            0o755
        );
        // Reading never creates.
        assert!(open_state_at(&base.join("absent"), false).is_err());
        assert!(!base.join("absent").exists());
        // A symlink is refused.
        std::os::unix::fs::symlink(base.join("new"), base.join("link")).unwrap();
        assert!(open_state_at(&base.join("link"), true).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn overlap_with_the_workspace_root() {
        let base = tmp("overlap");
        let state = base.join("home/.cache/code-craft");
        fs::create_dir_all(&state).unwrap();
        let base = canonical(&base);
        assert!(overlaps(&base.join("home"), &state));
        assert!(overlaps(&base.join("home/.cache/code-craft"), &state));
        assert!(overlaps(&base.join("home/.cache/code-craft/x"), &state));
        assert!(!overlaps(&base.join("home/project"), &state));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn records_round_trip_and_corrupt_is_absent() {
        let base = tmp("records");
        let d = Dir::create(&base.join("d")).unwrap();
        save(&d, "turn-s.json", &serde_json::json!({"a": 1})).unwrap();
        assert_eq!(
            load::<serde_json::Value>(&d, "turn-s.json", 100),
            Some(serde_json::json!({"a": 1}))
        );
        fs::write(d.path.join("turn-s.json"), "{broken").unwrap();
        assert!(load::<serde_json::Value>(&d, "turn-s.json", 100).is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn prune_removes_stale_session_files_and_workspaces_only_with_the_sentinel() {
        let base = tmp("prune");
        let make = |name: &str| {
            let state = base.join(name);
            let ws_old = state.join("0123456789abcdef");
            let ws_live = state.join("fedcba9876543210");
            for ws in [&ws_old, &ws_live] {
                fs::create_dir_all(ws).unwrap();
            }
            fs::write(ws_old.join("turn-a.json"), "{}").unwrap();
            fs::write(ws_live.join("turn-old.json"), "{}").unwrap();
            fs::write(ws_live.join("turn-new.json"), "{}").unwrap();
            set_old(&ws_old.join("turn-a.json"), 15);
            set_old(&ws_live.join("turn-old.json"), 15);
            set_old(&ws_old, 15);
            (state, ws_old, ws_live)
        };
        let (state, ws_old, ws_live) = make("with");
        fs::write(state.join(SENTINEL), "").unwrap();
        prune_stale(&Dir::open(&state).unwrap());
        assert!(!ws_old.exists());
        assert!(!ws_live.join("turn-old.json").exists());
        assert!(ws_live.join("turn-new.json").exists());
        let (state, ws_old, _) = make("without");
        prune_stale(&Dir::open(&state).unwrap());
        assert!(ws_old.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn prune_store_drops_a_large_store_at_most_every_ten_minutes() {
        let base = tmp("store");
        let ws = Dir::create(&base.join("ws")).unwrap();
        let objects = ws.path.join("git/objects");
        fs::create_dir_all(&objects).unwrap();
        let f = fs::File::create(objects.join("big")).unwrap();
        f.set_len(1001).unwrap();
        fs::write(ws.path.join(STORE_CHECKED_MARK), "").unwrap();
        prune_store_with(&ws, 1000); // measured recently: kept
        assert!(objects.exists());
        set_old(&ws.path.join(STORE_CHECKED_MARK), 1);
        prune_store_with(&ws, 1000);
        assert!(!ws.path.join("git").exists());
        // A store that is a symlink is not followed.
        let outside = base.join("outside");
        fs::create_dir_all(outside.join("objects")).unwrap();
        fs::File::create(outside.join("objects/big"))
            .unwrap()
            .set_len(5000)
            .unwrap();
        std::os::unix::fs::symlink(&outside, ws.path.join("git")).unwrap();
        set_old(&ws.path.join(STORE_CHECKED_MARK), 1);
        prune_store_with(&ws, 1000);
        assert!(outside.join("objects/big").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn prune_store_removes_old_temporary_stores_only() {
        let base = tmp("temp-stores");
        let ws = Dir::create(&base.join("ws")).unwrap();
        let hours = |path: &Path, h: u64| {
            let f = fs::File::options().read(true).open(path).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(h * 3600))
                .unwrap();
        };
        let old = ws.path.join("tmp-old");
        fs::create_dir_all(old.join("objects/ab")).unwrap();
        fs::write(old.join("objects/ab/cd"), "x").unwrap();
        hours(&old, 2);
        let fresh = ws.path.join("tmp-fresh");
        fs::create_dir_all(fresh.join("objects")).unwrap();
        fs::write(ws.path.join("tmp-x"), "x").unwrap();
        hours(&ws.path.join("tmp-x"), 2);
        let outside = base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, ws.path.join("tmp-y")).unwrap();
        // An old symlink: set its own time, not its target's.
        let old_time = libc::timespec {
            tv_sec: (SystemTime::now() - Duration::from_secs(2 * 3600))
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as libc::time_t,
            tv_nsec: 0,
        };
        let times = [old_time, old_time];
        let c = std::ffi::CString::new(ws.path.join("tmp-y").to_str().unwrap()).unwrap();
        assert_eq!(
            unsafe {
                libc::utimensat(
                    libc::AT_FDCWD,
                    c.as_ptr(),
                    times.as_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            },
            0
        );
        assert!(ws.age("tmp-y").unwrap() >= TEMP_STORE_AFTER);
        hours(&outside, 2);
        prune_store_with(&ws, 1000);
        assert!(!old.exists());
        assert!(fresh.join("objects").exists());
        assert!(ws.path.join("tmp-x").is_file());
        assert!(fs::symlink_metadata(ws.path.join("tmp-y"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(outside.join("keep").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn log_lines_are_short_and_clean() {
        let l = log_line(
            "finish_check",
            "snapshot",
            &format!("git status exit 128\x1b[31m{}", "x".repeat(300)),
        );
        assert!(l.ends_with('\n'));
        assert!(l.chars().count() <= MAX_LOG_LINE_CHARS + 1);
        assert!(!l.trim_end().chars().any(|c| c.is_control()));
    }
}
