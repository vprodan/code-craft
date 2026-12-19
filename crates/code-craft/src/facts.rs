// Owns the facts about a change: gathering the changed files between a base
// and the current snapshot (git tree diff, or listings outside git), their
// texts and in-process line diffs, parsing them with codecraft_syntax within
// limits, the project-wide parts, and the `facts` command itself.
use crate::classify::{classify_text, count_lines, is_binary, Kind};
use crate::error::Res;
use crate::findings::{self, FileChange, Findings, Hunk, LineDiff, ProjectFacts};
use crate::git;
use crate::project;
use crate::render;
use crate::safefs::Dir;
use crate::snapshot::{self, lossy, os, Base, Snapshot, Store, Workspace, NESTED_TOKEN_PREFIX};
use crate::state::{self, ReviewRecord, TurnRecord};
use codecraft_syntax::{FileInput, Lines};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::time::{Duration, Instant};

pub const HEADER_TURN: &str = "Change since this task began";
pub const HEADER_HEAD: &str =
    "Uncommitted changes relative to HEAD (no record of when this task began, so this may include earlier work)";
pub const NO_RECORD_NON_GIT: &str = "No record of when this task began, and this directory is not a git repository, so there is nothing to compare against. Review the files you changed directly.";
pub const STATE_UNUSABLE: &str =
    "code-craft: cannot use the state directory, so this review was not recorded";

pub const MAX_PARSED_FILES: usize = 150;
pub const MAX_PARSE_BYTES: u64 = 1024 * 1024;
/// Files are read for line counts up to this size.
pub const MAX_TEXT_BYTES: u64 = 4 * 1024 * 1024;
/// Parsing stops this long after the run began; the optional parts start only before OPTIONAL_UNTIL.
pub const PARSE_UNTIL: Duration = Duration::from_millis(3500);
pub const OPTIONAL_UNTIL: Duration = Duration::from_millis(4000);
pub const LINE_DIFF_UNTIL: Duration = Duration::from_millis(4500);
/// Turn records older than this are ignored by `facts`.
pub const TURN_RECORD_MAX_AGE: f64 = 12.0 * 3600.0;
pub const THREAD_ENV: &[&str] = &["CODEX_THREAD_ID", "CODEX_SESSION_ID"];

#[derive(Serialize, Default)]
pub struct CategoryTotals {
    pub files: usize,
    pub added: u32,
    pub removed: u32,
}

#[derive(Serialize, Default)]
pub struct Totals {
    pub files: usize,
    pub added: u32,
    pub removed: u32,
    pub counts_known: bool,
    pub per_kind: BTreeMap<String, CategoryTotals>,
}

#[derive(Serialize, Default)]
pub struct Facts {
    pub header: String,
    pub message: Option<String>,
    pub turn_id: Option<String>,
    pub tree: Option<String>,
    pub base_tree: Option<String>,
    pub head_moved: bool,
    pub totals: Totals,
    pub files: Vec<FileChange>,
    pub findings: Findings,
    pub nested_repos: Vec<String>,
    pub skipped: Vec<String>,
}

impl Facts {
    pub fn message(header: &str, message: &str, turn_id: Option<String>) -> Facts {
        Facts {
            header: header.into(),
            message: Some(message.into()),
            turn_id,
            ..Default::default()
        }
    }

    fn fill_totals(&mut self) {
        let mut t = Totals {
            files: self.files.len(),
            counts_known: self.files.iter().all(|c| c.added.is_some()),
            ..Default::default()
        };
        for c in &self.files {
            t.added += c.added.unwrap_or(0);
            t.removed += c.removed.unwrap_or(0);
            let k = t.per_kind.entry(c.kind.label().to_string()).or_default();
            k.files += 1;
            k.added += c.added.unwrap_or(0);
            k.removed += c.removed.unwrap_or(0);
        }
        self.totals = t;
    }
}

pub fn too_large_message(reason: &str) -> String {
    format!("The workspace is too large to track ({reason}). Review the change with git diff or by reading the files.")
}

/// What the change is measured against.
pub enum Baseline {
    Git(Base),
    Dir(BTreeMap<String, String>),
}

// ------------------------------------------------------------- line diffs

fn split_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    if text.ends_with('\n') || text.is_empty() {
        lines.pop();
    }
    lines
}

fn ranges(ops: &[similar::DiffOp]) -> Vec<Lines> {
    let mut out: Vec<Lines> = Vec::new();
    for op in ops {
        let (tag, _, new) = op.as_tag_tuple();
        if matches!(tag, similar::DiffTag::Insert | similar::DiffTag::Replace) && !new.is_empty() {
            let (start, end) = (new.start as u32 + 1, new.end as u32);
            match out.last_mut() {
                Some(last) if last.end + 1 >= start => last.end = end.max(last.end),
                _ => out.push(Lines { start, end }),
            }
        }
    }
    out
}

/// Line diff of two texts: added ranges (plain and ignoring whitespace) and hunks.
pub fn line_diff(before: &str, after: &str, deadline: Instant) -> LineDiff {
    let old = split_lines(before);
    let new = split_lines(after);
    let ops = similar::capture_diff_slices_deadline(
        similar::Algorithm::Myers,
        &old,
        &new,
        Some(deadline),
    );
    let mut hunks = Vec::new();
    let mut cur = Hunk::default();
    for op in &ops {
        let (tag, o, n) = op.as_tag_tuple();
        if tag == similar::DiffTag::Equal {
            if !cur.removed.is_empty() || !cur.added.is_empty() {
                hunks.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.removed
            .extend(o.map(|i| (i as u32 + 1, old[i].to_string())));
        cur.added
            .extend(n.map(|i| (i as u32 + 1, new[i].to_string())));
    }
    if !cur.removed.is_empty() || !cur.added.is_empty() {
        hunks.push(cur);
    }
    let squash = |lines: &[&str]| -> Vec<String> {
        lines
            .iter()
            .map(|l| l.split_whitespace().collect())
            .collect()
    };
    let (old_ws, new_ws) = (squash(&old), squash(&new));
    let ws_ops = similar::capture_diff_slices_deadline(
        similar::Algorithm::Myers,
        &old_ws,
        &new_ws,
        Some(deadline),
    );
    LineDiff {
        added: ranges(&ops),
        added_ignoring_space: ranges(&ws_ops),
        hunks,
    }
}

fn whole_file(after: &str) -> LineDiff {
    let lines = split_lines(after);
    let all = if lines.is_empty() {
        Vec::new()
    } else {
        vec![Lines {
            start: 1,
            end: lines.len() as u32,
        }]
    };
    let added = lines
        .iter()
        .enumerate()
        .map(|(i, l)| (i as u32 + 1, l.to_string()))
        .collect();
    LineDiff {
        added: all.clone(),
        added_ignoring_space: all,
        hunks: vec![Hunk {
            removed: Vec::new(),
            added,
        }],
    }
}

fn removed_whole(before: &str) -> LineDiff {
    let removed = split_lines(before)
        .iter()
        .enumerate()
        .map(|(i, l)| (i as u32 + 1, l.to_string()))
        .collect();
    LineDiff {
        hunks: vec![Hunk {
            removed,
            added: Vec::new(),
        }],
        ..Default::default()
    }
}

// -------------------------------------------------------------- gathering

/// Read the work-tree file of a change: line count, kind, text when usable.
fn read_after(root: &Path, c: &mut FileChange) {
    let full = root.join(os(&c.raw));
    let Ok(meta) = fs::symlink_metadata(&full) else {
        return;
    };
    if !meta.is_file() {
        return;
    }
    if meta.len() > MAX_TEXT_BYTES {
        c.not_analysed = true;
        return;
    }
    let Some(data) = crate::safefs::read_file(&full, MAX_TEXT_BYTES) else {
        return;
    };
    if is_binary(&data) {
        c.not_analysed = true;
        return;
    }
    c.lines_now = Some(count_lines(&data));
    c.kind = classify_text(&c.path, Some(&data));
    match String::from_utf8(data) {
        Ok(text) => {
            if c.kind == Kind::Source && meta.len() > MAX_PARSE_BYTES {
                c.not_analysed = true;
            } else {
                c.after = Some(text);
            }
        }
        Err(_) => c.not_analysed = true,
    }
}

fn parse_numstat(raw: &[u8]) -> HashMap<Vec<u8>, (Option<u32>, Option<u32>)> {
    let fields = git::split_z(raw);
    let mut out = HashMap::new();
    let mut i = 0;
    while i < fields.len() {
        let rec = fields[i];
        i += 1;
        let parts: Vec<&[u8]> = rec.splitn(3, |&b| b == b'\t').collect();
        if parts.len() != 3 {
            continue;
        }
        let num = |b: &[u8]| std::str::from_utf8(b).ok().and_then(|s| s.parse().ok());
        let path = if parts[2].is_empty() {
            i += 2;
            fields.get(i - 1).map(|p| p.to_vec()).unwrap_or_default()
        } else {
            parts[2].to_vec()
        };
        out.insert(path, (num(parts[0]), num(parts[1])));
    }
    out
}

fn git_files(
    ws: &Workspace,
    store: &Store,
    base: &Base,
    current: &Snapshot,
) -> Res<(Vec<FileChange>, Vec<String>)> {
    let read = store.read();
    let tree = current.tree.clone().unwrap_or_default();
    let opts = ["-r", "-M", "--no-ext-diff", "--no-textconv", "-z"];
    let numstat = parse_numstat(&git::run(
        &ws.root,
        read,
        ["diff-tree", "--numstat"]
            .iter()
            .chain(&opts)
            .chain([&base.tree.as_str(), &tree.as_str()]),
        None,
    )?);
    let raw = snapshot::parse_raw(&git::run(
        &ws.root,
        read,
        ["diff-tree", "--raw"]
            .iter()
            .chain(&opts)
            .chain([&base.tree.as_str(), &tree.as_str()]),
        None,
    )?);
    let mut files = Vec::new();
    for r in raw {
        let path = lossy(&r.path);
        let (added, removed) = numstat.get(&r.path).cloned().unwrap_or((Some(0), Some(0)));
        let mut c = FileChange {
            kind: classify_text(&path, None),
            path,
            raw: r.path.clone(),
            added: Some(added.unwrap_or(0)),
            removed: Some(removed.unwrap_or(0)),
            new: r.status == 'A',
            deleted: r.status == 'D',
            renamed_from: r.from.as_ref().map(|f| lossy(f)),
            not_analysed: added.is_none(),
            old_oid: (r.status != 'A').then(|| r.old_oid.clone()),
            ..Default::default()
        };
        let regular = |m: &str| m.starts_with("100");
        if !c.deleted && regular(&r.new_mode) && !c.not_analysed {
            read_after(&ws.root, &mut c);
        }
        if r.new_mode == "160000" || r.old_mode == "160000" {
            c.kind = Kind::Other;
        }
        files.push(c);
    }
    let mut nested = Vec::new();
    for (key, raw_path) in snapshot::token_changes(&base.tokens, current) {
        let token = current.tokens.get(&key).or(base.tokens.get(&key));
        if token.map_or(false, |t| t.starts_with(NESTED_TOKEN_PREFIX)) {
            nested.push(key);
            continue;
        }
        if files.iter().any(|f| f.path == key) {
            continue;
        }
        files.push(FileChange {
            kind: classify_text(&key, None),
            path: key,
            raw: raw_path.clone(),
            added: Some(0),
            removed: Some(0),
            deleted: fs::symlink_metadata(ws.root.join(os(&raw_path))).is_err(),
            not_analysed: true,
            ..Default::default()
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));

    // Old texts for what will be diffed line by line.
    let wants_before = |c: &FileChange| {
        !c.new
            && !c.not_analysed
            && c.old_oid.is_some()
            && ((c.kind == Kind::Source && c.after.is_some())
                || (c.kind == Kind::Test && (c.deleted || c.removed.unwrap_or(0) > 0)))
    };
    let idx: Vec<usize> = (0..files.len())
        .filter(|&i| wants_before(&files[i]))
        .collect();
    let oids: Vec<String> = idx
        .iter()
        .map(|&i| files[i].old_oid.clone().unwrap())
        .collect();
    for (i, blob) in idx
        .into_iter()
        .zip(snapshot::cat_objects(&ws.root, read, &oids)?)
    {
        let Some(blob) = blob else { continue };
        if blob.len() as u64 > MAX_PARSE_BYTES || is_binary(&blob) {
            if files[i].kind == Kind::Source {
                files[i].not_analysed = true;
            }
            continue;
        }
        match String::from_utf8(blob) {
            Ok(text) => files[i].before = Some(text),
            Err(_) => {
                if files[i].kind == Kind::Source {
                    files[i].not_analysed = true;
                }
            }
        }
    }
    Ok((files, nested))
}

fn dir_files(root: &Path, base: &BTreeMap<String, String>, current: &Snapshot) -> Vec<FileChange> {
    let mut keys: Vec<&String> = base.keys().chain(current.entries.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut files = Vec::new();
    for key in keys {
        if base.get(key) == current.entries.get(key) {
            continue;
        }
        let here = current.entries.contains_key(key);
        let new = here && !base.contains_key(key);
        let mut c = FileChange {
            kind: classify_text(key, None),
            path: key.clone(),
            raw: current
                .raw
                .get(key)
                .cloned()
                .unwrap_or_else(|| key.as_bytes().to_vec()),
            new,
            deleted: !here,
            ..Default::default()
        };
        if here {
            read_after(root, &mut c);
        }
        if new {
            c.added = Some(c.lines_now.unwrap_or(0));
            c.removed = Some(0);
        }
        files.push(c);
    }
    files
}

/// Gather the facts of a comparison. `started` is when the run began.
pub fn gather(
    ws: &Workspace,
    store: &Store,
    header: &str,
    turn_id: Option<String>,
    baseline: &Baseline,
    current: &Snapshot,
    started: Instant,
) -> Res<Facts> {
    let mut facts = Facts {
        header: header.into(),
        turn_id,
        tree: current.tree.clone(),
        ..Default::default()
    };
    let (mut files, nested) = match baseline {
        Baseline::Git(base) => {
            facts.base_tree = Some(base.tree.clone());
            facts.head_moved = base.head_moved;
            git_files(ws, store, base, current)?
        }
        Baseline::Dir(entries) => (dir_files(&ws.root, entries, current), Vec::new()),
    };
    facts.nested_repos = nested;

    // Line diffs.
    let diff_deadline = started + LINE_DIFF_UNTIL;
    for c in files.iter_mut() {
        c.lang = codecraft_syntax::lang_for_path(&c.path);
        c.diff = match (&c.before, &c.after) {
            (Some(b), Some(a)) => Some(line_diff(b, a, diff_deadline)),
            (None, Some(a)) if c.new => Some(whole_file(a)),
            (Some(b), None) if c.deleted => Some(removed_whole(b)),
            _ => None,
        };
    }

    // Parsing.
    let mut targets: Vec<usize> = (0..files.len())
        .filter(|&i| {
            let c = &files[i];
            c.kind == Kind::Source
                && !c.deleted
                && !c.not_analysed
                && c.lang.is_some()
                && c.after.is_some()
                && (c.new || c.before.is_some())
        })
        .collect();
    targets.sort_by_key(|&i| (files[i].new, files[i].path.clone()));
    let total = targets.len();
    for (k, i) in targets.into_iter().enumerate() {
        if k >= MAX_PARSED_FILES {
            facts.skipped.push(format!(
                "parsing of {} files beyond the first {MAX_PARSED_FILES}",
                total - k
            ));
            break;
        }
        if started.elapsed() > PARSE_UNTIL {
            facts
                .skipped
                .push(format!("parsing of {} files", total - k));
            break;
        }
        let c = &mut files[i];
        let diff = c.diff.clone().unwrap_or_default();
        let input = FileInput {
            lang: c.lang.unwrap(),
            before: c.before.as_deref(),
            after: c.after.as_deref(),
            added: &diff.added,
            added_ignoring_space: &diff.added_ignoring_space,
        };
        match catch_unwind(AssertUnwindSafe(|| codecraft_syntax::analyze(&input))) {
            Ok(report) if report.parsed => {
                c.parsed = true;
                c.report = Some(report);
            }
            Ok(_) => {}
            Err(_) => crate::hooks::note_panic_in("facts parse", &c.path),
        }
    }

    // Project-wide parts, optional and budgeted.
    let mut project = ProjectFacts::default();
    let candidates: Vec<(String, String, u32, u32)> = findings::helper_candidates(&files)
        .into_iter()
        .filter_map(|(fi, i)| {
            let f = &files[fi];
            let func = &f.report.as_ref()?.functions[i];
            (func.forwards_to.is_none() && func.length <= findings::HELPER_MAX_LINES).then(|| {
                (
                    func.name.clone(),
                    f.path.clone(),
                    func.lines.start,
                    func.lines.end,
                )
            })
        })
        .collect();
    if !candidates.is_empty() {
        if started.elapsed() < OPTIONAL_UNTIL {
            project.call_sites = project::call_sites(ws, &candidates);
        }
        if project.call_sites.is_none() {
            facts
                .skipped
                .push("call sites of new helpers (only helpers that forward are listed)".into());
        }
    }
    let edges = project::added_edges(&ws.root, &files);
    project.layering = project::layering(&edges);
    if !edges.is_empty() {
        if started.elapsed() < OPTIONAL_UNTIL {
            let (cycles, exhausted) = project::cycles(&ws.root, &edges);
            project.cycles = cycles;
            if exhausted {
                facts.skipped.push("part of the import graph".into());
            }
        } else {
            facts.skipped.push("import cycles".into());
        }
    }
    facts.findings = findings::compute(&files, &project);
    facts.files = files;
    facts.fill_totals();
    Ok(facts)
}

// ------------------------------------------------------------------ command

pub struct Chosen {
    pub turn: Option<TurnRecord>,
    pub via: &'static str,
    /// File-name form of the session: the record's, else the thread's; None when unknown.
    pub session: Option<String>,
}

fn thread_key() -> Option<String> {
    let thread = THREAD_ENV
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()));
    thread.as_deref().map(|t| state::session_key(Some(t)))
}

/// The turn record `facts` uses: the thread's own when Codex names it, else the newest.
pub fn choose_turn(ws_dir: &Dir, root: &str, now: f64) -> Chosen {
    let thread_key = thread_key();
    let mut chosen = None;
    let mut via = "none";
    if let Some(key) = &thread_key {
        if let Some(rec) =
            state::load::<TurnRecord>(ws_dir, &state::turn_name(key), state::MAX_RECORD_BYTES)
        {
            chosen = Some(rec);
            via = "thread_id";
        }
    }
    if chosen.is_none() {
        if let Some(rec) = state::newest_turn(ws_dir) {
            chosen = Some(rec);
            via = "newest";
        }
    }
    let chosen = chosen.filter(|r| r.root == root && now - r.time <= TURN_RECORD_MAX_AGE);
    if chosen.is_none() {
        via = "none";
    }
    let session = chosen.as_ref().map(|r| r.session.clone()).or(thread_key);
    Chosen {
        turn: chosen,
        via,
        session,
    }
}

/// Facts for a workspace given its turn record (if any).
pub fn facts_for(
    ws: &Workspace,
    store: &Store,
    turn: Option<&TurnRecord>,
    current: &Snapshot,
    started: Instant,
) -> Res<Facts> {
    let turn_id = turn.map(|t| t.turn_id.clone());
    let start = turn.map(|t| &t.snapshot).filter(|s| s.kind == current.kind);
    if current.too_large || start.map_or(false, |s| s.too_large) {
        let reason = current
            .reason
            .clone()
            .or(start.and_then(|s| s.reason.clone()))
            .unwrap_or_else(|| "too large".into());
        let header = if start.is_some() || !ws.is_git() {
            HEADER_TURN
        } else {
            HEADER_HEAD
        };
        return Ok(Facts::message(header, &too_large_message(&reason), turn_id));
    }
    match (start, ws.is_git()) {
        (Some(s), true) => {
            if let Some(base) = snapshot::turn_base(ws, store, s, turn.unwrap().time, current) {
                return gather(
                    ws,
                    store,
                    HEADER_TURN,
                    turn_id,
                    &Baseline::Git(base),
                    current,
                    started,
                );
            }
            let base = snapshot::head_base(ws, store, current)?;
            gather(
                ws,
                store,
                HEADER_HEAD,
                None,
                &Baseline::Git(base),
                current,
                started,
            )
        }
        (Some(s), false) => gather(
            ws,
            store,
            HEADER_TURN,
            turn_id,
            &Baseline::Dir(s.entries.clone()),
            current,
            started,
        ),
        (None, true) => {
            let base = snapshot::head_base(ws, store, current)?;
            gather(
                ws,
                store,
                HEADER_HEAD,
                None,
                &Baseline::Git(base),
                current,
                started,
            )
        }
        (None, false) => {
            let mut f = Facts::message("", NO_RECORD_NON_GIT, None);
            f.tree = None;
            Ok(f)
        }
    }
}

pub struct Args {
    pub path: String,
    pub json: bool,
    pub mark: bool,
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut out = Args {
        path: ".".into(),
        json: false,
        mark: true,
    };
    let mut path_seen = false;
    for a in args {
        match a.as_str() {
            "--json" => out.json = true,
            "--no-mark" => out.mark = false,
            "-h" | "--help" => return Err(String::new()),
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            s if !path_seen => {
                out.path = s.to_string();
                path_seen = true;
            }
            s => return Err(format!("unexpected argument {s}")),
        }
    }
    Ok(out)
}

pub const USAGE: &str = "usage: code-craft facts [PATH] [--json] [--no-mark]";

pub fn run(args: &[String]) -> i32 {
    let started = Instant::now();
    let args = match parse_args(args) {
        Ok(a) => a,
        Err(msg) => {
            if !msg.is_empty() {
                eprintln!("code-craft: {msg}");
            }
            eprintln!("{USAGE}");
            return if msg.is_empty() { 0 } else { 2 };
        }
    };
    let result = catch_unwind(AssertUnwindSafe(|| facts_command(&args, started)));
    let failure = match result {
        Ok(Ok(code)) => return code,
        Ok(Err(e)) => e.to_string(),
        Err(_) => format!("panic: {}", crate::hooks::last_panic()),
    };
    eprintln!("code-craft facts: could not compute the facts: {failure}");
    1
}

/// `facts` reads the private state (turn records, the snapshot store); its
/// own snapshot goes into a temporary store (inside the private directory
/// when it can write there, else under /tmp) removed at the end, and its
/// marker into the shared drop.
fn facts_command(args: &Args, started: Instant) -> Res<i32> {
    let ws = snapshot::resolve(Path::new(&args.path))?;
    let root_text = ws.root.to_string_lossy().into_owned();
    let ws_dir = state::open_state(false)
        .ok()
        .and_then(|s| s.sub(&state::workspace_key(&ws.root)).ok());
    let private_objects = ws_dir.as_ref().and_then(Store::private_objects);
    let store = Store::temporary(ws_dir.as_ref(), private_objects, ws.repo.as_ref())?;
    let chosen = match &ws_dir {
        Some(dir) => choose_turn(dir, &root_text, state::now()),
        None => Chosen {
            turn: None,
            via: "none",
            session: thread_key(),
        },
    };
    let current = snapshot::take(&ws, &store)?;
    let facts = facts_for(&ws, &store, chosen.turn.as_ref(), &current, started)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&facts)?);
    } else {
        println!("{}", render::text(&facts));
    }
    if args.mark {
        let marker = ReviewRecord {
            time: state::now(),
            turn_id: facts.turn_id.clone(),
            session: chosen.session.clone(),
            root: root_text.clone(),
            tree: Some(current.state_id()),
            via: chosen.via.into(),
        };
        if state::write_marker(&ws.root, &marker).is_err() {
            eprintln!("{STATE_UNUSABLE}");
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_diff_ranges_and_reindent() {
        let before = "def f(x):\n    a = 1\n    return a\n";
        let after =
            "def f(x):\n    try:\n        a = 1\n        return a\n    except E:\n        pass\n";
        let d = line_diff(before, after, Instant::now() + Duration::from_secs(1));
        assert_eq!(d.added, vec![Lines { start: 2, end: 6 }]);
        assert_eq!(
            d.added_ignoring_space,
            vec![Lines { start: 2, end: 2 }, Lines { start: 5, end: 6 }]
        );
    }

    #[test]
    fn crlf_lines_compare_without_cr() {
        let d = line_diff(
            "a\r\nb\r\n",
            "a\nb\nc\n",
            Instant::now() + Duration::from_secs(1),
        );
        assert_eq!(d.added, vec![Lines { start: 3, end: 3 }]);
    }

    #[test]
    fn numstat_with_rename_and_binary() {
        let raw = b"3\t1\ta b.py\0-\t-\timg.png\x002\t0\t\0old.py\0new.py\0";
        let m = parse_numstat(raw);
        assert_eq!(m[&b"a b.py".to_vec()], (Some(3), Some(1)));
        assert_eq!(m[&b"img.png".to_vec()], (None, None));
        assert_eq!(m[&b"new.py".to_vec()], (Some(2), Some(0)));
    }
}
