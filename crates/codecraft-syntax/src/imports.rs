//! Import statements for JavaScript, TypeScript, Tsx and Python.

use tree_sitter::{Node, Tree};

use crate::scan::string_content;
use crate::tree::*;
use crate::Import;

pub(crate) fn collect(fam: Fam, tree: &Tree, src: &str) -> Vec<Import> {
    let mut out = Vec::new();
    match fam {
        Fam::Js => walk(tree.root_node(), |n, enter| {
            if enter {
                js_import(n, src, &mut out);
            }
        }),
        Fam::Py => walk(tree.root_node(), |n, enter| {
            if enter {
                py_import(n, src, &mut out);
            }
        }),
        _ => {}
    }
    out
}

fn make(line: u32, source: String, names: Vec<String>) -> Import {
    let relative = source.starts_with('.');
    Import {
        line,
        source,
        names,
        relative,
    }
}

fn js_import(n: Node, src: &str, out: &mut Vec<Import>) {
    match n.kind() {
        "import_statement" | "export_statement" => {
            if let Some(s) = field(n, "source") {
                if s.kind() == "string" {
                    out.push(make(first_line(n), string_content(txt(s, src)), Vec::new()));
                }
            }
        }
        "call_expression" => {
            let Some(f) = field(n, "function") else {
                return;
            };
            let is_req =
                (f.kind() == "identifier" && txt(f, src) == "require") || f.kind() == "import";
            if !is_req {
                return;
            }
            let Some(args) = field(n, "arguments") else {
                return;
            };
            let a = named(args);
            if a.len() == 1 && a[0].kind() == "string" {
                out.push(make(
                    first_line(n),
                    string_content(txt(a[0], src)),
                    Vec::new(),
                ));
            }
        }
        _ => {}
    }
}

fn py_import(n: Node, src: &str, out: &mut Vec<Import>) {
    match n.kind() {
        "import_statement" => {
            let mut c = n.walk();
            let names: Vec<Node> = n.children_by_field_name("name", &mut c).collect();
            for nm in names {
                let module = if nm.kind() == "aliased_import" {
                    field(nm, "name").unwrap_or(nm)
                } else {
                    nm
                };
                out.push(make(first_line(n), collapse(txt(module, src)), Vec::new()));
            }
        }
        "import_from_statement" | "future_import_statement" => {
            let source = if n.kind() == "future_import_statement" {
                "__future__".to_string()
            } else {
                match field(n, "module_name") {
                    Some(m) => collapse(txt(m, src)).replace(' ', ""),
                    None => return,
                }
            };
            let mut names = Vec::new();
            let mut c = n.walk();
            for nm in n.children_by_field_name("name", &mut c) {
                let x = if nm.kind() == "aliased_import" {
                    field(nm, "name").unwrap_or(nm)
                } else {
                    nm
                };
                names.push(collapse(txt(x, src)));
            }
            if child_of_kind(n, "wildcard_import").is_some() {
                names.push("*".to_string());
            }
            out.push(make(first_line(n), source, names));
        }
        _ => {}
    }
}
