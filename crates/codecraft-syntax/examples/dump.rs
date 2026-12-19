//! `cargo run --example dump -- --lang <ext> [--before FILE] [--after FILE]`
//!
//! Prints the FileReport as JSON. `added` and `added_ignoring_space` come from a simple
//! line diff (Myers) of the two texts; the second ignores all whitespace like `git diff -w`.

use codecraft_syntax::{analyze, lang_for_path, FileInput, Lines};
use similar::{capture_diff_slices, Algorithm, DiffOp};

fn added_lines(before: &[String], after: &[String]) -> Vec<Lines> {
    let mut out: Vec<Lines> = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, before, after) {
        let r = match op {
            DiffOp::Insert {
                new_index, new_len, ..
            } => new_index..new_index + new_len,
            DiffOp::Replace {
                new_index, new_len, ..
            } => new_index..new_index + new_len,
            _ => continue,
        };
        if r.is_empty() {
            continue;
        }
        let (s, e) = (r.start as u32 + 1, r.end as u32);
        match out.last_mut() {
            Some(l) if l.end + 1 >= s => l.end = e,
            _ => out.push(Lines { start: s, end: e }),
        }
    }
    out
}

fn lines(t: &str, ignore_space: bool) -> Vec<String> {
    let mut v: Vec<String> = t
        .split('\n')
        .map(|l| {
            if ignore_space {
                l.chars().filter(|c| !c.is_whitespace()).collect()
            } else {
                l.strip_suffix('\r').unwrap_or(l).to_string()
            }
        })
        .collect();
    if t.ends_with('\n') {
        v.pop();
    }
    v
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut lang = None;
    let mut before = None;
    let mut after = None;
    let mut i = 0;
    while i < args.len() {
        let v = args.get(i + 1).cloned();
        match args[i].as_str() {
            "--lang" => lang = v,
            "--before" => before = v,
            "--after" => after = v,
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
        i += 2;
    }
    let lang = lang
        .and_then(|l| lang_for_path(&format!("x.{l}")))
        .unwrap_or_else(|| {
            eprintln!("usage: dump --lang <ext> [--before FILE] [--after FILE]");
            std::process::exit(2);
        });
    let read = |p: Option<String>| {
        p.map(|p| {
            let bytes = std::fs::read(&p).unwrap_or_else(|e| {
                eprintln!("{p}: {e}");
                std::process::exit(1);
            });
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let before = read(before);
    let after = read(after);
    let a = after.as_deref().unwrap_or("");
    let (added, added_ws) = match &before {
        None => {
            let n = lines(a, false).len() as u32;
            let all = if n == 0 {
                vec![]
            } else {
                vec![Lines { start: 1, end: n }]
            };
            (all.clone(), all)
        }
        Some(b) => (
            added_lines(&lines(b, false), &lines(a, false)),
            added_lines(&lines(b, true), &lines(a, true)),
        ),
    };
    let report = analyze(&FileInput {
        lang,
        before: before.as_deref(),
        after: after.as_deref(),
        added: &added,
        added_ignoring_space: &added_ws,
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
