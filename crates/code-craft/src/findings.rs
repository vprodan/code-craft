// Owns the findings: what a change did, computed from the changed files and
// their syntax reports, with every threshold named. Pure: no files, no git.
// The text rules are in facts-format.md; render.rs prints what this computes.
use crate::classify::Kind;
use codecraft_syntax::{FileReport, FunctionStatus, Lang, Lines, ProtectionKind};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

pub const REWRITE_MIN_CODE_LINES: u32 = 8;
pub const REWRITE_MAX_KEPT_PERCENT: u32 = 40;
pub const GROWN_MIN_LENGTH: u32 = 80;
pub const GROWN_MIN_GROWTH: i64 = 25;
pub const NESTED_FUNCTIONS_MIN: u32 = 4;
pub const LONG_FUNCTION_LINES: u32 = 60;
pub const DEEP_NESTING: u32 = 5;
pub const SHARED_STATE_MIN: u32 = 8;
pub const BIG_NEW_FILE_LINES: u32 = 400;
pub const SMALL_NEW_FILE_LINES: u32 = 40;
pub const SMALL_NEW_FILES_MIN: usize = 3;
pub const REPEAT_MIN_PLACES: u32 = 3;
pub const REPEAT_MIN_CHARS: usize = 6;
pub const REPEAT_SHOWN: usize = 3;
pub const REPEAT_SIDE_CHARS: usize = 60;
pub const HELPER_MAX_LINES: u32 = 12;
pub const REMOVED_TEST_LINES_SHOWN: usize = 2;
pub const REMOVED_TEST_LINE_CHARS: usize = 80;
const HELPER_SKIP_NAMES: &[&str] = &["main", "constructor", "init", "__init__", "new", "deinit"];
const ASSERTION_WORDS: &[&str] = &["assert", "expect", "should", "xct", "require(", "check"];

/// One hunk of an in-process line diff: removed lines (old line numbers) and
/// added lines (new line numbers).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hunk {
    pub removed: Vec<(u32, String)>,
    pub added: Vec<(u32, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct LineDiff {
    pub added: Vec<Lines>,
    pub added_ignoring_space: Vec<Lines>,
    pub hunks: Vec<Hunk>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct FileChange {
    pub path: String,
    #[serde(skip)]
    pub raw: Vec<u8>,
    pub kind: Kind,
    pub added: Option<u32>,
    pub removed: Option<u32>,
    pub new: bool,
    pub deleted: bool,
    pub renamed_from: Option<String>,
    pub lines_now: Option<u32>,
    pub parsed: bool,
    /// Binary, too large, or not UTF-8: counted, never read.
    pub not_analysed: bool,
    #[serde(skip)]
    pub old_oid: Option<String>,
    #[serde(skip)]
    pub before: Option<String>,
    #[serde(skip)]
    pub after: Option<String>,
    #[serde(skip)]
    pub diff: Option<LineDiff>,
    #[serde(skip)]
    pub report: Option<FileReport>,
    #[serde(skip)]
    pub lang: Option<Lang>,
}

impl Default for Kind {
    fn default() -> Self {
        Kind::Other
    }
}

impl FileChange {
    pub fn is_existing_source(&self) -> bool {
        self.kind == Kind::Source && !self.new
    }
}

// --------------------------------------------------------------- the lists

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ProtectionItem {
    pub path: String,
    pub line: u32,
    pub kind: ProtectionKind,
    pub wraps_existing_lines: u32,
    pub function: Option<String>,
    pub construct: String,
    /// The wording printed for this item.
    pub description: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct RewriteItem {
    pub path: String,
    pub line: u32,
    pub name: String,
    pub kept_lines: u32,
    pub code_lines_before: u32,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct SignatureItem {
    pub path: String,
    pub line: u32,
    pub name: String,
    pub before: String,
    pub after: String,
    pub notes: Vec<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct GrownItem {
    pub path: String,
    pub line: u32,
    pub name: String,
    pub length: u32,
    pub growth: i64,
    /// Shown as a detail when at least NESTED_FUNCTIONS_MIN; not a trigger.
    pub nested_functions: Option<u32>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct RepeatedEdit {
    /// None for an insertion.
    pub old: Option<String>,
    pub new: String,
    pub places: u32,
    pub first: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct HelperItem {
    pub path: String,
    pub line: u32,
    pub name: String,
    pub forwards_to: Option<String>,
    pub length: u32,
    /// The single call site, `path:line`.
    pub called_from: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct LayeringItem {
    pub path: String,
    pub line: u32,
    pub source: String,
    pub target: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct NewCodeSummary {
    pub files: usize,
    pub lines: u32,
    pub largest_percent: u32,
    pub largest_path: String,
    pub largest_lines: u32,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct LongFunctionItem {
    pub path: String,
    pub line: u32,
    pub name: String,
    pub length: u32,
    pub nested_functions: Option<u32>,
    pub max_depth: Option<u32>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct SharedStateItem {
    pub path: String,
    pub lines: u32,
    pub functions: u32,
    pub shared_mutable_bindings: u32,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct FileSize {
    pub path: String,
    pub lines: u32,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct ProtectionCounts {
    pub error_handling: u32,
    pub guard: u32,
    pub fallback: u32,
    pub retry: u32,
    pub swallow: u32,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct TestsAdded {
    pub new_files: usize,
    pub new_file_lines: u32,
    pub lines_in_existing: u32,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ChangedTest {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    /// Removed lines shown: (old line number, text), assertion lines first.
    /// Blank, comment and import lines are not counted.
    pub removed_lines: Vec<(u32, String)>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct EditedDoc {
    pub path: String,
    pub added: Option<u32>,
    pub removed: Option<u32>,
    pub deleted: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Findings {
    pub protection_added: Vec<ProtectionItem>,
    pub functions_rewritten: Vec<RewriteItem>,
    pub signatures_changed: Vec<SignatureItem>,
    pub functions_grown: Vec<GrownItem>,
    pub repeated_edits: Vec<RepeatedEdit>,
    pub new_helpers: Vec<HelperItem>,
    pub layering_imports: Vec<LayeringItem>,
    pub import_cycles: Vec<Vec<String>>,
    pub new_code_summary: Option<NewCodeSummary>,
    pub long_functions: Vec<LongFunctionItem>,
    pub shared_state_files: Vec<SharedStateItem>,
    pub big_new_files: Vec<FileSize>,
    pub small_new_files: Vec<FileSize>,
    pub protection_in_new_code: ProtectionCounts,
    pub tests_added: TestsAdded,
    pub changed_tests: Vec<ChangedTest>,
    pub edited_docs: Vec<EditedDoc>,
}

impl Findings {
    /// True when some list in some section has entries.
    pub fn any_flag(&self) -> bool {
        !(self.protection_added.is_empty()
            && self.functions_rewritten.is_empty()
            && self.signatures_changed.is_empty()
            && self.functions_grown.is_empty()
            && self.repeated_edits.is_empty()
            && self.new_helpers.is_empty()
            && self.layering_imports.is_empty()
            && self.import_cycles.is_empty()
            && self.long_functions.is_empty()
            && self.shared_state_files.is_empty()
            && self.big_new_files.is_empty()
            && self.small_new_files.is_empty()
            && self.changed_tests.is_empty()
            && self.edited_docs.is_empty())
    }
}

/// Results of the parts that look beyond the changed files.
#[derive(Default)]
pub struct ProjectFacts {
    /// Call sites (`path:line`) per helper candidate name; None when skipped.
    pub call_sites: Option<HashMap<String, Vec<String>>>,
    pub layering: Vec<LayeringItem>,
    pub cycles: Vec<Vec<String>>,
}

// ----------------------------------------------------------------- compute

pub fn kind_rank(kind: ProtectionKind) -> u8 {
    match kind {
        ProtectionKind::Swallow => 0,
        ProtectionKind::ErrorHandling => 1,
        ProtectionKind::Guard => 2,
        ProtectionKind::Retry => 3,
        ProtectionKind::Fallback => 4,
    }
}

fn try_words(lang: Option<Lang>) -> &'static str {
    match lang {
        Some(Lang::Python) => "try/except",
        Some(Lang::Swift) => "do/catch",
        Some(Lang::JavaScript | Lang::TypeScript | Lang::Tsx | Lang::Go) => "try/catch",
        _ => "error handling",
    }
}

fn lines_were(n: u32) -> String {
    if n == 1 {
        "1 line that was already there".into()
    } else {
        format!("{n} lines that were already there")
    }
}

pub fn describe_protection(
    kind: ProtectionKind,
    wraps: u32,
    text: &str,
    lang: Option<Lang>,
) -> String {
    match kind {
        ProtectionKind::ErrorHandling if wraps > 0 => {
            format!("{} now around {}", try_words(lang), lines_were(wraps))
        }
        ProtectionKind::ErrorHandling => format!("error handling: {text}"),
        ProtectionKind::Guard if wraps > 0 => {
            format!("if now around {}: {text}", lines_were(wraps))
        }
        ProtectionKind::Guard => format!("guard: {text}"),
        ProtectionKind::Fallback => format!("fallback: {text}"),
        ProtectionKind::Retry => format!("retry: {text}"),
        ProtectionKind::Swallow => format!("swallowed error: {text}"),
    }
}

fn is_helper_name_skipped(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    HELPER_SKIP_NAMES.contains(&last)
        || last.starts_with("test")
        || (last.starts_with("__") && last.ends_with("__") && last.len() > 4)
}

/// Last segment of a qualified name: what a call site writes.
pub fn call_name(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// New functions that may be helpers: (file index, function index).
pub fn helper_candidates(files: &[FileChange]) -> Vec<(usize, usize)> {
    if !files.iter().any(|f| f.is_existing_source() && !f.deleted) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        if f.kind != Kind::Source {
            continue;
        }
        let Some(report) = &f.report else { continue };
        for (i, func) in report.functions.iter().enumerate() {
            if func.status == FunctionStatus::New && !is_helper_name_skipped(&func.name) {
                out.push((fi, i));
            }
        }
    }
    out
}

pub fn compute(files: &[FileChange], project: &ProjectFacts) -> Findings {
    let mut f = Findings::default();
    let mut protection_new = ProtectionCounts::default();

    for file in files {
        let Some(report) = &file.report else { continue };
        let existing = file.is_existing_source();
        if file.kind != Kind::Source {
            continue;
        }
        for p in &report.protection {
            if existing && !p.function_is_new {
                f.protection_added.push(ProtectionItem {
                    path: file.path.clone(),
                    line: p.lines.start,
                    kind: p.kind,
                    wraps_existing_lines: p.wraps_existing_lines,
                    function: p.function.clone(),
                    construct: p.text.clone(),
                    description: describe_protection(
                        p.kind,
                        p.wraps_existing_lines,
                        &p.text,
                        file.lang,
                    ),
                });
            } else if p.function_is_new || file.new {
                let c = &mut protection_new;
                match p.kind {
                    ProtectionKind::ErrorHandling => c.error_handling += 1,
                    ProtectionKind::Guard => c.guard += 1,
                    ProtectionKind::Fallback => c.fallback += 1,
                    ProtectionKind::Retry => c.retry += 1,
                    ProtectionKind::Swallow => c.swallow += 1,
                }
            }
        }
        for func in &report.functions {
            match func.status {
                FunctionStatus::Modified if existing => {
                    let code = func.code_lines_before.unwrap_or(0);
                    let kept = func.kept_lines.unwrap_or(0);
                    if code >= REWRITE_MIN_CODE_LINES
                        && kept * 100 / code.max(1) < REWRITE_MAX_KEPT_PERCENT
                    {
                        f.functions_rewritten.push(RewriteItem {
                            path: file.path.clone(),
                            line: func.lines.start,
                            name: func.name.clone(),
                            kept_lines: kept,
                            code_lines_before: code,
                        });
                    }
                    let growth =
                        func.length as i64 - func.length_before.unwrap_or(func.length) as i64;
                    if func.length >= GROWN_MIN_LENGTH && growth >= GROWN_MIN_GROWTH {
                        f.functions_grown.push(GrownItem {
                            path: file.path.clone(),
                            line: func.lines.start,
                            name: func.name.clone(),
                            length: func.length,
                            growth,
                            nested_functions: (func.nested_functions >= NESTED_FUNCTIONS_MIN)
                                .then_some(func.nested_functions),
                        });
                    }
                }
                FunctionStatus::New => {
                    let long = func.length >= LONG_FUNCTION_LINES;
                    let deep = func.max_depth >= DEEP_NESTING;
                    if long || deep {
                        f.long_functions.push(LongFunctionItem {
                            path: file.path.clone(),
                            line: func.lines.start,
                            name: func.name.clone(),
                            length: func.length,
                            nested_functions: (func.nested_functions >= NESTED_FUNCTIONS_MIN)
                                .then_some(func.nested_functions),
                            max_depth: deep.then_some(func.max_depth),
                        });
                    }
                }
                _ => {}
            }
        }
        if existing {
            for s in &report.signature_changes {
                let mut notes = Vec::new();
                let group = |pred: &dyn Fn(&codecraft_syntax::Param) -> bool| -> Vec<String> {
                    s.added_params
                        .iter()
                        .filter(|p| pred(p))
                        .map(|p| p.name.clone())
                        .collect()
                };
                let opt_bool = group(&|p| p.optional && p.boolean);
                let opt = group(&|p| p.optional && !p.boolean);
                let req = group(&|p| !p.optional);
                if !opt_bool.is_empty() {
                    notes.push(format!("new optional boolean: {}", opt_bool.join(", ")));
                }
                if !opt.is_empty() {
                    notes.push(format!("new optional: {}", opt.join(", ")));
                }
                if !req.is_empty() {
                    notes.push(format!("new: {}", req.join(", ")));
                }
                if !s.removed_params.is_empty() {
                    notes.push(format!("removed: {}", s.removed_params.join(", ")));
                }
                f.signatures_changed.push(SignatureItem {
                    path: file.path.clone(),
                    line: s.line,
                    name: s.name.clone(),
                    before: s.before.clone(),
                    after: s.after.clone(),
                    notes,
                });
            }
        }
        if file.new {
            if let Some(shape) = &report.shape {
                if shape.shared_mutable_bindings >= SHARED_STATE_MIN {
                    f.shared_state_files.push(SharedStateItem {
                        path: file.path.clone(),
                        lines: shape.lines,
                        functions: shape.functions,
                        shared_mutable_bindings: shape.shared_mutable_bindings,
                    });
                }
            }
        }
    }
    f.protection_added.sort_by(|a, b| {
        let key = |p: &ProtectionItem| {
            (
                p.wraps_existing_lines == 0,
                std::cmp::Reverse(p.wraps_existing_lines),
                kind_rank(p.kind),
                p.path.clone(),
                p.line,
            )
        };
        key(a).cmp(&key(b))
    });
    f.protection_in_new_code = protection_new;

    // New helpers.
    let call_sites = project.call_sites.as_ref();
    for (fi, i) in helper_candidates(files) {
        let file = &files[fi];
        let func = &file.report.as_ref().unwrap().functions[i];
        if let Some(target) = &func.forwards_to {
            f.new_helpers.push(HelperItem {
                path: file.path.clone(),
                line: func.lines.start,
                name: func.name.clone(),
                forwards_to: Some(target.clone()),
                length: func.length,
                called_from: None,
            });
        } else if func.length <= HELPER_MAX_LINES && !file.new {
            // A single caller counts only for helpers added to files that already existed.
            let sites = call_sites.and_then(|m| {
                m.get(&format!(
                    "{}\0{}:{}",
                    call_name(&func.name),
                    file.path,
                    func.lines.start
                ))
            });
            if let Some(sites) = sites {
                if sites.len() == 1 {
                    f.new_helpers.push(HelperItem {
                        path: file.path.clone(),
                        line: func.lines.start,
                        name: func.name.clone(),
                        forwards_to: None,
                        length: func.length,
                        called_from: Some(sites[0].clone()),
                    });
                }
            }
        }
    }
    f.layering_imports = project.layering.clone();
    f.import_cycles = project.cycles.clone();
    f.repeated_edits = repeated_edits(files);

    // New source files.
    let new_src: Vec<&FileChange> = files
        .iter()
        .filter(|c| c.kind == Kind::Source && c.new && !c.deleted)
        .collect();
    let changed_src = files.iter().filter(|c| c.kind == Kind::Source).count();
    if new_src.len() >= 2 || (!new_src.is_empty() && new_src.len() == changed_src) {
        let total: u32 = new_src.iter().map(|c| c.lines_now.unwrap_or(0)).sum();
        let largest = new_src
            .iter()
            .max_by(|a, b| {
                a.lines_now
                    .unwrap_or(0)
                    .cmp(&b.lines_now.unwrap_or(0))
                    .then(b.path.cmp(&a.path))
            })
            .unwrap();
        let n = largest.lines_now.unwrap_or(0);
        f.new_code_summary = Some(NewCodeSummary {
            files: new_src.len(),
            lines: total,
            largest_percent: if total > 0 {
                ((n as f64) * 100.0 / total as f64).round() as u32
            } else {
                0
            },
            largest_path: largest.path.clone(),
            largest_lines: n,
        });
    }
    for c in &new_src {
        let Some(n) = c.lines_now else { continue };
        if n > BIG_NEW_FILE_LINES {
            f.big_new_files.push(FileSize {
                path: c.path.clone(),
                lines: n,
            });
        }
    }
    let small: Vec<FileSize> = new_src
        .iter()
        .filter_map(|c| {
            c.lines_now
                .filter(|&n| n < SMALL_NEW_FILE_LINES)
                .map(|n| FileSize {
                    path: c.path.clone(),
                    lines: n,
                })
        })
        .collect();
    if small.len() >= SMALL_NEW_FILES_MIN {
        f.small_new_files = small;
    }

    // Tests and docs.
    for c in files.iter().filter(|c| c.kind == Kind::Test) {
        if c.new {
            f.tests_added.new_files += 1;
            f.tests_added.new_file_lines += c.added.unwrap_or(0);
        } else {
            f.tests_added.lines_in_existing += c.added.unwrap_or(0);
            if c.removed.unwrap_or(0) > 0 || c.deleted {
                // Without a line diff the file is listed with its counts.
                let removed_lines = removed_test_lines(c);
                if c.diff.is_some() && removed_lines.is_empty() {
                    continue;
                }
                f.changed_tests.push(ChangedTest {
                    path: c.path.clone(),
                    added: c.added.unwrap_or(0),
                    removed: c.removed.unwrap_or(0),
                    removed_lines,
                });
            }
        }
    }
    for c in files.iter().filter(|c| c.kind == Kind::Docs && !c.new) {
        if c.deleted || c.removed.unwrap_or(0) > 0 {
            f.edited_docs.push(EditedDoc {
                path: c.path.clone(),
                added: c.added,
                removed: c.removed,
                deleted: c.deleted,
            });
        }
    }
    f
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

fn is_comment_line(line: &str) -> bool {
    let t = line.trim_start();
    ["//", "#", "/*", "*", "--", "\"\"\"", "'''"]
        .iter()
        .any(|p| t.starts_with(p))
}

fn is_assertion_line(line: &str) -> bool {
    let lower = line.to_lowercase();
    ASSERTION_WORDS.iter().any(|w| lower.contains(w))
}

/// Removed lines of a test file that are not blank, comments or imports, at
/// most REMOVED_TEST_LINES_SHOWN of them, assertion lines first.
fn removed_test_lines(c: &FileChange) -> Vec<(u32, String)> {
    let Some(diff) = &c.diff else {
        return Vec::new();
    };
    let mut lines: Vec<&(u32, String)> = diff
        .hunks
        .iter()
        .flat_map(|h| h.removed.iter())
        .filter(|(_, text)| {
            !text.trim().is_empty() && !is_comment_line(text) && !is_import_line(text)
        })
        .collect();
    // Stable: assertion lines first, each group in file order.
    lines.sort_by_key(|(_, text)| !is_assertion_line(text));
    lines
        .into_iter()
        .take(REMOVED_TEST_LINES_SHOWN)
        .map(|(n, text)| (*n, truncate(text.trim(), REMOVED_TEST_LINE_CHARS)))
        .collect()
}

// ------------------------------------------------- the same edit in places

/// Tokens of a line as byte ranges: identifiers, numbers, strings, or single
/// punctuation characters.
pub fn tokenize(s: &str) -> Vec<(usize, usize)> {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let end_of = |i: usize| chars.get(i).map_or(s.len(), |c| c.0);
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let (start, c) = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        if c.is_alphabetic() || c == '_' || c == '$' {
            while j < chars.len()
                && (chars[j].1.is_alphanumeric() || chars[j].1 == '_' || chars[j].1 == '$')
            {
                j += 1;
            }
        } else if c.is_ascii_digit() {
            while j < chars.len()
                && (chars[j].1.is_alphanumeric() || chars[j].1 == '_' || chars[j].1 == '.')
            {
                j += 1;
            }
        } else if c == '"' || c == '\'' || c == '`' {
            while j < chars.len() && chars[j].1 != c {
                if chars[j].1 == '\\' {
                    j += 1;
                }
                j += 1;
            }
            j = (j + 1).min(chars.len());
        }
        out.push((start, end_of(j)));
        i = j;
    }
    out
}

/// What is left of a replaced line once the common token prefix and suffix are gone.
pub fn strip_common(old: &str, new: &str) -> (String, String) {
    let a = tokenize(old);
    let b = tokenize(new);
    let text = |s: &str, r: (usize, usize)| s[r.0..r.1].to_string();
    let mut p = 0;
    while p < a.len() && p < b.len() && text(old, a[p]) == text(new, b[p]) {
        p += 1;
    }
    let mut q = 0;
    while q < a.len() - p
        && q < b.len() - p
        && text(old, a[a.len() - 1 - q]) == text(new, b[b.len() - 1 - q])
    {
        q += 1;
    }
    let slice = |s: &str, t: &[(usize, usize)]| {
        if p >= t.len() - q {
            String::new()
        } else {
            s[t[p].0..t[t.len() - 1 - q].1].to_string()
        }
    };
    (slice(old, &a), slice(new, &b))
}

fn is_import_line(line: &str) -> bool {
    let t = line.trim_start();
    [
        "import ",
        "from ",
        "#include",
        "#import",
        "@import",
        "use ",
        "using ",
        "require(",
        "extern crate ",
    ]
    .iter()
    .any(|p| t.starts_with(p))
        || (t.starts_with("export ") && t.contains(" from "))
        || ((t.starts_with("const ") || t.starts_with("let ") || t.starts_with("var "))
            && t.contains("require("))
}

/// Words that do not make a repeated edit a finding on their own.
const NOT_IDENTIFIERS: &[&str] = &[
    "return",
    "break",
    "continue",
    "else",
    "pass",
    "throw",
    "raise",
    "try",
    "await",
    "yield",
    "let",
    "var",
    "const",
    "if",
    "guard",
    "for",
    "while",
    "in",
    "do",
    "catch",
    "except",
    "finally",
    "nil",
    "null",
    "None",
    "undefined",
    "true",
    "false",
    "True",
    "False",
    "self",
    "this",
];

/// Identifiers in `s` that are not keywords or literals, and whether one of
/// them is called.
fn identifiers(s: &str) -> (usize, bool) {
    let toks: Vec<&str> = tokenize(s).into_iter().map(|(a, b)| &s[a..b]).collect();
    let mut count = 0;
    let mut call = false;
    for (i, t) in toks.iter().enumerate() {
        let first = t.chars().next().unwrap_or(' ');
        if (first.is_alphabetic() || first == '_' || first == '$') && !NOT_IDENTIFIERS.contains(t) {
            count += 1;
            if toks.get(i + 1) == Some(&"(") {
                call = true;
            }
        }
    }
    (count, call)
}

/// A whole added line: two identifiers, or one and a call.
fn line_worth_reporting(line: &str) -> bool {
    let (n, call) = identifiers(line);
    line.chars().count() >= REPEAT_MIN_CHARS && (n >= 2 || (n == 1 && call))
}

/// A replaced or inserted fragment: at least one identifier.
fn fragment_worth_reporting(old: &str, new: &str) -> bool {
    old.chars().count().max(new.chars().count()) >= REPEAT_MIN_CHARS
        && identifiers(old).0 + identifiers(new).0 >= 1
}

pub fn repeated_edits(files: &[FileChange]) -> Vec<RepeatedEdit> {
    // (old, new) -> (places, first location)
    let mut seen: BTreeMap<(Option<String>, String), (u32, (String, u32))> = BTreeMap::new();
    let mut note = |key: (Option<String>, String), path: &str, line: u32| {
        let entry = seen.entry(key).or_insert((0, (path.to_string(), line)));
        entry.0 += 1;
        if (path.to_string(), line) < entry.1 {
            entry.1 = (path.to_string(), line);
        }
    };
    for file in files
        .iter()
        .filter(|f| f.kind == Kind::Source && !f.new && !f.deleted)
    {
        let Some(diff) = &file.diff else { continue };
        for hunk in &diff.hunks {
            if !hunk.removed.is_empty() && hunk.removed.len() == hunk.added.len() {
                for ((_, old_line), (n, new_line)) in hunk.removed.iter().zip(&hunk.added) {
                    if is_import_line(old_line) || is_import_line(new_line) {
                        continue;
                    }
                    let (old, new) = strip_common(old_line, new_line);
                    if new.is_empty() || !fragment_worth_reporting(&old, &new) {
                        continue;
                    }
                    let key = if old.is_empty() {
                        (None, new)
                    } else {
                        (Some(old), new)
                    };
                    note(key, &file.path, *n);
                }
            } else {
                for (n, line) in &hunk.added {
                    let t = line.trim();
                    if t.is_empty() || is_import_line(t) || !line_worth_reporting(t) {
                        continue;
                    }
                    note((None, t.to_string()), &file.path, *n);
                }
            }
        }
    }
    let mut out: Vec<RepeatedEdit> = seen
        .into_iter()
        .filter(|(_, (places, _))| *places >= REPEAT_MIN_PLACES)
        .map(|((old, new), (places, (path, line)))| RepeatedEdit {
            old: old.map(|o| truncate(&o, REPEAT_SIDE_CHARS)),
            new: truncate(&new, REPEAT_SIDE_CHARS),
            places,
            first: format!("{path}:{line}"),
        })
        .collect();
    out.sort_by(|a, b| b.places.cmp(&a.places).then(a.first.cmp(&b.first)));
    out.truncate(REPEAT_SHOWN);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_common_tokens() {
        assert_eq!(
            strip_common("try? fm.removeItem(at: url)", "try remove(at: url)"),
            ("? fm.removeItem".to_string(), "remove".to_string())
        );
        assert_eq!(
            strip_common("if a:", "if a and not launched:"),
            (String::new(), "and not launched".to_string())
        );
        assert_eq!(
            strip_common("x = \"a b\"", "x = \"a c\""),
            ("\"a b\"".to_string(), "\"a c\"".to_string())
        );
    }

    #[test]
    fn tokens_of_strings_and_numbers() {
        let s = "f(1.5, 'x y')";
        let t: Vec<&str> = tokenize(s).iter().map(|r| &s[r.0..r.1]).collect();
        assert_eq!(t, vec!["f", "(", "1.5", ",", "'x y'", ")"]);
    }
}
