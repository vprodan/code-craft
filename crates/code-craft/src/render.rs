// Owns the text of `facts` (facts-format.md): the summary, the three sections,
// the closing lines. Sections and lists appear only when they have entries.
use crate::classify::{extension, Kind};
use crate::facts::Facts;
use crate::findings::{kind_rank, FileChange, Findings, ProtectionCounts, ProtectionItem};
use codecraft_syntax::ProtectionKind;

pub const LIST_CAP: usize = 6;
pub const LARGEST_SHOWN: usize = 3;
pub const CYCLES_SHOWN: usize = 3;
/// Files named in the `by file:` line under a capped protection list.
pub const BY_FILE_SHOWN: usize = 3;
/// Longer parameter lists are left out of a signature line; only the summary is shown.
pub const SIGNATURE_LIST_CHARS: usize = 90;

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn inline(items: Vec<String>) -> String {
    let mut shown = items
        .iter()
        .take(LIST_CAP)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > LIST_CAP {
        shown.push_str(&format!(" and {} more", items.len() - LIST_CAP));
    }
    shown
}

fn signed(n: i64) -> String {
    if n >= 0 {
        format!("+{n}")
    } else {
        n.to_string()
    }
}

fn kind_words(kind: ProtectionKind, n: usize) -> String {
    match kind {
        ProtectionKind::ErrorHandling => plural(n, "error handler", "error handlers"),
        ProtectionKind::Guard => plural(n, "guard", "guards"),
        ProtectionKind::Fallback => plural(n, "fallback", "fallbacks"),
        ProtectionKind::Retry => plural(n, "retry", "retries"),
        ProtectionKind::Swallow => plural(n, "swallowed error", "swallowed errors"),
    }
}

fn counts_text(c: &ProtectionCounts) -> Option<String> {
    let parts: Vec<String> = [
        (ProtectionKind::ErrorHandling, c.error_handling),
        (ProtectionKind::Guard, c.guard),
        (ProtectionKind::Fallback, c.fallback),
        (ProtectionKind::Retry, c.retry),
        (ProtectionKind::Swallow, c.swallow),
    ]
    .iter()
    .filter(|(_, n)| *n > 0)
    .map(|(k, n)| kind_words(*k, *n as usize))
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// A list: header with its count, at most LIST_CAP items, then "and N more".
fn list(out: &mut Vec<String>, header: String, items: Vec<String>) {
    if items.is_empty() {
        return;
    }
    out.push(format!("  {header}"));
    for item in items.iter().take(LIST_CAP) {
        out.push(format!("    {item}"));
    }
    if items.len() > LIST_CAP {
        out.push(format!("    and {} more", items.len() - LIST_CAP));
    }
}

pub fn summary_lines(facts: &Facts) -> Vec<String> {
    let files = &facts.files;
    let mut lines = Vec::new();
    let known = files.iter().all(|c| c.added.is_some());
    let added: u32 = files.iter().map(|c| c.added.unwrap_or(0)).sum();
    let removed: u32 = files.iter().map(|c| c.removed.unwrap_or(0)).sum();
    let totals = if known {
        format!("+{added} -{removed}")
    } else {
        format!("+{added} (line counts for new files only)")
    };
    let mut parts = Vec::new();
    for kind in [Kind::Source, Kind::Test, Kind::Docs, Kind::Other] {
        let group: Vec<&FileChange> = files.iter().filter(|c| c.kind == kind).collect();
        if group.is_empty() {
            continue;
        }
        let a: u32 = group.iter().map(|c| c.added.unwrap_or(0)).sum();
        let r: u32 = group.iter().map(|c| c.removed.unwrap_or(0)).sum();
        parts.push(if known {
            format!("{} +{a} -{r}", kind.label())
        } else {
            format!("{} +{a}", kind.label())
        });
    }
    lines.push(format!(
        "  {} changed, {totals}   {}",
        plural(files.len(), "file", "files"),
        parts.join(" | ")
    ));
    if facts.head_moved {
        lines.push("  HEAD moved during this task by commits made elsewhere (pull, checkout or rebase); their content is not counted.".into());
    }
    let new: Vec<String> = files
        .iter()
        .filter(|c| c.new && !c.deleted)
        .map(|c| match c.lines_now {
            Some(n) => format!("{} {n} lines", c.path),
            None => c.path.clone(),
        })
        .collect();
    if !new.is_empty() {
        lines.push(format!("  new files ({}): {}", new.len(), inline(new)));
    }
    let deleted: Vec<String> = files
        .iter()
        .filter(|c| c.deleted)
        .map(|c| c.path.clone())
        .collect();
    if !deleted.is_empty() {
        lines.push(format!(
            "  deleted files ({}): {}",
            deleted.len(),
            inline(deleted)
        ));
    }
    let renamed: Vec<String> = files
        .iter()
        .filter_map(|c| {
            c.renamed_from
                .as_ref()
                .map(|from| format!("{from} -> {}", c.path))
        })
        .collect();
    if !renamed.is_empty() {
        lines.push(format!(
            "  renamed files ({}): {}",
            renamed.len(),
            inline(renamed)
        ));
    }
    let mut touched: Vec<&FileChange> = files
        .iter()
        .filter(|c| {
            matches!(c.kind, Kind::Source | Kind::Test) && !c.deleted && c.lines_now.is_some()
        })
        .collect();
    touched.sort_by(|a, b| b.lines_now.cmp(&a.lines_now).then(a.path.cmp(&b.path)));
    if !touched.is_empty() {
        let shown: Vec<String> = touched
            .iter()
            .take(LARGEST_SHOWN)
            .map(|c| {
                let mut s = format!("{} {} lines", c.path, c.lines_now.unwrap());
                if let Some(a) = c.added {
                    s.push_str(&format!(" (+{a})"));
                }
                s
            })
            .collect();
        lines.push(format!("  largest touched: {}", shown.join(", ")));
    }
    lines
}

fn tests_added_line(f: &Findings) -> Option<String> {
    let t = &f.tests_added;
    let mut parts = Vec::new();
    if t.new_files > 0 {
        parts.push(format!(
            "{} (+{})",
            plural(t.new_files, "new file", "new files"),
            t.new_file_lines
        ));
    }
    if t.lines_in_existing > 0 {
        parts.push(format!("+{} lines in existing files", t.lines_in_existing));
    }
    (!parts.is_empty()).then(|| format!("  tests added: {}", parts.join(", ")))
}

/// `a.swift 32, b.swift 20, c.swift 14 and 5 more files`: entries per file
/// over the whole list, most first.
fn by_file(items: &[ProtectionItem]) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for item in items {
        match counts.iter_mut().find(|(p, _)| *p == item.path) {
            Some(c) => c.1 += 1,
            None => counts.push((item.path.clone(), 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let shown: Vec<String> = counts
        .iter()
        .take(BY_FILE_SHOWN)
        .map(|(p, n)| format!("{p} {n}"))
        .collect();
    let mut t = shown.join(", ");
    if counts.len() > BY_FILE_SHOWN {
        t.push_str(&format!(
            " and {}",
            plural(counts.len() - BY_FILE_SHOWN, "more file", "more files")
        ));
    }
    t
}

fn existing_section(f: &Findings) -> Vec<String> {
    let mut out = Vec::new();
    let p = &f.protection_added;
    if !p.is_empty() {
        out.push(format!(
            "  protection added ({}); each needs a failure you reproduced or the user reported, or a rule the task states",
            p.len()
        ));
        for item in p.iter().take(LIST_CAP) {
            let mut s = format!("    {}:{}  {}", item.path, item.line, item.description);
            if let Some(func) = &item.function {
                s.push_str(&format!("  ({func})"));
            }
            out.push(s);
        }
        if p.len() > LIST_CAP {
            let rest = &p[LIST_CAP..];
            let mut kinds: Vec<ProtectionKind> = rest.iter().map(|i| i.kind).collect();
            kinds.sort_by_key(|k| kind_rank(*k));
            kinds.dedup();
            let parts: Vec<String> = kinds
                .iter()
                .map(|k| kind_words(*k, rest.iter().filter(|i| i.kind == *k).count()))
                .collect();
            out.push(format!("    and {} more: {}", rest.len(), parts.join(", ")));
            out.push(format!("    by file: {}", by_file(p)));
        }
    }
    list(
        &mut out,
        format!(
            "functions rewritten ({}); each needs a defect the old version had",
            f.functions_rewritten.len()
        ),
        f.functions_rewritten
            .iter()
            .map(|r| {
                format!(
                    "{}:{}  {}  {} of {} lines kept",
                    r.path, r.line, r.name, r.kept_lines, r.code_lines_before
                )
            })
            .collect(),
    );
    list(
        &mut out,
        format!(
            "signatures changed ({}); check that every caller needed it",
            f.signatures_changed.len()
        ),
        f.signatures_changed
            .iter()
            .map(|s| {
                let head = format!("{}:{}  {}", s.path, s.line, s.name);
                let long = s.before.chars().count() > SIGNATURE_LIST_CHARS
                    || s.after.chars().count() > SIGNATURE_LIST_CHARS;
                if long {
                    let summary = if s.notes.is_empty() {
                        "parameter types or defaults changed".to_string()
                    } else {
                        s.notes.join("; ")
                    };
                    format!("{head}  {summary}")
                } else {
                    let mut t = format!("{head}  was {}, now {}", s.before, s.after);
                    if !s.notes.is_empty() {
                        t.push_str(&format!("  {}", s.notes.join("; ")));
                    }
                    t
                }
            })
            .collect(),
    );
    list(
        &mut out,
        format!(
            "functions grown ({}); check that each still does one thing",
            f.functions_grown.len()
        ),
        f.functions_grown
            .iter()
            .map(|g| {
                let mut t = format!(
                    "{}:{}  {}  now {} lines ({})",
                    g.path,
                    g.line,
                    g.name,
                    g.length,
                    signed(g.growth)
                );
                if let Some(n) = g.nested_functions {
                    t.push_str(&format!(", {n} functions defined inside it"));
                }
                t
            })
            .collect(),
    );
    list(
        &mut out,
        format!(
            "the same edit in several places ({}); it may belong in the one place they share",
            f.repeated_edits.len()
        ),
        f.repeated_edits
            .iter()
            .map(|e| match &e.old {
                Some(old) => format!(
                    "{old}  ->  {}   {} places, first {}",
                    e.new, e.places, e.first
                ),
                None => format!("added: {}   {} places, first {}", e.new, e.places, e.first),
            })
            .collect(),
    );
    list(
        &mut out,
        format!(
            "new helpers ({}); inline one that only forwards or has a single caller",
            f.new_helpers.len()
        ),
        f.new_helpers
            .iter()
            .map(|h| match (&h.forwards_to, &h.called_from) {
                (Some(t), _) => format!("{}:{}  {}  only forwards to {t}", h.path, h.line, h.name),
                (None, Some(site)) => {
                    format!(
                        "{}:{}  {}  {}, called only from {site}",
                        h.path,
                        h.line,
                        h.name,
                        plural(h.length as usize, "line", "lines")
                    )
                }
                _ => format!("{}:{}  {}", h.path, h.line, h.name),
            })
            .collect(),
    );
    list(
        &mut out,
        format!(
            "new imports against the layering ({}); core code should not depend on an edge",
            f.layering_imports.len()
        ),
        f.layering_imports
            .iter()
            .map(|l| format!("{}:{}  imports {}", l.path, l.line, l.source))
            .collect(),
    );
    if !f.import_cycles.is_empty() {
        out.push(format!(
            "  import cycles introduced ({})",
            f.import_cycles.len()
        ));
        for cycle in f.import_cycles.iter().take(CYCLES_SHOWN) {
            let mut nodes = cycle.clone();
            nodes.push(cycle[0].clone());
            out.push(format!("    {}", nodes.join(" -> ")));
        }
    }
    out
}

fn new_code_section(f: &Findings) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(s) = &f.new_code_summary {
        if s.files == 1 {
            out.push(format!(
                "  source files: 1 ({}, {} lines)",
                s.largest_path, s.largest_lines
            ));
        } else {
            out.push(format!(
                "  source files: {}, {} lines; the largest holds {}% ({}, {} lines)",
                s.files, s.lines, s.largest_percent, s.largest_path, s.largest_lines
            ));
        }
    }
    list(
        &mut out,
        format!(
            "long or nested functions ({}); split what has more than one job",
            f.long_functions.len()
        ),
        f.long_functions
            .iter()
            .map(|l| {
                let mut t = format!("{}:{}  {}  {} lines", l.path, l.line, l.name, l.length);
                if let Some(n) = l.nested_functions {
                    t.push_str(&format!(", {n} functions defined inside it"));
                }
                if let Some(d) = l.max_depth {
                    t.push_str(&format!(", nesting depth {d}"));
                }
                t
            })
            .collect(),
    );
    list(
        &mut out,
        format!("files with shared state ({}); give each piece of state one owning module", f.shared_state_files.len()),
        f.shared_state_files
            .iter()
            .map(|s| {
                format!(
                    "{}  {} lines, {} functions, {} module-level variables that any of them can change",
                    s.path, s.lines, s.functions, s.shared_mutable_bindings
                )
            })
            .collect(),
    );
    list(
        &mut out,
        format!(
            "new source files over {} lines ({}); check that each holds one responsibility",
            crate::findings::BIG_NEW_FILE_LINES,
            f.big_new_files.len()
        ),
        f.big_new_files
            .iter()
            .map(|b| format!("{}  {} lines", b.path, b.lines))
            .collect(),
    );
    if !f.small_new_files.is_empty() {
        out.push(format!(
            "  new source files under {} lines ({}); check that each earns its own file",
            crate::findings::SMALL_NEW_FILE_LINES,
            f.small_new_files.len()
        ));
        out.push(format!(
            "    {}",
            inline(
                f.small_new_files
                    .iter()
                    .map(|s| format!("{} {}", s.path, s.lines))
                    .collect()
            )
        ));
    }
    if let Some(c) = counts_text(&f.protection_in_new_code) {
        out.push(format!("  protection in new code: {c}"));
    }
    out
}

fn tests_docs_section(f: &Findings, with_tests_added: bool) -> Vec<String> {
    let mut out = Vec::new();
    if with_tests_added {
        out.extend(tests_added_line(f));
    }
    if !f.changed_tests.is_empty() {
        out.push(format!(
            "  existing test lines removed or changed ({}); each changed expectation needs evidence that the old one was wrong",
            plural(f.changed_tests.len(), "file", "files")
        ));
        let mut items = Vec::new();
        for t in &f.changed_tests {
            if t.removed_lines.is_empty() {
                items.push(format!("{}  +{} -{}", t.path, t.added, t.removed));
            } else {
                for (n, text) in &t.removed_lines {
                    items.push(format!("{}:{n}  {text}", t.path));
                }
            }
        }
        for item in items.iter().take(LIST_CAP) {
            out.push(format!("    {item}"));
        }
        if items.len() > LIST_CAP {
            out.push(format!("    and {} more", items.len() - LIST_CAP));
        }
    }
    if !f.edited_docs.is_empty() {
        let items = f
            .edited_docs
            .iter()
            .map(|d| {
                if d.deleted {
                    format!("{} (deleted)", d.path)
                } else {
                    format!(
                        "{} (+{} -{})",
                        d.path,
                        d.added.unwrap_or(0),
                        d.removed.unwrap_or(0)
                    )
                }
            })
            .collect();
        out.push(format!("  existing docs edited: {}; every removed or reworded sentence should be one your change made wrong", inline(items)));
    }
    out
}

fn closing_lines(facts: &Facts) -> Vec<String> {
    let mut out = Vec::new();
    let unparsed: Vec<&FileChange> = facts
        .files
        .iter()
        .filter(|c| c.kind == Kind::Source && !c.deleted && !c.not_analysed && !c.parsed)
        .collect();
    if !unparsed.is_empty() {
        let mut exts: Vec<String> = unparsed
            .iter()
            .map(|c| {
                let name = c.path.rsplit('/').next().unwrap_or(&c.path);
                let ext = extension(name).to_lowercase();
                if ext.is_empty() {
                    name.to_string()
                } else {
                    ext
                }
            })
            .collect();
        exts.sort();
        exts.dedup();
        out.push(format!(
            "Not parsed, line counts only: {} ({})",
            plural(unparsed.len(), "file", "files"),
            exts.join(", ")
        ));
    }
    let large: Vec<String> = facts
        .files
        .iter()
        .filter(|c| c.not_analysed)
        .map(|c| c.path.clone())
        .collect();
    if !large.is_empty() {
        out.push(format!(
            "Large or binary files changed, not analysed: {}",
            inline(large)
        ));
    }
    if !facts.skipped.is_empty() {
        out.push(format!(
            "Skipped to stay within the limits: {}",
            facts.skipped.join(", ")
        ));
    }
    if !facts.nested_repos.is_empty() {
        out.push(format!(
            "Nested repositories changed, not analysed here: {}. Run this command with that directory as PATH to review it.",
            inline(facts.nested_repos.clone())
        ));
    }
    out
}

pub fn text(facts: &Facts) -> String {
    if let Some(message) = &facts.message {
        return if facts.header.is_empty() {
            message.clone()
        } else {
            format!("{}\n  {message}", facts.header)
        };
    }
    let mut out = vec![facts.header.clone()];
    if facts.files.is_empty() && facts.nested_repos.is_empty() {
        out.push("  no changed files".into());
        return out.join("\n");
    }
    if facts.files.is_empty() {
        out.push("  no changed files".into());
    } else {
        out.extend(summary_lines(facts));
    }
    let f = &facts.findings;
    let tests_docs_alone = tests_docs_section(f, false);
    if tests_docs_alone.is_empty() {
        out.extend(tests_added_line(f));
    }
    if !facts.files.is_empty() && !f.any_flag() {
        out.push("  nothing flagged".into());
    }
    let sections = [
        ("In code that already existed", existing_section(f)),
        ("In new code", new_code_section(f)),
        (
            "Tests and docs",
            if tests_docs_alone.is_empty() {
                Vec::new()
            } else {
                tests_docs_section(f, true)
            },
        ),
    ];
    for (title, body) in sections {
        if !body.is_empty() {
            out.push(String::new());
            out.push(title.to_string());
            out.extend(body);
        }
    }
    let closing = closing_lines(facts);
    if !closing.is_empty() {
        out.push(String::new());
        out.extend(closing);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::Facts;
    use crate::findings::{compute, FileChange, Hunk, LineDiff, ProjectFacts};
    use codecraft_syntax::*;
    use std::collections::HashMap;

    fn fc(path: &str, kind: Kind, added: u32, removed: u32, lines: u32, new: bool) -> FileChange {
        FileChange {
            path: path.into(),
            kind,
            added: Some(added),
            removed: Some(removed),
            new,
            lines_now: Some(lines),
            lang: lang_for_path(path),
            parsed: lang_for_path(path).is_some(),
            ..Default::default()
        }
    }

    fn report() -> FileReport {
        FileReport {
            parsed: true,
            protection: vec![],
            functions: vec![],
            signature_changes: vec![],
            shape: None,
            added_imports: vec![],
        }
    }

    fn prot(
        kind: ProtectionKind,
        line: u32,
        wraps: u32,
        func: Option<&str>,
        text: &str,
        new_fn: bool,
    ) -> Protection {
        Protection {
            kind,
            lines: Lines {
                start: line,
                end: line + 3,
            },
            function: func.map(String::from),
            function_is_new: new_fn,
            wraps_existing_lines: wraps,
            text: text.into(),
        }
    }

    fn func(name: &str, status: FunctionStatus, start: u32, length: u32) -> FunctionChange {
        FunctionChange {
            name: name.into(),
            status,
            lines: Lines {
                start,
                end: start + length - 1,
            },
            length,
            length_before: None,
            code_lines_before: None,
            kept_lines: None,
            max_depth: 0,
            nested_functions: 0,
            nested_functions_before: None,
            forwards_to: None,
        }
    }

    fn render(files: Vec<FileChange>) -> String {
        let findings = compute(&files, &ProjectFacts::default());
        render_with(files, findings)
    }

    fn render_with(files: Vec<FileChange>, findings: Findings) -> String {
        text(&Facts {
            header: "Change since this task began".into(),
            files,
            findings,
            ..Default::default()
        })
    }

    #[test]
    fn small_clean_change() {
        let files = vec![
            fc("logkit/sites.py", Kind::Source, 1, 1, 24, false),
            fc("tests/test_report.py", Kind::Test, 7, 0, 83, false),
        ];
        assert_eq!(
            render(files),
            "Change since this task began\n  2 files changed, +8 -1   source +1 -1 | tests +7 -0\n  largest touched: tests/test_report.py 83 lines (+7), logkit/sites.py 24 lines (+1)\n  tests added: +7 lines in existing files\n  nothing flagged"
        );
    }

    #[test]
    fn protection_order_wording_and_remainder() {
        let mut store = fc("snapkeep/store.py", Kind::Source, 30, 2, 200, false);
        let mut r = report();
        r.protection = vec![
            prot(
                ProtectionKind::Guard,
                57,
                0,
                Some("read_manifest"),
                "if not isinstance(files, list):",
                false,
            ),
            prot(
                ProtectionKind::ErrorHandling,
                131,
                3,
                Some("delete_snapshot"),
                "try:",
                false,
            ),
            prot(
                ProtectionKind::ErrorHandling,
                88,
                6,
                Some("create_snapshot"),
                "try:",
                false,
            ),
            prot(
                ProtectionKind::Swallow,
                101,
                0,
                Some("append_entry"),
                "except OSError:",
                false,
            ),
            prot(
                ProtectionKind::Fallback,
                64,
                0,
                Some("parse_line"),
                "label = fields[3] or None",
                false,
            ),
            prot(
                ProtectionKind::Retry,
                140,
                0,
                Some("delete_snapshot"),
                "time.sleep(0.1)",
                false,
            ),
            prot(ProtectionKind::Guard, 10, 1, None, "if x:", false),
            prot(ProtectionKind::Guard, 20, 0, None, "if y: return", false),
            prot(ProtectionKind::Fallback, 30, 0, None, "a ?? b", false),
            prot(
                ProtectionKind::Guard,
                40,
                0,
                Some("new_fn"),
                "if z: return",
                true,
            ),
        ];
        store.report = Some(r);
        let text = render(vec![store]);
        let expected = "In code that already existed
  protection added (9); each needs a failure you reproduced or the user reported, or a rule the task states
    snapkeep/store.py:88  try/except now around 6 lines that were already there  (create_snapshot)
    snapkeep/store.py:131  try/except now around 3 lines that were already there  (delete_snapshot)
    snapkeep/store.py:10  if now around 1 line that was already there: if x:
    snapkeep/store.py:101  swallowed error: except OSError:  (append_entry)
    snapkeep/store.py:20  guard: if y: return
    snapkeep/store.py:57  guard: if not isinstance(files, list):  (read_manifest)
    and 3 more: 1 retry, 2 fallbacks
    by file: snapkeep/store.py 9";
        assert!(text.contains(expected), "{text}");
        assert!(
            text.contains("In new code\n  protection in new code: 1 guard"),
            "{text}"
        );
        assert!(!text.contains("nothing flagged"));
    }

    #[test]
    fn functions_and_signatures() {
        let mut f = fc("snapkeep/policy.py", Kind::Source, 40, 30, 150, false);
        let mut r = report();
        let mut rewritten = func("_week", FunctionStatus::Modified, 91, 9);
        rewritten.code_lines_before = Some(9);
        rewritten.kept_lines = Some(2);
        rewritten.length_before = Some(9);
        let mut kept = func("ok", FunctionStatus::Modified, 10, 9);
        kept.code_lines_before = Some(10);
        kept.kept_lines = Some(4); // 40%: not a rewrite
        kept.length_before = Some(9);
        let mut grown = func("render", FunctionStatus::Modified, 40, 140);
        grown.length_before = Some(95);
        grown.nested_functions = 6;
        grown.nested_functions_before = Some(2);
        let mut long = func("run", FunctionStatus::New, 5, 130);
        long.nested_functions = 8;
        long.max_depth = 5;
        let mut fwd = func("removeItemOrThrow", FunctionStatus::New, 300, 3);
        fwd.forwards_to = Some("fm.removeItem".into());
        r.functions = vec![rewritten, kept, grown, long, fwd];
        r.signature_changes = vec![
            SignatureChange {
                name: "_prune_series".into(),
                line: 133,
                before: "(root, label, plan, dry_run=False)".into(),
                after: "(root, label, plan, *, dry_run)".into(),
                added_params: vec![],
                removed_params: vec![],
            },
            SignatureChange {
                name: "_files_on_disk".into(),
                line: 50,
                before: "(data_dir)".into(),
                after: "(data_dir, follow_links=False)".into(),
                added_params: vec![Param {
                    name: "follow_links".into(),
                    optional: true,
                    boolean: true,
                }],
                removed_params: vec!["x".into()],
            },
        ];
        f.report = Some(r);
        let text = render(vec![f]);
        for line in [
            "  functions rewritten (1); each needs a defect the old version had\n    snapkeep/policy.py:91  _week  2 of 9 lines kept",
            "    snapkeep/policy.py:133  _prune_series  was (root, label, plan, dry_run=False), now (root, label, plan, *, dry_run)\n",
            "    snapkeep/policy.py:50  _files_on_disk  was (data_dir), now (data_dir, follow_links=False)  new optional boolean: follow_links; removed: x",
            "  functions grown (1); check that each still does one thing\n    snapkeep/policy.py:40  render  now 140 lines (+45), 6 functions defined inside it",
            "  new helpers (1); inline one that only forwards or has a single caller\n    snapkeep/policy.py:300  removeItemOrThrow  only forwards to fm.removeItem",
            "In new code\n  long or nested functions (1); split what has more than one job\n    snapkeep/policy.py:5  run  130 lines, 8 functions defined inside it, nesting depth 5",
        ] {
            assert!(text.contains(line), "missing {line:?} in\n{text}");
        }
    }

    #[test]
    fn new_code_files_tests_docs_and_closing_lines() {
        let mut app = fc("app.js", Kind::Source, 352, 0, 352, true);
        let mut r = report();
        r.shape = Some(FileShape {
            lines: 352,
            functions: 20,
            shared_mutable_bindings: 13,
        });
        app.report = Some(r);
        app.parsed = true;
        let mut files = vec![app, fc("src/engine.js", Kind::Source, 512, 0, 512, true)];
        for (p, n) in [("src/a.js", 12), ("src/b.js", 18), ("src/c.js", 31)] {
            files.push(fc(p, Kind::Source, n, 0, n, true));
        }
        files.push(fc("tests/test_new.py", Kind::Test, 40, 0, 40, true));
        let mut cat = fc("tests/test_catalog.py", Kind::Test, 72, 3, 100, false);
        cat.diff = Some(LineDiff {
            hunks: vec![Hunk {
                removed: vec![
                    (40, "        self.assertEqual(len(kept), 2)".into()),
                    (41, "x = 1".into()),
                ],
                added: vec![],
            }],
            ..Default::default()
        });
        files.push(cat);
        files.push(fc("tests/test_store.py", Kind::Test, 28, 3, 100, false));
        files.push(fc("DESIGN.md", Kind::Docs, 13, 8, 80, false));
        files.push(FileChange {
            path: "OLD.md".into(),
            kind: Kind::Docs,
            added: Some(0),
            removed: Some(9),
            deleted: true,
            ..Default::default()
        });
        files.push(fc("lib/x.kt", Kind::Source, 3, 1, 10, false));
        files.push(FileChange {
            path: "assets/logo.png".into(),
            kind: Kind::Other,
            added: Some(0),
            removed: Some(0),
            not_analysed: true,
            ..Default::default()
        });
        let text = render(files);
        for line in [
            "  source files: 5, 925 lines; the largest holds 55% (src/engine.js, 512 lines)",
            "  files with shared state (1); give each piece of state one owning module\n    app.js  352 lines, 20 functions, 13 module-level variables that any of them can change",
            "  new source files over 400 lines (1); check that each holds one responsibility\n    src/engine.js  512 lines",
            "  new source files under 40 lines (3); check that each earns its own file\n    src/a.js 12, src/b.js 18, src/c.js 31",
            "Tests and docs\n  tests added: 1 new file (+40), +100 lines in existing files",
            "  existing test lines removed or changed (2 files); each changed expectation needs evidence that the old one was wrong\n    tests/test_catalog.py:40  self.assertEqual(len(kept), 2)\n    tests/test_catalog.py:41  x = 1\n    tests/test_store.py  +28 -3",
            "  existing docs edited: DESIGN.md (+13 -8), OLD.md (deleted); every removed or reworded sentence should be one your change made wrong",
            "Not parsed, line counts only: 1 file (.kt)",
            "Large or binary files changed, not analysed: assets/logo.png",
        ] {
            assert!(text.contains(line), "missing {line:?} in\n{text}");
        }
    }

    #[test]
    fn the_same_edit_in_several_places() {
        let mut files = Vec::new();
        for (i, p) in ["Sources/A.swift", "Sources/B.swift", "Sources/C.swift"]
            .iter()
            .enumerate()
        {
            let mut f = fc(p, Kind::Source, 2, 1, 50, false);
            f.diff = Some(LineDiff {
                hunks: vec![
                    Hunk {
                        removed: vec![(10, "        try? fm.removeItem(at: url)".into())],
                        added: vec![(10 + i as u32, "        try remove(at: url)".into())],
                    },
                    Hunk {
                        removed: vec![],
                        added: vec![
                            (30, "    log.debug(\"stopping\")".into()),
                            (31, "import Foundation".into()),
                            (32, "    guard !launched else { return }".into()),
                            (33, "        return nil".into()),
                            (34, "            break".into()),
                        ],
                    },
                    Hunk {
                        removed: vec![(50, "        return false".into())],
                        added: vec![(50, "        return nil".into())],
                    },
                ],
                ..Default::default()
            });
            files.push(f);
        }
        let text = render(files);
        assert!(text.contains("  the same edit in several places (2); it may belong in the one place they share\n    ? fm.removeItem  ->  remove   3 places, first Sources/A.swift:10\n    added: log.debug(\"stopping\")   3 places, first Sources/A.swift:30"), "{text}");
        for noise in ["launched", "return nil", "break", "false"] {
            assert!(!text.contains(noise), "{noise} reported in\n{text}");
        }
    }

    #[test]
    fn protection_by_file_line_names_three_files() {
        let mut files = Vec::new();
        for (p, n) in [
            ("src/Update.swift", 4),
            ("src/Core.swift", 3),
            ("src/main.swift", 2),
            ("src/a.swift", 1),
            ("src/b.swift", 1),
        ] {
            let mut f = fc(p, Kind::Source, 20, 1, 100, false);
            let mut r = report();
            r.protection = (0..n)
                .map(|i| prot(ProtectionKind::Guard, 10 + i, 0, None, "if x:", false))
                .collect();
            f.report = Some(r);
            files.push(f);
        }
        let text = render(files);
        assert!(text.contains("    and 5 more: 5 guards\n    by file: src/Update.swift 4, src/Core.swift 3, src/main.swift 2 and 2 more files"), "{text}");
    }

    #[test]
    fn long_signature_lists_show_only_the_summary() {
        let mut f = fc("Sources/Core.swift", Kind::Source, 5, 2, 900, false);
        let mut r = report();
        let long_before = format!(
            "({})",
            (0..12)
                .map(|i| format!("arg{i}: Int"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let long_after = long_before.replace("arg3: Int", "arg3: Int64");
        r.signature_changes = vec![
            SignatureChange {
                name: "launch".into(),
                line: 202,
                before: long_before.clone(),
                after: long_after,
                added_params: vec![],
                removed_params: vec![],
            },
            SignatureChange {
                name: "start".into(),
                line: 653,
                before: long_before.clone(),
                after: long_before.replace(")", ", fast: Bool = false)"),
                added_params: vec![Param {
                    name: "fast".into(),
                    optional: true,
                    boolean: true,
                }],
                removed_params: vec!["arg0".into()],
            },
        ];
        f.report = Some(r);
        let text = render(vec![f]);
        assert!(
            text.contains(
                "    Sources/Core.swift:202  launch  parameter types or defaults changed\n"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "    Sources/Core.swift:653  start  new optional boolean: fast; removed: arg0"
            ),
            "{text}"
        );
        assert!(
            !text.contains("arg1: Int") && !text.contains(" -> "),
            "{text}"
        );
    }

    #[test]
    fn inner_functions_are_a_detail_not_a_trigger() {
        let mut f = fc("src/factory.js", Kind::Source, 120, 10, 300, false);
        let mut r = report();
        let mut factory = func("makeStore", FunctionStatus::New, 5, 53);
        factory.nested_functions = 7;
        let mut long = func("run", FunctionStatus::New, 100, 60);
        long.nested_functions = 4;
        let mut deep = func("walk", FunctionStatus::New, 200, 20);
        deep.max_depth = 5;
        deep.nested_functions = 3;
        let mut nested_only = func("render", FunctionStatus::Modified, 250, 30);
        nested_only.length_before = Some(20);
        nested_only.nested_functions = 6;
        nested_only.nested_functions_before = Some(1);
        r.functions = vec![factory, long, deep, nested_only];
        f.report = Some(r);
        let text = render(vec![f]);
        assert!(text.contains("  long or nested functions (2); split what has more than one job\n    src/factory.js:100  run  60 lines, 4 functions defined inside it\n    src/factory.js:200  walk  20 lines, nesting depth 5"), "{text}");
        assert!(
            !text.contains("makeStore") && !text.contains("functions grown"),
            "{text}"
        );
    }

    #[test]
    fn single_caller_helpers_only_in_files_that_existed() {
        let mut old = fc("src/store.js", Kind::Source, 12, 1, 200, false);
        let mut r = report();
        r.functions = vec![func("pad", FunctionStatus::New, 40, 4)];
        old.report = Some(r);
        let mut new = fc("scripts/probe.js", Kind::Source, 80, 0, 80, true);
        let mut r = report();
        let mut fwd = func("wrap", FunctionStatus::New, 30, 3);
        fwd.forwards_to = Some("fs.readFileSync".into());
        r.functions = vec![func("trim", FunctionStatus::New, 10, 4), fwd];
        new.report = Some(r);
        let files = vec![old, new];
        let mut sites = HashMap::new();
        sites.insert(
            "pad\0src/store.js:40".to_string(),
            vec!["src/store.js:90".to_string()],
        );
        sites.insert(
            "trim\0scripts/probe.js:10".to_string(),
            vec!["scripts/probe.js:60".to_string()],
        );
        let project = ProjectFacts {
            call_sites: Some(sites),
            ..Default::default()
        };
        let findings = compute(&files, &project);
        let text = render_with(files, findings);
        assert!(text.contains("  new helpers (2); inline one that only forwards or has a single caller\n    src/store.js:40  pad  4 lines, called only from src/store.js:90\n    scripts/probe.js:30  wrap  only forwards to fs.readFileSync"), "{text}");
        assert!(!text.contains("trim"), "{text}");
    }

    #[test]
    fn one_new_source_file() {
        let text = render(vec![fc("allocator.cjs", Kind::Source, 152, 0, 152, true)]);
        assert!(
            text.contains("  source files: 1 (allocator.cjs, 152 lines)"),
            "{text}"
        );
        assert!(!text.contains("holds"), "{text}");
    }

    #[test]
    fn removed_test_lines_skip_blanks_comments_and_imports() {
        let mut only_noise = fc("tests/test_a.py", Kind::Test, 3, 4, 50, false);
        only_noise.diff = Some(LineDiff {
            hunks: vec![Hunk {
                removed: vec![
                    (1, "import os".into()),
                    (2, "".into()),
                    (3, "# old note".into()),
                    (4, "from x import y".into()),
                ],
                added: vec![],
            }],
            ..Default::default()
        });
        let mut no_assert = fc("tests/test_b.js", Kind::Test, 1, 3, 50, false);
        no_assert.diff = Some(LineDiff {
            hunks: vec![Hunk {
                removed: vec![
                    (7, "  // setup".into()),
                    (8, "  const store = makeStore(dir);".into()),
                    (9, "  store.open();".into()),
                    (10, "  store.load();".into()),
                ],
                added: vec![],
            }],
            ..Default::default()
        });
        let mut asserts = fc("tests/test_c.py", Kind::Test, 1, 3, 50, false);
        asserts.diff = Some(LineDiff {
            hunks: vec![Hunk {
                removed: vec![
                    (20, "    data = load()".into()),
                    (21, "    self.assertTrue(data)".into()),
                ],
                added: vec![],
            }],
            ..Default::default()
        });
        let text = render(vec![only_noise, no_assert, asserts]);
        assert!(text.contains("  existing test lines removed or changed (2 files); each changed expectation needs evidence that the old one was wrong\n    tests/test_b.js:8  const store = makeStore(dir);\n    tests/test_b.js:9  store.open();\n    tests/test_c.py:21  self.assertTrue(data)\n    tests/test_c.py:20  data = load()"), "{text}");
        assert!(!text.contains("test_a.py:"), "{text}");
    }

    #[test]
    fn lists_are_capped_at_six() {
        let files: Vec<FileChange> = (0..8)
            .map(|i| fc(&format!("src/m{i}.go"), Kind::Source, 5, 0, 5, true))
            .collect();
        let text = render(files);
        assert!(text.contains("new files (8): src/m0.go 5 lines, src/m1.go 5 lines, src/m2.go 5 lines, src/m3.go 5 lines, src/m4.go 5 lines, src/m5.go 5 lines and 2 more"), "{text}");
    }

    #[test]
    fn messages() {
        let f = Facts {
            header: String::new(),
            message: Some("nothing to compare".into()),
            ..Default::default()
        };
        assert_eq!(text(&f), "nothing to compare");
        let f = Facts {
            header: "H".into(),
            ..Default::default()
        };
        assert_eq!(text(&f), "H\n  no changed files");
    }
}
