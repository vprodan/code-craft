// Owns the facts that look beyond the changed files: call sites of new helpers
// across the workspace, resolving imports to workspace files, imports against
// the layering, and import cycles introduced by the change. Each part has a
// file limit and a time budget, and reports when it ran out.
use crate::classify::{classify, Kind};
use crate::findings::{call_name, FileChange, LayeringItem};
use crate::git::{self, Odb};
use crate::snapshot::{lossy, os, Workspace};
use codecraft_syntax::{Import, Lang};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

pub const CALL_SITE_MAX_FILES: usize = 2000;
pub const CALL_SITE_MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const CALL_SITE_BUDGET: Duration = Duration::from_secs(1);
pub const GRAPH_MAX_FILES: usize = 1500;
pub const GRAPH_BUDGET: Duration = Duration::from_secs(1);
pub const CYCLE_MAX_FILES: usize = 6;
const JS_EXTENSIONS: &[&str] = &[".js", ".mjs", ".cjs", ".ts", ".tsx", ".jsx", ".mts", ".cts"];
const CORE_DIRS: &[&str] = &[
    "core", "domain", "model", "models", "logic", "engine", "kernel",
];
const EDGE_DIRS: &[&str] = &[
    "ui",
    "view",
    "views",
    "components",
    "pages",
    "screens",
    "cli",
    "cmd",
    "server",
    "routes",
    "handlers",
    "controllers",
    "http",
    "api",
    "storage",
    "db",
    "database",
    "persistence",
    "net",
    "network",
    "infra",
    "infrastructure",
    "adapters",
];

/// Key under which call sites of a candidate are reported: name, then its definition.
pub fn candidate_key(name: &str, path: &str, line: u32) -> String {
    format!("{}\0{path}:{line}", call_name(name))
}

fn workspace_files(ws: &Workspace) -> Vec<Vec<u8>> {
    if ws.is_git() {
        let raw = git::run(
            &ws.root,
            Odb::Repo,
            [
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
            None,
        );
        let mut files: Vec<Vec<u8>> = raw
            .map(|r| git::split_z(&r).into_iter().map(|p| p.to_vec()).collect())
            .unwrap_or_default();
        files.dedup();
        return files;
    }
    crate::snapshot::dir_snapshot(&ws.root)
        .raw
        .into_values()
        .collect()
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// True when the text before an identifier ends with a definition keyword.
fn is_definition(before: &[u8]) -> bool {
    let trimmed = before
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(&before[..0], |e| &before[..=e]);
    let start = trimmed
        .iter()
        .rposition(|&b| !is_ident(b))
        .map_or(0, |i| i + 1);
    let word = &trimmed[start..];
    start < before.len() && matches!(word, b"def" | b"function" | b"func" | b"fn" | b"fun")
}

/// Call sites (`path:line`) of each candidate, or None if a scan limit was reached.
/// Candidates: (qualified name, defining path, first line, last line).
pub fn call_sites(
    ws: &Workspace,
    candidates: &[(String, String, u32, u32)],
) -> Option<HashMap<String, Vec<String>>> {
    if candidates.is_empty() {
        return Some(HashMap::new());
    }
    let started = Instant::now();
    let mut by_name: HashMap<&str, Vec<&(String, String, u32, u32)>> = HashMap::new();
    for c in candidates {
        by_name.entry(call_name(&c.0)).or_default().push(c);
    }
    let mut out: HashMap<String, Vec<String>> = candidates
        .iter()
        .map(|c| (candidate_key(&c.0, &c.1, c.2), Vec::new()))
        .collect();
    let files: Vec<Vec<u8>> = workspace_files(ws)
        .into_iter()
        .filter(|p| matches!(classify(&lossy(p)), Kind::Source | Kind::Test))
        .take(CALL_SITE_MAX_FILES + 1)
        .collect();
    if files.len() > CALL_SITE_MAX_FILES {
        return None;
    }
    for raw in files {
        if started.elapsed() > CALL_SITE_BUDGET {
            return None;
        }
        let full = ws.root.join(os(&raw));
        if fs::metadata(&full).map_or(true, |m| !m.is_file() || m.len() > CALL_SITE_MAX_FILE_BYTES)
        {
            continue;
        }
        let Some(data) = crate::safefs::read_file(&full, CALL_SITE_MAX_FILE_BYTES) else {
            continue;
        };
        let path = lossy(&raw);
        let mut line = 1u32;
        for (i, &b) in data.iter().enumerate() {
            if b == b'\n' {
                line += 1;
                continue;
            }
            if b != b'(' {
                continue;
            }
            let mut end = i;
            while end > 0 && matches!(data[end - 1], b' ' | b'\t') {
                end -= 1;
            }
            let mut s = end;
            while s > 0 && is_ident(data[s - 1]) {
                s -= 1;
            }
            if s == end {
                continue;
            }
            let Ok(name) = std::str::from_utf8(&data[s..end]) else {
                continue;
            };
            if is_definition(&data[..s]) {
                continue; // `def name(`: a definition, perhaps of another function with this name
            }
            let Some(cands) = by_name.get(name) else {
                continue;
            };
            for c in cands {
                if c.1 == path && line >= c.2 && line <= c.3 {
                    continue; // the definition itself
                }
                out.get_mut(&candidate_key(&c.0, &c.1, c.2))
                    .unwrap()
                    .push(format!("{path}:{line}"));
            }
        }
    }
    Some(out)
}

// ----------------------------------------------------------------- imports

fn parent(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

fn join(dir: &str, rel: &str) -> String {
    if dir.is_empty() {
        rel.to_string()
    } else {
        format!("{dir}/{rel}")
    }
}

/// Lexical normalisation; None when it leaves the workspace.
fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

fn is_file(root: &Path, rel: &str) -> bool {
    !rel.is_empty() && root.join(rel).is_file()
}

pub fn is_graph_lang(lang: Option<Lang>) -> bool {
    matches!(
        lang,
        Some(Lang::JavaScript | Lang::TypeScript | Lang::Tsx | Lang::Python)
    )
}

/// Workspace files an import refers to (relative paths), per the resolution rules.
pub fn resolve(root: &Path, importer: &str, lang: Lang, imp: &Import) -> Vec<String> {
    match lang {
        Lang::Python => resolve_python(root, importer, imp),
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => resolve_js(root, importer, &imp.source)
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

fn resolve_js(root: &Path, importer: &str, source: &str) -> Option<String> {
    if !(source.starts_with("./") || source.starts_with("../")) {
        return None;
    }
    let base = normalize(&join(parent(importer), source))?;
    let mut tries = vec![base.clone()];
    tries.extend(JS_EXTENSIONS.iter().map(|e| format!("{base}{e}")));
    tries.extend(JS_EXTENSIONS.iter().map(|e| format!("{base}/index{e}")));
    if let Some(stem) = base.strip_suffix(".js") {
        tries.push(format!("{stem}.ts"));
        tries.push(format!("{stem}.tsx"));
    }
    tries.into_iter().find(|p| is_file(root, p))
}

fn resolve_python(root: &Path, importer: &str, imp: &Import) -> Vec<String> {
    let source = imp.source.as_str();
    let module_dir = if source.starts_with('.') {
        let dots = source.chars().take_while(|&c| c == '.').count();
        let mut dir = parent(importer).to_string();
        for _ in 1..dots {
            match normalize(&join(&dir, "..")) {
                Some(d) => dir = d,
                None => return Vec::new(),
            }
        }
        let rest = &source[dots..];
        if rest.is_empty() {
            dir
        } else {
            join(&dir, &rest.replace('.', "/"))
        }
    } else {
        let first = source.split('.').next().unwrap_or("");
        let at = |base: &str| {
            let p = join(base, first);
            root.join(&p).is_dir() || is_file(root, &format!("{p}.py"))
        };
        let base = if at("") {
            ""
        } else if at("src") {
            "src"
        } else {
            return Vec::new();
        };
        join(base, &source.replace('.', "/"))
    };
    let mut found = Vec::new();
    for name in &imp.names {
        for candidate in [
            format!("{module_dir}/{name}.py"),
            format!("{module_dir}/{name}/__init__.py"),
        ] {
            if let Some(c) = normalize(&candidate).filter(|c| is_file(root, c)) {
                found.push(c);
                break;
            }
        }
    }
    if found.is_empty() {
        for candidate in [
            format!("{module_dir}.py"),
            format!("{module_dir}/__init__.py"),
        ] {
            if let Some(c) = normalize(&candidate).filter(|c| is_file(root, c)) {
                found.push(c);
                break;
            }
        }
    }
    found.retain(|f| f != importer);
    found
}

fn dirs_of(path: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    parts
}

pub fn against_layering(importer: &str, target: &str) -> bool {
    let from = dirs_of(importer);
    let to = dirs_of(target);
    from.iter().any(|d| CORE_DIRS.contains(d))
        && !from.iter().any(|d| EDGE_DIRS.contains(d))
        && to.iter().any(|d| EDGE_DIRS.contains(d))
}

/// Added imports with their resolved targets: (importer, line, source, target).
pub fn added_edges(root: &Path, files: &[FileChange]) -> Vec<(String, u32, String, String)> {
    let mut out = Vec::new();
    for f in files
        .iter()
        .filter(|f| f.kind == Kind::Source && !f.deleted && is_graph_lang(f.lang))
    {
        let Some(report) = &f.report else { continue };
        for imp in &report.added_imports {
            for target in resolve(root, &f.path, f.lang.unwrap(), imp) {
                out.push((f.path.clone(), imp.line, imp.source.clone(), target));
            }
        }
    }
    out
}

pub fn layering(edges: &[(String, u32, String, String)]) -> Vec<LayeringItem> {
    edges
        .iter()
        .filter(|(from, _, _, to)| against_layering(from, to))
        .map(|(from, line, source, to)| LayeringItem {
            path: from.clone(),
            line: *line,
            source: source.clone(),
            target: to.clone(),
        })
        .collect()
}

struct Graph<'a> {
    root: &'a Path,
    edges: HashMap<String, Vec<String>>,
    started: Instant,
    exhausted: bool,
}

impl Graph<'_> {
    fn neighbours(&mut self, file: &str) -> Vec<String> {
        if let Some(n) = self.edges.get(file) {
            return n.clone();
        }
        if self.edges.len() >= GRAPH_MAX_FILES || self.started.elapsed() > GRAPH_BUDGET {
            self.exhausted = true;
            return Vec::new();
        }
        let lang = codecraft_syntax::lang_for_path(file);
        let mut out = Vec::new();
        if is_graph_lang(lang) {
            let data =
                crate::safefs::read_file(&self.root.join(file), crate::facts::MAX_PARSE_BYTES);
            if let Some(text) = data.and_then(|d| String::from_utf8(d).ok()) {
                for imp in codecraft_syntax::imports(lang.unwrap(), &text) {
                    out.extend(resolve(self.root, file, lang.unwrap(), &imp));
                }
            }
        }
        out.sort();
        out.dedup();
        self.edges.insert(file.to_string(), out.clone());
        out
    }

    /// Shortest path from `from` to `to` with at most `max_edges` edges.
    fn path(&mut self, from: &str, to: &str, max_edges: usize) -> Option<Vec<String>> {
        let mut prev: HashMap<String, String> = HashMap::new();
        let mut seen: HashSet<String> = HashSet::from([from.to_string()]);
        let mut queue = VecDeque::from([(from.to_string(), 0usize)]);
        while let Some((node, dist)) = queue.pop_front() {
            if node == to {
                let mut path = vec![node.clone()];
                let mut cur = node;
                while let Some(p) = prev.get(&cur) {
                    path.push(p.clone());
                    cur = p.clone();
                }
                path.reverse();
                return Some(path);
            }
            if dist == max_edges {
                continue;
            }
            for next in self.neighbours(&node) {
                if seen.insert(next.clone()) {
                    prev.insert(next.clone(), node.clone());
                    queue.push_back((next, dist + 1));
                }
            }
        }
        None
    }
}

/// Cycles of at most CYCLE_MAX_FILES files that contain an added import,
/// shortest first. The flag is true when the graph budget ran out.
pub fn cycles(root: &Path, edges: &[(String, u32, String, String)]) -> (Vec<Vec<String>>, bool) {
    let mut graph = Graph {
        root,
        edges: HashMap::new(),
        started: Instant::now(),
        exhausted: false,
    };
    let mut found: Vec<Vec<String>> = Vec::new();
    let mut canonical: BTreeSet<Vec<String>> = BTreeSet::new();
    for (from, _, _, to) in edges {
        if let Some(path) = graph.path(to, from, CYCLE_MAX_FILES - 1) {
            let mut cycle = vec![from.clone()];
            cycle.extend(path.into_iter().take_while(|n| n != from));
            if cycle.len() > CYCLE_MAX_FILES {
                continue;
            }
            let min = cycle
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.cmp(b.1))
                .map(|(i, _)| i)
                .unwrap_or(0);
            let mut rotated = cycle[min..].to_vec();
            rotated.extend_from_slice(&cycle[..min]);
            if canonical.insert(rotated) {
                found.push(cycle);
            }
        }
    }
    found.sort_by_key(|c| c.len());
    (found, graph.exhausted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layering_rule() {
        assert!(against_layering(
            "src/core/tasks.js",
            "src/storage/file-store.js"
        ));
        assert!(!against_layering(
            "src/core/ui/x.js",
            "src/storage/file-store.js"
        ));
        assert!(!against_layering("src/app.js", "src/storage/file-store.js"));
        assert!(!against_layering("src/core/a.js", "src/core/b.js"));
    }

    #[test]
    fn definitions_are_not_call_sites() {
        assert!(is_definition(b"\ndef "));
        assert!(is_definition(b"  async function "));
        assert!(is_definition(b"func "));
        assert!(!is_definition(b"x = "));
        assert!(!is_definition(b"undef "));
        assert!(!is_definition(b""));
    }

    #[test]
    fn normalizing() {
        assert_eq!(normalize("src/a/../b.js").as_deref(), Some("src/b.js"));
        assert_eq!(normalize("../x"), None);
    }
}
