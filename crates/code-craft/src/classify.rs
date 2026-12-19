// Owns what kind of file a path is (source, test, docs, other) and how its
// lines are counted. Generated and minified files are "other" and never parsed.
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Source,
    Test,
    Docs,
    Other,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Source => "source",
            Kind::Test => "tests",
            Kind::Docs => "docs",
            Kind::Other => "other",
        }
    }
}

const SOURCE_EXTENSIONS: &[&str] = &[
    ".py", ".pyi", ".pyx", ".js", ".jsx", ".mjs", ".cjs", ".ts", ".tsx", ".mts", ".cts", ".vue",
    ".svelte", ".swift", ".m", ".mm", ".c", ".h", ".cc", ".cpp", ".cxx", ".hh", ".hpp", ".hxx",
    ".cs", ".fs", ".java", ".kt", ".kts", ".scala", ".groovy", ".go", ".rs", ".rb", ".php", ".pl",
    ".pm", ".lua", ".r", ".jl", ".dart", ".ex", ".exs", ".erl", ".hrl", ".clj", ".cljs", ".hs",
    ".ml", ".mli", ".elm", ".zig", ".nim", ".cr", ".sol", ".sh", ".bash", ".zsh", ".fish", ".ps1",
    ".sql",
];
const DOC_EXTENSIONS: &[&str] = &[".md", ".markdown", ".rst", ".adoc"];
const TEST_DIRS: &[&str] = &["test", "tests", "__tests__", "spec"];
const DOC_DIRS: &[&str] = &["doc", "docs"];
/// `.txt` files with these stems are docs anywhere.
const TXT_DOC_STEMS: &[&str] = &[
    "readme",
    "changelog",
    "changes",
    "history",
    "notes",
    "contributing",
    "authors",
    "todo",
    "license",
    "copying",
];
const GENERATED_SUFFIXES: &[&str] = &[".min.js", ".min.css", ".bundle.js", ".map"];
const LOCK_FILES: &[&str] = &[
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "Cargo.lock",
    "poetry.lock",
    "uv.lock",
    "Package.resolved",
    "go.sum",
];
/// A source file with a line longer than this is treated as generated.
pub const MAX_SOURCE_LINE_CHARS: usize = 2000;

/// Extension as Python's os.path.splitext sees it: leading dots do not count.
pub fn extension(name: &str) -> &str {
    let trimmed = name.trim_start_matches('.');
    match trimmed.rfind('.') {
        Some(i) => &trimmed[i..],
        None => "",
    }
}

fn is_test_name(name: &str) -> bool {
    let ext = extension(name);
    let stem = &name[..name.len() - ext.len()];
    if name.starts_with("test_") && name.ends_with(".py") {
        return true;
    }
    !ext.is_empty()
        && (stem.ends_with("_test") || stem.ends_with(".test") || stem.ends_with(".spec"))
}

/// Kind of a path from its name alone.
pub fn classify(path: &str) -> Kind {
    let parts: Vec<&str> = path.split('/').collect();
    let (name, dirs) = parts
        .split_last()
        .map(|(n, d)| (*n, d))
        .unwrap_or(("", &[]));
    let lower = name.to_lowercase();
    if LOCK_FILES.contains(&name) || GENERATED_SUFFIXES.iter().any(|s| lower.ends_with(s)) {
        return Kind::Other;
    }
    let ext = extension(name).to_lowercase();
    let is_source_ext = SOURCE_EXTENSIONS.contains(&ext.as_str());
    let in_dirs = |set: &[&str]| dirs.iter().any(|d| set.contains(d));
    if is_source_ext && (is_test_name(name) || in_dirs(TEST_DIRS)) {
        return Kind::Test;
    }
    if DOC_EXTENSIONS.contains(&ext.as_str()) || in_dirs(DOC_DIRS) {
        return Kind::Docs;
    }
    if ext == ".txt" {
        let stem = lower[..lower.len() - ext.len()].to_string();
        return if TXT_DOC_STEMS.contains(&stem.as_str()) {
            Kind::Docs
        } else {
            Kind::Other
        };
    }
    if is_source_ext {
        return Kind::Source;
    }
    Kind::Other
}

/// Kind with the content taken into account: a source file with a very long
/// line is generated or minified.
pub fn classify_text(path: &str, text: Option<&[u8]>) -> Kind {
    let kind = classify(path);
    if kind == Kind::Source {
        if let Some(text) = text {
            if has_long_line(text) {
                return Kind::Other;
            }
        }
    }
    kind
}

pub fn has_long_line(text: &[u8]) -> bool {
    text.split(|&b| b == b'\n').any(|l| {
        l.len() > MAX_SOURCE_LINE_CHARS
            && String::from_utf8_lossy(l).chars().count() > MAX_SOURCE_LINE_CHARS
    })
}

/// Lines as git counts them: newlines, plus one for an unterminated last line.
pub fn count_lines(text: &[u8]) -> u32 {
    let n = text.iter().filter(|&&b| b == b'\n').count() as u32;
    if !text.is_empty() && !text.ends_with(b"\n") {
        n + 1
    } else {
        n
    }
}

/// Text when it looks like text: no NUL in the first 8000 bytes.
pub fn is_binary(data: &[u8]) -> bool {
    data[..data.len().min(8000)].contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests() {
        for p in [
            "tests/test_app.py",
            "test_app.py",
            "pkg/app_test.go",
            "src/app.test.ts",
            "src/app.spec.js",
            "spec/models/user_spec.rb",
            "src/__tests__/a.jsx",
            "test/Helper.java",
        ] {
            assert_eq!(classify(p), Kind::Test, "{p}");
        }
    }

    #[test]
    fn docs() {
        for p in [
            "README.md",
            "docs/guide.rst",
            "notes.txt",
            "docs/conf.py",
            "CHANGES.markdown",
            "manual.adoc",
            "doc/x.txt",
            "LICENSE.txt",
            "readme.TXT",
        ] {
            assert_eq!(classify(p), Kind::Docs, "{p}");
        }
    }

    #[test]
    fn source() {
        for p in [
            "src/app.py",
            "web/index.tsx",
            "App/View.swift",
            "db/001.sql",
            "scripts/run.sh",
            "cmd/main.go",
            "lib/a.rb",
            "src/lib.rs",
        ] {
            assert_eq!(classify(p), Kind::Source, "{p}");
        }
    }

    #[test]
    fn other() {
        for p in [
            "package.json",
            "config.yaml",
            "Makefile",
            "tests/fixtures/data.json",
            "src/app.test.ts.snap",
            "assets/logo.png",
            "CMakeLists.txt",
            "requirements.txt",
            "dist/app.min.js",
            "a.bundle.js",
            "app.js.map",
            "package-lock.json",
            "Cargo.lock",
            "go.sum",
            "Package.resolved",
            "x.min.css",
        ] {
            assert_eq!(classify(p), Kind::Other, "{p}");
        }
    }

    #[test]
    fn minified_source_is_other() {
        let long = format!("var a={};\n", "1".repeat(2001));
        assert_eq!(
            classify_text("src/a.js", Some(long.as_bytes())),
            Kind::Other
        );
        assert_eq!(
            classify_text("src/a.js", Some(b"var a = 1;\n")),
            Kind::Source
        );
    }

    #[test]
    fn line_counts_like_git() {
        assert_eq!(count_lines(b""), 0);
        assert_eq!(count_lines(b"a"), 1);
        assert_eq!(count_lines(b"a\n"), 1);
        assert_eq!(count_lines(b"a\r\nb"), 2);
        assert_eq!(count_lines("a\u{2028}b\n".as_bytes()), 1);
        assert_eq!(count_lines(b"a\x0cb\n"), 1);
    }
}
