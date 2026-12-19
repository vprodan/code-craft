//! Per-language fixtures. `added` and `added_ignoring_space` come from a line diff of the
//! fixture texts (the second ignores all whitespace, like `git diff -w`).

use similar::{capture_diff_slices, Algorithm, DiffOp};

use crate::*;
use ProtectionKind::*;

fn diff_lines(before: &str, after: &str, ignore_space: bool) -> Vec<Lines> {
    let norm = |t: &str| -> Vec<String> {
        split_lines(t)
            .iter()
            .map(|l| {
                if ignore_space {
                    l.chars().filter(|c| !c.is_whitespace()).collect()
                } else {
                    l.to_string()
                }
            })
            .collect()
    };
    let (b, a) = (norm(before), norm(after));
    let mut out: Vec<Lines> = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, &b, &a) {
        let (i, n) = match op {
            DiffOp::Insert {
                new_index, new_len, ..
            }
            | DiffOp::Replace {
                new_index, new_len, ..
            } => (new_index, new_len),
            _ => continue,
        };
        if n > 0 {
            out.push(Lines {
                start: i as u32 + 1,
                end: (i + n) as u32,
            });
        }
    }
    out
}

fn run(lang: Lang, before: Option<&str>, after: &str) -> FileReport {
    let (added, ws) = match before {
        None => {
            let n = split_lines(after).len() as u32;
            let all = if n == 0 {
                vec![]
            } else {
                vec![Lines { start: 1, end: n }]
            };
            (all.clone(), all)
        }
        Some(b) => (diff_lines(b, after, false), diff_lines(b, after, true)),
    };
    let r = analyze(&FileInput {
        lang,
        before,
        after: Some(after),
        added: &added,
        added_ignoring_space: &ws,
    });
    assert!(r.parsed, "not parsed");
    r
}

/// (kind, first line, wraps)
fn prots(r: &FileReport) -> Vec<(ProtectionKind, u32, u32)> {
    r.protection
        .iter()
        .map(|p| (p.kind, p.lines.start, p.wraps_existing_lines))
        .collect()
}

fn func<'a>(r: &'a FileReport, name: &str) -> &'a FunctionChange {
    r.functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| {
            panic!(
                "no {name} in {:?}",
                r.functions.iter().map(|f| &f.name).collect::<Vec<_>>()
            )
        })
}

fn names(r: &FileReport) -> Vec<&str> {
    r.functions.iter().map(|f| f.name.as_str()).collect()
}

// ------------------------------------------------------------------ general

#[test]
fn lang_by_extension() {
    assert_eq!(lang_for_path("a/b/App.CJS"), Some(Lang::JavaScript));
    assert_eq!(lang_for_path("x.mts"), Some(Lang::TypeScript));
    assert_eq!(lang_for_path("x.tsx"), Some(Lang::Tsx));
    assert_eq!(lang_for_path("x.pyi"), Some(Lang::Python));
    assert_eq!(lang_for_path("x.rs"), Some(Lang::Rust));
    assert_eq!(lang_for_path("x.swift"), Some(Lang::Swift));
    assert_eq!(lang_for_path("x.go"), Some(Lang::Go));
    assert_eq!(lang_for_path("Makefile"), None);
    assert_eq!(lang_for_path("x.kt"), None);
}

#[test]
fn odd_inputs_do_not_panic() {
    let texts = [
        "",
        "\n\n",
        "// only a comment\n/* and another */\n",
        "# only a comment\n",
        "function f(a) {\r\n  if (!a) return;\r\n  return a;\r\n}\r\n",
        "x = \"\u{FFFD}\u{FFFD}\"\n",
        "))))(((( }}} {{{",
    ];
    for lang in [
        Lang::JavaScript,
        Lang::TypeScript,
        Lang::Tsx,
        Lang::Python,
        Lang::Rust,
        Lang::Swift,
        Lang::Go,
    ] {
        for t in texts {
            let r = analyze(&FileInput {
                lang,
                before: Some(t),
                after: Some(t),
                added: &[],
                added_ignoring_space: &[],
            });
            assert!(r.functions.is_empty() || r.parsed);
            let _ = imports(lang, t);
        }
        let r = analyze(&FileInput {
            lang,
            before: None,
            after: None,
            added: &[],
            added_ignoring_space: &[],
        });
        assert!(r.shape.is_none());
    }
    // Garbage is not parsed.
    let r = analyze(&FileInput {
        lang: Lang::Python,
        before: None,
        after: Some("))))(((( }}} {{{\n@@@ ???\n"),
        added: &[Lines { start: 1, end: 2 }],
        added_ignoring_space: &[Lines { start: 1, end: 2 }],
    });
    assert!(!r.parsed && r.shape.is_none() && r.protection.is_empty());
}

#[test]
fn crlf_lines() {
    let r = run(
        Lang::JavaScript,
        None,
        "function f(a) {\r\n  if (!a) return;\r\n  return a;\r\n}\r\n",
    );
    assert_eq!(prots(&r), vec![(Guard, 2, 0)]);
    assert_eq!(func(&r, "f").lines, Lines { start: 1, end: 4 });
    assert_eq!(r.shape.as_ref().unwrap().lines, 4);
}

#[test]
fn deep_nesting_does_not_overflow() {
    let mut js = String::from("function f(a) {\n");
    for _ in 0..3000 {
        js.push_str("if (a) {\n");
    }
    js.push_str("g();\n");
    for _ in 0..3000 {
        js.push_str("}\n");
    }
    js.push_str("}\n");
    let r = run(Lang::JavaScript, None, &js);
    assert_eq!(func(&r, "f").max_depth, 3000);

    let mut py = String::new();
    for i in 0..300 {
        py.push_str(&format!("{}def f{}():\n", "    ".repeat(i), i));
    }
    py.push_str(&format!("{}pass\n", "    ".repeat(300)));
    let r = run(Lang::Python, None, &py);
    assert_eq!(r.shape.as_ref().unwrap().functions, 300);
    assert_eq!(func(&r, "f0").nested_functions, 299);
}

#[test]
fn large_files_are_fast() {
    use std::time::Instant;
    let limit = if cfg!(debug_assertions) { 15.0 } else { 1.0 };

    // One line of about 900 KB.
    let unit = "function f(a){if(!a)return 0;var x=a??1;try{g(a)}catch(e){}return x+1}";
    let mut one = String::new();
    while one.len() < 900_000 {
        one.push_str(unit);
    }
    let t = Instant::now();
    let r = run(Lang::JavaScript, None, &one);
    let a = t.elapsed().as_secs_f64();
    assert!(r.shape.unwrap().functions > 10_000);
    let t = Instant::now();
    let r = run(Lang::JavaScript, Some(&one[..one.len() - unit.len()]), &one);
    let b = t.elapsed().as_secs_f64();
    assert!(r.parsed);

    // 20,000 lines.
    let mut many = String::new();
    for i in 0..2500 {
        many.push_str(&format!(
            "def f{i}(a, b=None):\n    if not a:\n        return b or []\n    try:\n        x = g(a)\n    except OSError:\n        pass\n    return x\n"
        ));
    }
    let before: String = many.replace("        pass\n", "        raise\n");
    let t = Instant::now();
    let r = run(Lang::Python, Some(&before), &many);
    let c = t.elapsed().as_secs_f64();
    assert_eq!(r.shape.unwrap().lines, 20_000);
    eprintln!("timing: 900 KB line new {a:.3}s, modified {b:.3}s; 20,000 lines {c:.3}s");
    assert!(a < limit && b < limit && c < limit, "{a} {b} {c}");

    // Over 1 MB: not analysed.
    let big = "x".repeat(1_000_001);
    let r = analyze(&FileInput {
        lang: Lang::JavaScript,
        before: None,
        after: Some(&big),
        added: &[],
        added_ignoring_space: &[],
    });
    assert!(!r.parsed);
}

// ------------------------------------------------------------------ JavaScript

#[test]
fn js_try_around_reindented_code() {
    let before = "function load(p) {\n  const t = read(p);\n  return parse(t);\n}\n";
    let after = "function load(p) {\n  try {\n    const t = read(p);\n    return parse(t);\n  } catch (e) {\n    log(e);\n  }\n}\n";
    // Explicit ranges: lines 3-4 changed only by indentation.
    let added = [Lines { start: 2, end: 7 }];
    let ws = [Lines { start: 2, end: 2 }, Lines { start: 5, end: 7 }];
    let r = analyze(&FileInput {
        lang: Lang::JavaScript,
        before: Some(before),
        after: Some(after),
        added: &added,
        added_ignoring_space: &ws,
    });
    assert_eq!(prots(&r), vec![(ErrorHandling, 2, 2)]);
    let p = &r.protection[0];
    assert_eq!(p.function.as_deref(), Some("load"));
    assert!(!p.function_is_new);
    assert_eq!(p.text, "try {");
    assert_eq!(p.lines, Lines { start: 2, end: 7 });
    // The same through the diff helper.
    assert_eq!(
        prots(&run(Lang::JavaScript, Some(before), after)),
        vec![(ErrorHandling, 2, 2)]
    );
}

#[test]
fn js_guard_and_wrapping_if() {
    let before = "function f(a) {\n  use(a);\n  return a.b;\n}\n";
    let after = "function f(a) {\n  if (!a) return null;\n  if (a.ok) {\n    use(a);\n  }\n  return a.b;\n}\n";
    assert_eq!(
        prots(&run(Lang::JavaScript, Some(before), after)),
        vec![(Guard, 2, 0), (Guard, 3, 1)]
    );
    // An if with else, an else-if, and an if around new code are not guards.
    let after2 = "function f(a) {\n  if (!a) { return null; } else { use(a); }\n  if (a.x) { g(); }\n  return a.b;\n}\n";
    assert!(prots(&run(Lang::JavaScript, Some(before), after2)).is_empty());
}

#[test]
fn js_fallback_and_negatives() {
    let r = run(
        Lang::JavaScript,
        Some("function f(a) {\n  return 1;\n}\n"),
        "function f(a) {\n  const x = a ?? 1;\n  const y = a || 'd';\n  const z = a || b;\n  const w = a?.b?.c;\n  return 1;\n}\n",
    );
    assert_eq!(
        prots(&r),
        vec![(Fallback, 2, 0), (Fallback, 3, 0), (Fallback, 5, 0)]
    );
}

#[test]
fn js_swallow_and_lookalikes() {
    let before = "function f() {\n  g();\n}\n";
    let after = "function f() {\n  try {\n    g();\n  } catch (e) {\n    // ignore\n  }\n  p.catch(() => {});\n  q.catch(e => { log(e); });\n}\n";
    let r = run(Lang::JavaScript, Some(before), after);
    assert_eq!(
        prots(&r),
        vec![(Swallow, 4, 1), (Swallow, 7, 0), (ErrorHandling, 8, 0)]
    );
    // `try` inside a string or a comment is nothing.
    let after2 = "function f() {\n  const s = \"try { g() } catch (e) {}\"; // try { } catch {}\n  g();\n}\n";
    assert!(prots(&run(Lang::JavaScript, Some(before), after2)).is_empty());
}

#[test]
fn js_retry() {
    let r = run(
        Lang::JavaScript,
        Some("async function f() {\n  return g();\n}\n"),
        "async function f() {\n  const maxRetries = 3;\n  await sleep(100);\n  setTimeout(go, 5);\n  return withRetry(g);\n}\n",
    );
    assert_eq!(
        prots(&r),
        vec![(Retry, 2, 0), (Retry, 3, 0), (Retry, 4, 0), (Retry, 5, 0)]
    );
    // A name that merely contains "sleep" is not a retry.
    let r = run(
        Lang::JavaScript,
        None,
        "function f() {\n  asleep();\n  sleepy.go();\n}\n",
    );
    assert!(prots(&r).is_empty());
}

#[test]
fn js_forwarding_helper() {
    let before = "function a() {}\n";
    let after = "function a() {}\nfunction getUser(id, opts) {\n  // just pass on\n  return api.fetchUser(id, opts.cache, true);\n}\nconst load = async (p) => await store.load(p);\nfunction calc(n) {\n  return api.fetch(n + 1);\n}\nfunction two(n) {\n  g(n);\n  return h(n);\n}\n";
    let r = run(Lang::JavaScript, Some(before), after);
    assert_eq!(
        func(&r, "getUser").forwards_to.as_deref(),
        Some("api.fetchUser")
    );
    assert_eq!(func(&r, "load").forwards_to.as_deref(), Some("store.load"));
    assert_eq!(func(&r, "calc").forwards_to, None);
    assert_eq!(func(&r, "two").forwards_to, None);
}

#[test]
fn js_rewritten_function() {
    let before = "function total(xs) {\n  let s = 0;\n  for (const x of xs) {\n    s += x;\n  }\n  return s;\n}\nfunction same() {\n  return 1;\n}\n";
    let after = "function total(xs) {\n  return xs.reduce((s, x) => s + x, 0);\n}\nfunction same() {\n    return 1;\n}\n";
    let r = run(Lang::JavaScript, Some(before), after);
    let f = func(&r, "total");
    assert_eq!(f.status, FunctionStatus::Modified);
    assert_eq!(f.code_lines_before, Some(5));
    assert_eq!(f.kept_lines, Some(1)); // "function total(xs) {"
    assert_eq!(f.length_before, Some(7));
    assert_eq!(f.length, 3);
    // Re-indentation alone is not a modification.
    assert!(r.functions.iter().all(|f| f.name != "same"));
}

#[test]
fn js_signature_gains_optional_boolean() {
    let r = run(
        Lang::JavaScript,
        Some("function save(path) {\n  w(path);\n}\n"),
        "function save(path, force = false) {\n  w(path);\n}\n",
    );
    let s = &r.signature_changes[0];
    assert_eq!(s.name, "save");
    assert_eq!(s.before, "(path)");
    assert_eq!(s.after, "(path, force = false)");
    assert_eq!(
        s.added_params,
        vec![Param {
            name: "force".into(),
            optional: true,
            boolean: true
        }]
    );
    assert!(s.removed_params.is_empty());
}

#[test]
fn js_names_nesting_and_callbacks() {
    let src = "class Store {\n  save(x) { return x; }\n  get size() { return 1; }\n  onClick = () => { go(); };\n}\nconst api = { run() {}, sub: { go: function () {} } };\nexports.start = function () {};\nmodule.exports.stop = () => {};\nfunction run(xs) {\n  function inner() {\n    const deep = () => 1;\n  }\n  xs.forEach(x => {\n    if (x) {\n      use(x);\n    }\n  });\n  return xs.map(function (y) { return y; });\n}\n";
    let r = run(Lang::JavaScript, None, src);
    assert_eq!(
        names(&r),
        vec![
            "Store.save",
            "Store.size",
            "Store.onClick",
            "api.run",
            "api.sub.go",
            "start",
            "stop",
            "run",
            "run.inner",
            "run.inner.deep"
        ]
    );
    let f = func(&r, "run");
    assert_eq!(f.nested_functions, 2);
    assert_eq!(f.max_depth, 2); // the callback block, then the if inside it
    assert_eq!(r.shape.as_ref().unwrap().functions, 10);
}

#[test]
fn js_top_level_wrapper_and_shared_bindings() {
    let src = "/* app */\n(() => {\n  'use strict';\n  let a = 1, b;\n  var [c, d] = pair;\n  let { e, f: g } = obj;\n  const k = 2;\n  function draw() { let local = 1; }\n  const tick = () => { if (a) { draw(); } };\n  for (let i = 0; i < 3; i++) {}\n})();\n";
    let r = run(Lang::JavaScript, None, src);
    assert_eq!(names(&r), vec!["draw", "tick"]);
    assert_eq!(r.shape.as_ref().unwrap().shared_mutable_bindings, 6);
    for w in [
        "!function () { var x; }();\n",
        ";(function () { var x; })();\n",
        "void (async () => { var x; })();\n",
        "(function () { var x; }).call(this);\n",
        "(function () { var x; }());\n",
    ] {
        let r = run(Lang::JavaScript, None, w);
        assert!(r.functions.is_empty(), "{w}");
        assert_eq!(r.shape.unwrap().shared_mutable_bindings, 1, "{w}");
    }
    // Not a wrapper: assigned, or not called.
    let r = run(
        Lang::JavaScript,
        None,
        "const app = (function () { var x; })();\nlet top = 0;\n",
    );
    assert_eq!(r.shape.unwrap().shared_mutable_bindings, 1);
    // Protections in a wrapper are file level.
    let r = run(
        Lang::JavaScript,
        Some("(() => {\n  go();\n})();\n"),
        "(() => {\n  if (!ok) return;\n  go();\n})();\n",
    );
    assert_eq!(r.protection[0].function, None);
    assert!(!r.protection[0].function_is_new);
}

#[test]
fn js_imports() {
    let src = "import a, { b } from './x.js';\nimport './side';\nexport { z } from \"../z\";\nconst fs = require('node:fs');\nasync function f() { await import('./dyn.js'); }\nrequire(name);\n";
    let got: Vec<(u32, String, bool)> = imports(Lang::JavaScript, src)
        .into_iter()
        .map(|i| (i.line, i.source, i.relative))
        .collect();
    assert_eq!(
        got,
        vec![
            (1, "./x.js".into(), true),
            (2, "./side".into(), true),
            (3, "../z".into(), true),
            (4, "node:fs".into(), false),
            (5, "./dyn.js".into(), true)
        ]
    );
    let r = run(
        Lang::JavaScript,
        Some("import a from './x.js';\n"),
        "import a from './x.js';\nimport b from './x.js';\nimport c from './y.js';\n",
    );
    assert_eq!(
        r.added_imports
            .iter()
            .map(|i| i.source.as_str())
            .collect::<Vec<_>>(),
        vec!["./y.js"]
    );
}

#[test]
fn js_destructured_parameter_names() {
    let r = run(
        Lang::JavaScript,
        Some("function addTask(state, { title, due = null }) {\n  go(state, title, due);\n}\n"),
        "function addTask(state, { title, due = null, every, done = false, opts: { deep } = {} }) {\n  go(state, title, due);\n}\n",
    );
    let s = &r.signature_changes[0];
    assert_eq!(
        s.added_params,
        vec![
            Param {
                name: "every".into(),
                optional: false,
                boolean: false
            },
            Param {
                name: "done".into(),
                optional: true,
                boolean: true
            },
            Param {
                name: "deep".into(),
                optional: true,
                boolean: false
            },
        ]
    );
    assert!(s.removed_params.is_empty());
    // A destructured parameter with a default: every bound name is optional.
    let r = run(
        Lang::TypeScript,
        Some("function f({ a }: O = {}) {}\n"),
        "function f({ a, b }: O = {}) {}\n",
    );
    assert_eq!(
        r.signature_changes[0].added_params,
        vec![Param {
            name: "b".into(),
            optional: true,
            boolean: false
        }]
    );
}

#[test]
fn signature_strings_show_return_type_only_when_it_changed() {
    let r = run(
        Lang::Python,
        Some("def prune(root: Path, label, plan) -> None:\n    go()\n"),
        "def prune(root: Path, label, plan, dry_run=False) -> None:\n    go()\n",
    );
    let s = &r.signature_changes[0];
    assert_eq!(
        (s.before.as_str(), s.after.as_str()),
        (
            "(root: Path, label, plan)",
            "(root: Path, label, plan, dry_run=False)"
        )
    );
    let r = run(
        Lang::Python,
        Some("def prune(root, plan) -> None:\n    go()\n"),
        "def prune(root, plan, *, dry_run=False, /) -> int:\n    go()\n",
    );
    let s = &r.signature_changes[0];
    assert_eq!(
        (s.before.as_str(), s.after.as_str()),
        (
            "(root, plan) -> None",
            "(root, plan, *, dry_run=False, /) -> int"
        )
    );
    // `*` and `/` are not parameters.
    assert_eq!(
        s.added_params,
        vec![Param {
            name: "dry_run".into(),
            optional: true,
            boolean: true
        }]
    );
    assert!(s.removed_params.is_empty());
    // Swift: a long unchanged return clause no longer pushes the difference past 120 characters.
    let r = run(
        Lang::Swift,
        Some("func run(_ tool: String, _ arguments: [String], environment extra: [String: String] = [:]) throws -> (status: Int32, output: String, error: String) {\n    go()\n}\n"),
        "func run(_ tool: String, _ arguments: [String], environment extra: [String: String] = [:], work: Bool = false) throws -> (status: Int32, output: String, error: String) {\n    go()\n}\n",
    );
    assert!(r.signature_changes[0]
        .after
        .ends_with("work: Bool = false)"));
}

// ------------------------------------------------------------------ TypeScript / Tsx

#[test]
fn ts_signature_names_and_guards() {
    let before = "export class Repo<T> {\n  find(id: string): T | undefined {\n    return this.items.get(id);\n  }\n}\n";
    let after = "export class Repo<T> {\n  find(id: string, strict?: boolean): T | undefined {\n    if (!id) throw new Error('id');\n    return this.items.get(id) ?? undefined;\n  }\n}\n";
    let r = run(Lang::TypeScript, Some(before), after);
    let s = &r.signature_changes[0];
    assert_eq!(s.name, "Repo.find");
    assert_eq!(s.after, "(id: string, strict?: boolean)");
    assert_eq!(
        s.added_params,
        vec![Param {
            name: "strict".into(),
            optional: true,
            boolean: true
        }]
    );
    assert_eq!(prots(&r), vec![(Guard, 3, 0), (Fallback, 4, 0)]);
    let r = run(
        Lang::Tsx,
        None,
        "import React from 'react';\nexport const View = ({ a }: P) => <div>{a ?? 'x'}</div>;\n",
    );
    assert_eq!(names(&r), vec!["View"]);
    assert_eq!(r.added_imports[0].source, "react");
    assert_eq!(prots(&r), vec![(Fallback, 2, 0)]);
}

// ------------------------------------------------------------------ Python

#[test]
fn py_try_around_reindented_code() {
    let before = "def load(p):\n    t = read(p)\n    return parse(t)\n";
    let after = "def load(p):\n    try:\n        t = read(p)\n        return parse(t)\n    except OSError as e:\n        log(e)\n        raise\n";
    let r = run(Lang::Python, Some(before), after);
    assert_eq!(prots(&r), vec![(ErrorHandling, 2, 2)]);
    assert_eq!(r.protection[0].function.as_deref(), Some("load"));
}

#[test]
fn py_guard_fallback_swallow_retry() {
    let before = "import time\n\ndef f(d, k):\n    v = d[k]\n    return v\n";
    let after = "import time\n\ndef f(d, k):\n    if not d:\n        return None\n    v = d.get(k, 0)\n    w = v or []\n    x = getattr(d, 'x', None)\n    try:\n        g()\n    except ValueError:\n        pass\n    with contextlib.suppress(OSError):\n        h()\n    time.sleep(0.5)\n    retries = 3\n    return v\n";
    let r = run(Lang::Python, Some(before), after);
    assert_eq!(
        prots(&r),
        vec![
            (Guard, 4, 0),
            (Fallback, 6, 0),
            (Fallback, 7, 0),
            (Fallback, 8, 0),
            (Swallow, 11, 0),
            (Swallow, 13, 0),
            (Retry, 15, 0),
            (Retry, 16, 0)
        ]
    );
    assert_eq!(r.protection[4].text, "except ValueError:");
}

#[test]
fn py_negatives() {
    let before = "def f(d, k):\n    return d\n";
    let after = "def f(d, k):\n    s = \"try: pass\"  # try: except: pass\n    if d:\n        g()\n    else:\n        return None\n    a = d.get(k)\n    b = d or e\n    try:\n        g()\n    except ValueError:\n        log()\n    return d\n";
    let r = run(Lang::Python, Some(before), after);
    // Only the try with a real handler (around new code).
    assert_eq!(prots(&r), vec![(ErrorHandling, 9, 0)]);
}

#[test]
fn py_mixed_handlers() {
    let r = run(Lang::Python, None, "def f():\n    try:\n        g()\n    except KeyError:\n        ...\n    except Exception:\n        log()\n");
    assert_eq!(prots(&r), vec![(ErrorHandling, 2, 0), (Swallow, 4, 0)]);
    assert!(r.protection.iter().all(|p| p.function_is_new));
}

#[test]
fn py_forwarding_rewrite_signature_names() {
    let before = "class Store:\n    def save(self, path):\n        data = self.dump()\n        with open(path, 'w') as fh:\n            fh.write(data)\n        return True\n";
    let after = "class Store:\n    def save(self, path, force: bool = False, *args):\n        return self._write(path, self.dump(), force)\n\n    def _put(self, key, *args, **kw):\n        \"\"\"Store a key.\"\"\"\n        return self.backend.put(key, *args, flag=True, **kw)\n\ndef outer(a):\n    def inner():\n        pass\n    cb = lambda q: g(q)\n    return [x for x in map(lambda y: y, a)]\n";
    let r = run(Lang::Python, Some(before), after);
    assert_eq!(
        names(&r),
        vec![
            "Store.save",
            "Store._put",
            "outer",
            "outer.inner",
            "outer.cb"
        ]
    );
    let s = func(&r, "Store.save");
    assert_eq!(s.status, FunctionStatus::Modified);
    assert_eq!(s.kept_lines, Some(0));
    assert_eq!(s.code_lines_before, Some(5));
    assert_eq!(
        func(&r, "Store._put").forwards_to.as_deref(),
        Some("self.backend.put")
    );
    assert_eq!(func(&r, "outer.cb").forwards_to.as_deref(), Some("g"));
    assert_eq!(func(&r, "outer").nested_functions, 2);
    let sc = &r.signature_changes[0];
    assert_eq!(
        sc.added_params,
        vec![
            Param {
                name: "force".into(),
                optional: true,
                boolean: true
            },
            Param {
                name: "args".into(),
                optional: true,
                boolean: false
            },
        ]
    );
}

#[test]
fn py_imports() {
    let src = "import os, a.b as c\nfrom . import x\nfrom ..core import y, z as w\nfrom snapkeep.catalog import (A, B)\n";
    let got: Vec<(String, Vec<String>, bool)> = imports(Lang::Python, src)
        .into_iter()
        .map(|i| (i.source, i.names, i.relative))
        .collect();
    assert_eq!(
        got,
        vec![
            ("os".into(), vec![], false),
            ("a.b".into(), vec![], false),
            (".".into(), vec!["x".into()], true),
            ("..core".into(), vec!["y".into(), "z".into()], true),
            (
                "snapkeep.catalog".into(),
                vec!["A".into(), "B".into()],
                false
            ),
        ]
    );
    let r = run(
        Lang::Python,
        Some("from m import A\nimport os\n"),
        "from m import A, B\nimport os, re\n",
    );
    let got: Vec<(String, Vec<String>)> = r
        .added_imports
        .into_iter()
        .map(|i| (i.source, i.names))
        .collect();
    assert_eq!(
        got,
        vec![("m".into(), vec!["B".into()]), ("re".into(), vec![])]
    );
}

// Rule: a changed construct is not a new one.

#[test]
fn py_condition_rewritten_reports_nothing() {
    let before = "def f(x):\n    if x is None:\n        return 0\n    if x.ready is True:\n        start(x)\n        run(x)\n    return 1\n";
    let after = "def f(x):\n    if not x:\n        return 0\n    if x.ready:\n        start(x)\n        run(x)\n    return 1\n";
    assert!(prots(&run(Lang::Python, Some(before), after)).is_empty());
}

#[test]
fn py_handler_type_changed_reports_nothing() {
    let before = "def f(p):\n    try:\n        load(p)\n    except OSError:\n        log()\n";
    let after = "def f(p):\n    try:\n        load(p)\n    except Exception:\n        log()\n";
    assert!(prots(&run(Lang::Python, Some(before), after)).is_empty());
    // An edit of the try line itself (re-wrapping the same body) is not new either.
    let after2 =
        "def f(p):\n    try:  # reading\n        load(p)\n    except Exception:\n        log()\n";
    assert!(prots(&run(Lang::Python, Some(before), after2)).is_empty());
}

#[test]
fn py_guard_edited_in_place_reports_nothing_second_guard_reports_one() {
    let before = "def f(a, b):\n    if a is None:\n        return\n    go(a, b)\n";
    // The old guard edited in place: paired, nothing reported.
    let edited = "def f(a, b):\n    if b is None:\n        raise ValueError('b')\n    go(a, b)\n";
    assert!(prots(&run(Lang::Python, Some(before), edited)).is_empty());
    let second = "def f(a, b):\n    if a is None:\n        return\n    if b < 0:\n        raise ValueError('b')\n    go(a, b)\n";
    assert_eq!(
        prots(&run(Lang::Python, Some(before), second)),
        vec![(Guard, 4, 0)]
    );
    // One block with an edited guard and a new one: the new-looking one is reported.
    let both = "def f(a, b):\n    if a is None or a == '':\n        return\n    if b < 0:\n        raise ValueError('b')\n    go(a, b)\n";
    assert_eq!(
        prots(&run(Lang::Python, Some(before), both)),
        vec![(Guard, 4, 0)]
    );
    // A new function: everything in it is reported.
    let newf = "def f(a, b):\n    if a is None:\n        return\n    go(a, b)\n\ndef g(a):\n    if a is None:\n        return\n";
    assert_eq!(
        prots(&run(Lang::Python, Some(before), newf)),
        vec![(Guard, 7, 0)]
    );
}

#[test]
fn py_guard_removed_and_another_added_elsewhere_is_reported() {
    let before = "def f(a, b):\n    if a is None:\n        return\n    x = prep(a)\n    y = more(x)\n    go(x, y, b)\n";
    let after = "def f(a, b):\n    x = prep(a)\n    y = more(x)\n    if b < 0:\n        raise ValueError('b')\n    go(x, y, b)\n";
    assert_eq!(
        prots(&run(Lang::Python, Some(before), after)),
        vec![(Guard, 4, 0)]
    );
}

#[test]
fn py_guard_moved_within_function_reports_nothing() {
    let before = "def f(a, b):\n    if a is None:\n        return\n    x = prep(b)\n    y = more(x)\n    go(a, x, y)\n";
    let after = "def f(a, b):\n    x = prep(b)\n    y = more(x)\n    if a is None:\n        return\n    go(a, x, y)\n";
    assert!(prots(&run(Lang::Python, Some(before), after)).is_empty());
    // Moved into another function: reported there.
    let before2 =
        "def f(a):\n    if a is None:\n        return\n    go(a)\n\ndef g(a):\n    go(a)\n";
    let after2 =
        "def f(a):\n    go(a)\n\ndef g(a):\n    if a is None:\n        return\n    go(a)\n";
    assert_eq!(
        prots(&run(Lang::Python, Some(before2), after2)),
        vec![(Guard, 5, 0)]
    );
}

#[test]
fn swift_guard_lost_elsewhere_still_reports_new_guard() {
    // Seen in a real Swift project: an old guard removed at one place, a new one added at another.
    let before = "func work() -> String? {\n    prepare()\n    if let r = check() { return r }\n    start()\n    finish()\n    return nil\n}\n";
    let after = "func work() -> String? {\n    guard !Work.stopped else { return \"stopped\" }\n    prepare()\n    start()\n    finish()\n    return nil\n}\n";
    assert_eq!(
        prots(&run(Lang::Swift, Some(before), after)),
        vec![(Guard, 2, 0)]
    );
}

// ------------------------------------------------------------------ Rust

#[test]
fn rust_protection() {
    let before = "impl Store {\n    fn save(&self, p: &str) -> u8 {\n        write(p);\n        0\n    }\n}\n";
    let after = "impl Store {\n    fn save(&self, p: &str) -> u8 {\n        if p.is_empty() {\n            return 1;\n        }\n        let Some(x) = self.x else { return 2 };\n        let _ = fs::remove_file(p);\n        fs::write(p).ok();\n        let v = self.y.unwrap_or(0);\n        std::thread::sleep(d);\n        let r = std::panic::catch_unwind(|| {\n            write(p);\n        });\n        0\n    }\n}\n";
    let r = run(Lang::Rust, Some(before), after);
    assert_eq!(
        prots(&r),
        vec![
            (Guard, 3, 0),
            (Guard, 6, 0),
            (Swallow, 7, 0),
            (Swallow, 8, 0),
            (Fallback, 9, 0),
            (Retry, 10, 0),
            (ErrorHandling, 11, 1)
        ]
    );
    assert_eq!(r.protection[0].function.as_deref(), Some("Store.save"));
}

#[test]
fn rust_negatives() {
    let r = run(
        Lang::Rust,
        Some("fn f(a: bool) {\n    g();\n}\n"),
        "fn f(a: bool) {\n    let s = \"if x { return; }\"; // let _ = g();\n    if a { return; } else { g(); }\n    let _ = 5;\n    let _x = g();\n    let v = x.unwrap();\n    g();\n}\n",
    );
    assert!(prots(&r).is_empty(), "{:?}", prots(&r));
}

#[test]
fn rust_functions_signature_names() {
    let before = "struct S;\nimpl S {\n    fn new(a: i32) -> Self {\n        let mut s = S;\n        s.init(a);\n        s\n    }\n}\n";
    let after = "struct S;\nimpl S {\n    fn new(a: i32, b: Option<u8>, verbose: bool) -> Self {\n        Self::build(a, b)\n    }\n}\nimpl<T> Tr for Vec<T> {\n    fn t(&self) -> u8 { self.go(1) }\n}\nfn outer() {\n    fn inner() {}\n    let add = |x: i32| x + 1;\n    items.iter().for_each(|i| {\n        if *i > 0 {}\n    });\n}\n";
    let r = run(Lang::Rust, Some(before), after);
    assert_eq!(
        names(&r),
        vec!["S.new", "Vec.t", "outer", "outer.inner", "outer.add"]
    );
    let n = func(&r, "S.new");
    assert_eq!((n.kept_lines, n.code_lines_before), (Some(0), Some(4)));
    assert_eq!(func(&r, "Vec.t").forwards_to.as_deref(), Some("self.go"));
    assert_eq!(func(&r, "outer").max_depth, 2);
    assert_eq!(func(&r, "outer").nested_functions, 2);
    let s = &r.signature_changes[0];
    assert_eq!(s.after, "(a: i32, b: Option<u8>, verbose: bool)");
    assert_eq!(
        s.added_params,
        vec![
            Param {
                name: "b".into(),
                optional: true,
                boolean: false
            },
            Param {
                name: "verbose".into(),
                optional: false,
                boolean: true
            },
        ]
    );
}

#[test]
fn rust_try_around_reindented_code() {
    let before = "fn f() {\n    risky();\n    more();\n}\n";
    let after = "fn f() {\n    let r = std::panic::catch_unwind(|| {\n        risky();\n        more();\n    });\n}\n";
    assert_eq!(
        prots(&run(Lang::Rust, Some(before), after)),
        vec![(ErrorHandling, 2, 2)]
    );
}

// ------------------------------------------------------------------ Swift

#[test]
fn swift_protection() {
    let before = "func save(url: URL) {\n    write(url)\n    log(url)\n}\n";
    let after = "func save(url: URL) {\n    guard let u = url else { return }\n    do {\n        write(url)\n        log(url)\n    } catch {\n        report(error)\n    }\n    if url.isEmpty { return }\n    try? fm.removeItem(at: url)\n    _ = try? fm.removeItem(at: url)\n    let v = try? load()\n    let w = a ?? 5\n    Thread.sleep(forTimeInterval: 1)\n}\n";
    let r = run(Lang::Swift, Some(before), after);
    assert_eq!(
        prots(&r),
        vec![
            (Guard, 2, 0),
            (ErrorHandling, 3, 2),
            (Guard, 9, 0),
            (Swallow, 10, 0),
            (Swallow, 11, 0),
            (Fallback, 12, 0),
            (Fallback, 13, 0),
            (Retry, 14, 0)
        ]
    );
    // Empty catch: one Swallow at the catch.
    let r = run(
        Lang::Swift,
        None,
        "func f() {\n    do {\n        try g()\n    } catch {\n        // nothing\n    }\n}\n",
    );
    assert_eq!(prots(&r), vec![(Swallow, 4, 0)]);
}

#[test]
fn swift_negatives() {
    let r = run(
        Lang::Swift,
        Some("func f(a: Bool) {\n    g()\n}\n"),
        "func f(a: Bool) {\n    let s = \"do { try x() } catch {}\" // guard else\n    if a { return } else { g() }\n    try g()\n    let v = try! h()\n    g()\n}\n",
    );
    assert!(prots(&r).is_empty(), "{:?}", prots(&r));
}

#[test]
fn swift_functions_signature_names() {
    let before = "class Store {\n    func save(to url: URL) {\n        write(url)\n    }\n}\n";
    let after = "class Store {\n    init(a: Int) { self.a = a }\n    func save(to url: URL, force: Bool = false) {\n        write(url)\n    }\n    func put(_ data: Data, at url: URL) throws {\n        try self.backend.put(data, at: url)\n    }\n}\nextension Store {\n    func ext() {\n        func helper() {}\n        let c = { (a: Int) -> Int in a + 1 }\n        items.forEach { i in\n            if i {}\n        }\n    }\n}\n";
    let r = run(Lang::Swift, Some(before), after);
    assert_eq!(
        names(&r),
        vec![
            "Store.init",
            "Store.save",
            "Store.put",
            "Store.ext",
            "Store.ext.helper",
            "Store.ext.c"
        ]
    );
    assert_eq!(
        func(&r, "Store.put").forwards_to.as_deref(),
        Some("self.backend.put")
    );
    assert_eq!(func(&r, "Store.ext").nested_functions, 2);
    assert_eq!(func(&r, "Store.ext").max_depth, 2);
    let s = &r.signature_changes[0];
    assert_eq!(s.name, "Store.save");
    assert_eq!(s.after, "(to url: URL, force: Bool = false)");
    assert_eq!(
        s.added_params,
        vec![Param {
            name: "force".into(),
            optional: true,
            boolean: true
        }]
    );
}

#[test]
fn swift_rewritten_function() {
    let before = "func total(_ xs: [Int]) -> Int {\n    var s = 0\n    for x in xs { s += x }\n    return s\n}\n";
    let after = "func total(_ xs: [Int]) -> Int {\n    xs.reduce(0, +)\n}\n";
    let f = run(Lang::Swift, Some(before), after).functions.remove(0);
    assert_eq!((f.kept_lines, f.code_lines_before), (Some(1), Some(4)));
}

// ------------------------------------------------------------------ Go

#[test]
fn go_protection() {
    let before = "package main\n\nfunc (r *Repo) Load(id string) error {\n\tdata := read(id)\n\tuse(data)\n\treturn nil\n}\n";
    let after = "package main\n\nfunc (r *Repo) Load(id string) error {\n\tdefer func() {\n\t\tif x := recover(); x != nil {\n\t\t\tlog(x)\n\t\t}\n\t}()\n\tif id == \"\" {\n\t\treturn nil\n\t}\n\tdata, err := read2(id)\n\tif err != nil {\n\t\treturn err\n\t}\n\t_ = cleanup()\n\t_, _ = flush()\n\ttime.Sleep(time.Second)\n\tif ok {\n\t\tuse(data)\n\t}\n\treturn nil\n}\n";
    let r = run(Lang::Go, Some(before), after);
    assert_eq!(
        prots(&r),
        vec![
            (ErrorHandling, 5, 0),
            (Guard, 9, 0),
            (Swallow, 16, 0),
            (Swallow, 17, 0),
            (Retry, 18, 0),
            (Guard, 19, 1)
        ]
    );
    assert_eq!(r.protection[0].function.as_deref(), Some("Repo.Load"));
}

#[test]
fn go_negatives() {
    let r = run(
        Lang::Go,
        Some("package main\n\nfunc f() error {\n\treturn nil\n}\n"),
        "package main\n\nfunc f() error {\n\ts := \"if err != nil { return err }\" // _ = f()\n\tif err := g(); err != nil {\n\t\treturn fmt.Errorf(\"g: %w\", err)\n\t}\n\tif a {\n\t\treturn nil\n\t} else {\n\t\th()\n\t}\n\t_, err := g()\n\treturn nil\n}\n",
    );
    assert!(prots(&r).is_empty(), "{:?}", prots(&r));
}

#[test]
fn go_functions_signature_names() {
    let before = "package main\n\nfunc (s *Server) Get(key string) string {\n\tv := s.m[key]\n\treturn v\n}\n";
    let after = "package main\n\nfunc (s *Server) Get(key string, strict bool, opts ...Option) string {\n\treturn s.lookup(key, strict)\n}\n\nfunc Run() {\n\thandler := func(w int) {\n\t\tif w > 0 {\n\t\t}\n\t}\n\tgo func() {}()\n\tdo(func() {\n\t\tif true {\n\t\t}\n\t})\n}\n";
    let r = run(Lang::Go, Some(before), after);
    assert_eq!(names(&r), vec!["Server.Get", "Run", "Run.handler"]);
    assert_eq!(func(&r, "Run").nested_functions, 1);
    assert_eq!(func(&r, "Run").max_depth, 2);
    let g = func(&r, "Server.Get");
    assert_eq!(g.kept_lines, Some(0));
    let s = &r.signature_changes[0];
    assert_eq!(
        s.added_params,
        vec![
            Param {
                name: "strict".into(),
                optional: false,
                boolean: true
            },
            Param {
                name: "opts".into(),
                optional: true,
                boolean: false
            },
        ]
    );
    // New forwarding helper.
    let r = run(Lang::Go, Some("package main\n"), "package main\n\nfunc (c *Client) Fetch(id string) (*Item, error) {\n\treturn c.api.Fetch(id, true)\n}\n");
    assert_eq!(
        func(&r, "Client.Fetch").forwards_to.as_deref(),
        Some("c.api.Fetch")
    );
}

#[test]
fn go_try_like_wrap() {
    // Go has no try: an `if` placed around old code is the wrapping construct.
    let before = "package main\n\nfunc f() {\n\tsend()\n\tlog()\n}\n";
    let after = "package main\n\nfunc f() {\n\tif ready() {\n\t\tsend()\n\t\tlog()\n\t}\n}\n";
    assert_eq!(
        prots(&run(Lang::Go, Some(before), after)),
        vec![(Guard, 4, 2)]
    );
}
