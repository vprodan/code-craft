//! Parsing and small tree and text helpers shared by the scanners.

use tree_sitter::{Language, Node, Parser, Tree};

use crate::Lang;

/// Texts larger than this are not analysed.
pub(crate) const MAX_BYTES: usize = 1_000_000;

/// Grammar families: TypeScript and Tsx share the JavaScript tables.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Fam {
    Js,
    Py,
    Rs,
    Swift,
    Go,
}

pub(crate) fn fam(lang: Lang) -> Fam {
    match lang {
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => Fam::Js,
        Lang::Python => Fam::Py,
        Lang::Rust => Fam::Rs,
        Lang::Swift => Fam::Swift,
        Lang::Go => Fam::Go,
    }
}

fn language(lang: Lang) -> Language {
    match lang {
        Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
        Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        Lang::Python => tree_sitter_python::LANGUAGE.into(),
        Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
        Lang::Swift => tree_sitter_swift::LANGUAGE.into(),
        Lang::Go => tree_sitter_go::LANGUAGE.into(),
    }
}

/// Parse `text`. None when the text is too large, the grammar does not load, or syntax
/// errors cover more than a fifth of the lines.
pub(crate) fn parse(lang: Lang, text: &str) -> Option<Tree> {
    if text.len() > MAX_BYTES {
        return None;
    }
    let mut parser = Parser::new();
    parser.set_language(&language(lang)).ok()?;
    let tree = parser.parse(text, None)?;
    let root = tree.root_node();
    if root.has_error() {
        let lines = count_lines(text).max(1);
        if error_lines(root, lines) * 5 > lines {
            return None;
        }
    }
    Some(tree)
}

/// Number of lines covered by ERROR or MISSING nodes.
fn error_lines(root: Node, lines: usize) -> usize {
    let mut marked = vec![false; lines + 1];
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.is_error() {
            let s = n.start_position().row;
            let e = n.end_position().row;
            for row in s..=e.min(lines) {
                marked[row.min(lines)] = true;
            }
        } else if n.is_missing() {
            marked[n.start_position().row.min(lines)] = true;
        } else if n.has_error() {
            let mut c = n.walk();
            for child in n.children(&mut c) {
                stack.push(child);
            }
        }
    }
    marked.iter().filter(|m| **m).count()
}

/// Lines in a text: 0 for empty text, a final line without newline counts.
pub(crate) fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let n = text.bytes().filter(|b| *b == b'\n').count();
    if text.ends_with('\n') {
        n
    } else {
        n + 1
    }
}

/// The lines of a text without line terminators (CRLF handled).
pub(crate) fn split_lines(text: &str) -> Vec<&str> {
    let mut v: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    if text.ends_with('\n') {
        v.pop();
    }
    v
}

/// Depth-first walk without recursion: `f(node, true)` on entry, `f(node, false)` on exit.
pub(crate) fn walk<'t>(root: Node<'t>, mut f: impl FnMut(Node<'t>, bool)) {
    let mut c = root.walk();
    'outer: loop {
        f(c.node(), true);
        if c.goto_first_child() {
            continue;
        }
        f(c.node(), false);
        loop {
            if c.goto_next_sibling() {
                continue 'outer;
            }
            if !c.goto_parent() {
                return;
            }
            f(c.node(), false);
        }
    }
}

pub(crate) fn txt<'a>(n: Node, src: &'a str) -> &'a str {
    src.get(n.byte_range()).unwrap_or("")
}

/// First line (1-based).
pub(crate) fn first_line(n: Node) -> u32 {
    n.start_position().row as u32 + 1
}

/// Last line (1-based) of the last token in `n`, so trailing whitespace a node may
/// include is not counted.
pub(crate) fn last_line(n: Node) -> u32 {
    let mut cur = n;
    loop {
        let k = cur.child_count();
        if k == 0 {
            break;
        }
        match cur.child((k - 1) as u32) {
            Some(c) => cur = c,
            None => break,
        }
    }
    let end = cur.end_position();
    let start = cur.start_position();
    let line = if end.column == 0 && end.row > start.row {
        end.row as u32
    } else {
        end.row as u32 + 1
    };
    line.max(first_line(n))
}

pub(crate) fn is_comment(n: Node) -> bool {
    n.is_extra() || n.kind().contains("comment")
}

/// Named children that are not comments.
pub(crate) fn named<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c)
        .filter(|k| !is_comment(*k))
        .collect()
}

/// All children with their field names.
pub(crate) fn fields<'t>(n: Node<'t>) -> Vec<(Option<&'t str>, Node<'t>)> {
    let mut out = Vec::new();
    let mut c = n.walk();
    if c.goto_first_child() {
        loop {
            out.push((c.field_name(), c.node()));
            if !c.goto_next_sibling() {
                break;
            }
        }
    }
    out
}

pub(crate) fn field<'t>(n: Node<'t>, name: &str) -> Option<Node<'t>> {
    n.child_by_field_name(name)
}

/// Is `child` the node in `parent`'s field `name`?
pub(crate) fn is_field(parent: Node, name: &str, child: Node) -> bool {
    let mut c = parent.walk();
    let found = parent
        .children_by_field_name(name, &mut c)
        .any(|k| k.id() == child.id());
    found
}

pub(crate) fn child_of_kind<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut c = n.walk();
    let found = n.children(&mut c).find(|k| k.kind() == kind);
    found
}

/// Is this a code line: trimmed, it has a letter or digit and does not start with a
/// comment marker.
pub(crate) fn is_code_line(line: &str, fam: Fam) -> bool {
    let t = line.trim();
    if !t.chars().any(|c| c.is_alphanumeric()) {
        return false;
    }
    match fam {
        Fam::Py => !t.starts_with('#'),
        _ => {
            if t.starts_with("//") || t.starts_with("/*") || t.starts_with("*/") {
                return false;
            }
            if let Some(rest) = t.strip_prefix('*') {
                // JSDoc-style continuation: "* text"; "*ptr = x" stays code.
                if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
                    return false;
                }
            }
            true
        }
    }
}

/// Collapse every run of whitespace to one space and trim.
pub(crate) fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// At most `n` characters.
pub(crate) fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}
