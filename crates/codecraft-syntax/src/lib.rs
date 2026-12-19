//! codecraft-syntax: what a change did to one source file, read from its syntax tree.
//!
//! Pure library: no file, git, process or environment access. The caller passes text and
//! line ranges; this crate returns findings with exact lines. Lines are 1-based.
//!
//! This file is the contract between the two crates. Keep these names, fields and meanings.
//! Private helpers, extra derives and extra *private* fields behind constructors are free.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

mod imports;
mod protect;
mod scan;
mod tree;

#[cfg(test)]
mod tests;

use tree::{count_lines, fam, split_lines, Fam};

/// Languages this crate parses. Anything else is not analysed (the caller reports line counts only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    JavaScript, // .js .jsx .mjs .cjs
    TypeScript, // .ts .mts .cts
    Tsx,        // .tsx
    Python,     // .py .pyi
    Rust,       // .rs
    Swift,      // .swift
    Go,         // .go
}

/// The language for a path, chosen by its extension (case-insensitive). None when not parsed.
pub fn lang_for_path(path: &str) -> Option<Lang> {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (_, ext) = file.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "js" | "jsx" | "mjs" | "cjs" => Some(Lang::JavaScript),
        "ts" | "mts" | "cts" => Some(Lang::TypeScript),
        "tsx" => Some(Lang::Tsx),
        "py" | "pyi" => Some(Lang::Python),
        "rs" => Some(Lang::Rust),
        "swift" => Some(Lang::Swift),
        "go" => Some(Lang::Go),
        _ => None,
    }
}

/// A 1-based, inclusive range of lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Lines {
    pub start: u32,
    pub end: u32,
}

/// One file before and after the change.
pub struct FileInput<'a> {
    pub lang: Lang,
    /// Text when the task began. None when the file is new.
    pub before: Option<&'a str>,
    /// Text now. None when the file was deleted.
    pub after: Option<&'a str>,
    /// Lines of `after` that a line diff (`git diff -U0`) marks as added or changed.
    /// For a new file: every line.
    pub added: &'a [Lines],
    /// The same from a diff that ignores whitespace (`git diff -w -U0`). A line that is in
    /// `added` but not in here was only re-indented: its content existed before.
    pub added_ignoring_space: &'a [Lines],
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileReport {
    /// False when the text could not be parsed well enough to trust: the grammar failed to
    /// load, or syntax errors cover more than a fifth of the lines. All lists are then empty
    /// and `shape` is None.
    pub parsed: bool,
    /// Protective constructs that this change introduced (see `Protection`).
    pub protection: Vec<Protection>,
    /// Every function that is new, deleted, or whose text changed. Unchanged functions are absent.
    pub functions: Vec<FunctionChange>,
    /// Functions present before and after whose parameter list changed.
    pub signature_changes: Vec<SignatureChange>,
    /// Shape of `after`. None when the file was deleted.
    pub shape: Option<FileShape>,
    /// Imports in `after` whose source was not imported anywhere in `before`.
    pub added_imports: Vec<Import>,
}

/// Analyse one changed file.
pub fn analyze(input: &FileInput) -> FileReport {
    analyze_inner(input).unwrap_or_else(FileReport::unparsed)
}

impl FileReport {
    fn unparsed() -> FileReport {
        FileReport {
            parsed: false,
            protection: Vec::new(),
            functions: Vec::new(),
            signature_changes: Vec::new(),
            shape: None,
            added_imports: Vec::new(),
        }
    }
}

/// Line membership for a list of ranges.
struct LineSet(Vec<bool>);

impl LineSet {
    fn new(ranges: &[Lines], lines: usize) -> LineSet {
        let mut v = vec![false; lines + 2];
        for r in ranges {
            let s = r.start.max(1) as usize;
            let e = (r.end as usize).min(lines + 1);
            for i in s..=e {
                if i < v.len() {
                    v[i] = true;
                }
            }
        }
        LineSet(v)
    }
    fn has(&self, line: u32) -> bool {
        self.0.get(line as usize).copied().unwrap_or(false)
    }
}

fn analyze_inner(input: &FileInput) -> Option<FileReport> {
    let fam = fam(input.lang);
    let before_tree = match input.before {
        Some(t) => Some(tree::parse(input.lang, t)?),
        None => None,
    };
    let after_tree = match input.after {
        Some(t) => Some(tree::parse(input.lang, t)?),
        None => None,
    };
    let before_src = input.before.unwrap_or("");
    let after_src = input.after.unwrap_or("");
    let before = before_tree
        .as_ref()
        .map(|t| scan::scan(fam, t, before_src, true));
    let after = after_tree
        .as_ref()
        .map(|t| scan::scan(fam, t, after_src, true));
    let empty = scan::Scan {
        funcs: Vec::new(),
        prots: Vec::new(),
        shared: 0,
    };
    let b = before.as_ref().unwrap_or(&empty);
    let a = after.as_ref().unwrap_or(&empty);

    // Pair functions by qualified name, in order of appearance.
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, f) in b.funcs.iter().enumerate() {
        by_name.entry(f.qual.as_str()).or_default().push(i);
    }
    let mut used: HashMap<&str, usize> = HashMap::new();
    let mut pair: Vec<Option<usize>> = Vec::with_capacity(a.funcs.len());
    for f in &a.funcs {
        let k = used.entry(f.qual.as_str()).or_insert(0);
        let p = by_name
            .get(f.qual.as_str())
            .and_then(|v| v.get(*k))
            .copied();
        *k += 1;
        pair.push(p);
    }
    let paired: HashSet<usize> = pair.iter().flatten().copied().collect();
    let file_is_new = input.before.is_none();

    let mut functions = Vec::new();
    let mut signature_changes = Vec::new();
    for (i, f) in a.funcs.iter().enumerate() {
        let length = f.end - f.start + 1;
        match pair[i] {
            None => functions.push(FunctionChange {
                name: f.qual.clone(),
                status: FunctionStatus::New,
                lines: Lines {
                    start: f.start,
                    end: f.end,
                },
                length,
                length_before: None,
                code_lines_before: None,
                kept_lines: None,
                max_depth: f.max_depth,
                nested_functions: f.nested,
                nested_functions_before: None,
                forwards_to: f.forwards_to.clone(),
            }),
            Some(j) => {
                let old = &b.funcs[j];
                if old.norm != f.norm {
                    functions.push(FunctionChange {
                        name: f.qual.clone(),
                        status: FunctionStatus::Modified,
                        lines: Lines {
                            start: f.start,
                            end: f.end,
                        },
                        length,
                        length_before: Some(old.end - old.start + 1),
                        code_lines_before: Some(old.code.len() as u32),
                        kept_lines: Some(multiset_common(&old.code, &f.code)),
                        max_depth: f.max_depth,
                        nested_functions: f.nested,
                        nested_functions_before: Some(old.nested),
                        forwards_to: None,
                    });
                }
                if old.params_key != f.params_key {
                    let old_names: HashSet<&str> =
                        old.params.iter().map(|p| p.name.as_str()).collect();
                    let new_names: HashSet<&str> =
                        f.params.iter().map(|p| p.name.as_str()).collect();
                    signature_changes.push(SignatureChange {
                        name: f.qual.clone(),
                        line: f.start,
                        before: tree::clip(shown_signature(old, f, true), 120),
                        after: tree::clip(shown_signature(old, f, false), 120),
                        added_params: f
                            .params
                            .iter()
                            .filter(|p| !old_names.contains(p.name.as_str()))
                            .map(|p| Param {
                                name: p.name.clone(),
                                optional: p.optional,
                                boolean: p.boolean,
                            })
                            .collect(),
                        removed_params: old
                            .params
                            .iter()
                            .filter(|p| !new_names.contains(p.name.as_str()))
                            .map(|p| p.name.clone())
                            .collect(),
                    });
                }
            }
        }
    }
    for (j, f) in b.funcs.iter().enumerate() {
        if !paired.contains(&j) {
            functions.push(FunctionChange {
                name: f.qual.clone(),
                status: FunctionStatus::Deleted,
                lines: Lines {
                    start: f.start,
                    end: f.end,
                },
                length: f.end - f.start + 1,
                length_before: None,
                code_lines_before: None,
                kept_lines: None,
                max_depth: f.max_depth,
                nested_functions: f.nested,
                nested_functions_before: None,
                forwards_to: None,
            });
        }
    }

    // Protection.
    let after_lines = split_lines(after_src);
    let before_lines = split_lines(before_src);
    let protection = protect::select(&protect::Inputs {
        fam,
        after: a,
        before: b,
        pair: &pair,
        file_is_new,
        after_lines: &after_lines,
        before_lines: &before_lines,
        added_ignoring_space: input.added_ignoring_space,
    });

    let shape = input.after.map(|t| FileShape {
        lines: count_lines(t) as u32,
        functions: a.funcs.len() as u32,
        shared_mutable_bindings: if fam == Fam::Js { a.shared } else { 0 },
    });

    // Imports.
    let mut added_imports = Vec::new();
    if let Some(at) = after_tree.as_ref() {
        let added = LineSet::new(input.added, after_lines.len());
        let old = before_tree
            .as_ref()
            .map(|t| imports::collect(fam, t, before_src))
            .unwrap_or_default();
        let old_sources: HashSet<&str> = old
            .iter()
            .filter(|i| i.names.is_empty())
            .map(|i| i.source.as_str())
            .collect();
        let old_pairs: HashSet<(&str, &str)> = old
            .iter()
            .flat_map(|i| i.names.iter().map(move |n| (i.source.as_str(), n.as_str())))
            .collect();
        for imp in imports::collect(fam, at, after_src) {
            if !file_is_new && !added.has(imp.line) {
                continue;
            }
            if imp.names.is_empty() {
                if !old_sources.contains(imp.source.as_str())
                    && !old.iter().any(|o| o.source == imp.source)
                {
                    added_imports.push(imp);
                }
            } else {
                let fresh: Vec<String> = imp
                    .names
                    .iter()
                    .filter(|n| !old_pairs.contains(&(imp.source.as_str(), n.as_str())))
                    .cloned()
                    .collect();
                if !fresh.is_empty() {
                    added_imports.push(Import {
                        names: fresh,
                        ..imp
                    });
                }
            }
        }
    }

    Some(FileReport {
        parsed: true,
        protection,
        functions,
        signature_changes,
        shape,
        added_imports,
    })
}

/// The parameter list, with the return type only when the return type changed.
fn shown_signature<'a>(old: &'a scan::Func, new: &'a scan::Func, want_old: bool) -> &'a str {
    let ret = |f: &'a scan::Func| {
        f.sig
            .strip_prefix(f.params_key.as_str())
            .unwrap_or("")
            .trim()
    };
    let f = if want_old { old } else { new };
    if ret(old) == ret(new) {
        &f.params_key
    } else {
        &f.sig
    }
}

/// Size of the multiset intersection.
fn multiset_common(a: &[String], b: &[String]) -> u32 {
    let mut counts: HashMap<&str, i64> = HashMap::new();
    for l in a {
        *counts.entry(l.as_str()).or_insert(0) += 1;
    }
    let mut n = 0;
    for l in b {
        if let Some(c) = counts.get_mut(l.as_str()) {
            if *c > 0 {
                *c -= 1;
                n += 1;
            }
        }
    }
    n
}

/// Every import in one file, for walking the project's import graph.
/// JavaScript, TypeScript, Tsx and Python only; an empty list for the other languages.
pub fn imports(lang: Lang, text: &str) -> Vec<Import> {
    let fam = fam(lang);
    if !matches!(fam, Fam::Js | Fam::Py) {
        return Vec::new();
    }
    match tree::parse(lang, text) {
        Some(t) => imports::collect(fam, &t, text),
        None => Vec::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionKind {
    /// try/catch, try/except, do/catch, a `.catch(...)` handler with a body, recover().
    ErrorHandling,
    /// A guard clause (an `if` without `else`, or `guard ... else`, whose body only exits:
    /// return, throw, raise, continue, break), or an `if` without `else` placed around code
    /// that was already there.
    Guard,
    /// A default that replaces a missing value: `??`, `||`/`or` with a literal on the right,
    /// optional chaining, `.get(key, default)`, `getattr(a, b, default)`, `try?` used as a
    /// value, `unwrap_or*`.
    Fallback,
    /// Waiting or repeating: sleep, setTimeout, delay, and calls or declarations whose name
    /// contains "retry" or "backoff".
    Retry,
    /// An error that is dropped: an empty catch/except body (comments, `pass` or `...` only),
    /// `.catch(() => {})`, `contextlib.suppress`, `try?` as a statement or assigned to `_`,
    /// Rust `let _ = call(..)` and statement-level `.ok()`, Go assignment of a call to blanks only.
    Swallow,
}

/// A protective construct whose first line is new in this change
/// (its first line is in `added_ignoring_space`; in a new file, every construct).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Protection {
    pub kind: ProtectionKind,
    /// Extent of the whole construct in `after`.
    pub lines: Lines,
    /// Qualified name of the enclosing function. None at file level.
    pub function: Option<String>,
    /// True when the enclosing function did not exist in `before` (always true in a new file,
    /// false at file level of an existing file).
    pub function_is_new: bool,
    /// Code lines inside the protected block (the try body, the `if` body, the do body) that
    /// are not in `added_ignoring_space`: code that was already there and is now wrapped.
    /// 0 for constructs that hold only new code and for kinds without a block.
    pub wraps_existing_lines: u32,
    /// First line of the construct, trimmed, at most 100 characters.
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FunctionStatus {
    New,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FunctionChange {
    /// Qualified name: enclosing named scopes joined with '.', for example `Store.save`,
    /// `run.findGap`, `Memory.alloc`. See the naming rules in the worker brief.
    pub name: String,
    pub status: FunctionStatus,
    /// The whole definition. In `after` for New and Modified, in `before` for Deleted.
    pub lines: Lines,
    /// Number of lines of the definition (`lines.end - lines.start + 1`).
    pub length: u32,
    /// Modified only: length of the old definition.
    pub length_before: Option<u32>,
    /// Modified only: code lines in the old definition (see "code line" in the brief).
    pub code_lines_before: Option<u32>,
    /// Modified only: how many of those old code lines are still in the new definition
    /// (multiset intersection of trimmed code lines).
    pub kept_lines: Option<u32>,
    /// Deepest nesting of control-flow blocks inside this function, not counting the bodies
    /// of functions defined inside it. A function with no control flow has depth 0.
    pub max_depth: u32,
    /// Named functions defined inside this one, at any depth.
    pub nested_functions: u32,
    /// Modified only: the same count in the old definition.
    pub nested_functions_before: Option<u32>,
    /// New only: set when the body is a single statement that passes the parameters on to
    /// one call. The callee as written, at most 60 characters.
    pub forwards_to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SignatureChange {
    pub name: String,
    /// Line of the definition in `after`.
    pub line: u32,
    /// Parameter lists as written (with the return type when one is written), whitespace
    /// collapsed to one line, at most 120 characters each.
    pub before: String,
    pub after: String,
    pub added_params: Vec<Param>,
    pub removed_params: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Param {
    pub name: String,
    /// Has a default value, or is marked optional by the language (`x?: T`, `Option<T>`).
    pub optional: bool,
    /// Typed as a boolean, or has a boolean literal as its default.
    pub boolean: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileShape {
    pub lines: u32,
    /// All function definitions in the file that have a name (see naming rules).
    pub functions: u32,
    /// JavaScript, TypeScript and Tsx: `let` and `var` bindings at module level, or directly
    /// inside a top-level wrapper function that is called on the spot. 0 for other languages.
    pub shared_mutable_bindings: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Import {
    pub line: u32,
    /// The module as written, without quotes: "./store.js", "../core/dates", "node:fs",
    /// "snapkeep.catalog", "." or "..core" for Python relative imports.
    pub source: String,
    /// Python `from X import a, b`: ["a", "b"]. Empty otherwise.
    pub names: Vec<String>,
    /// Starts with "." (a path relative to the importing file).
    pub relative: bool,
}
