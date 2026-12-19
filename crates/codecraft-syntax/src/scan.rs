//! One pass over a syntax tree: named functions with their facts, protective constructs,
//! and module-level mutable bindings.

use std::collections::HashSet;

use tree_sitter::{Node, Tree};

use crate::tree::*;
use crate::ProtectionKind;

/// A parameter as read from a parameter list.
#[derive(Debug, Clone)]
pub(crate) struct P {
    pub name: String,
    pub optional: bool,
    pub boolean: bool,
}

/// A named function in one version of the file.
#[derive(Debug, Clone)]
pub(crate) struct Func {
    pub qual: String,
    pub start: u32,
    pub end: u32,
    pub max_depth: u32,
    pub nested: u32,
    pub params: Vec<P>,
    /// Parameter list only, whitespace collapsed: what decides a signature change.
    pub params_key: String,
    /// Parameter list with return type, whitespace collapsed.
    pub sig: String,
    pub forwards_to: Option<String>,
    /// Trimmed non-blank lines joined: what decides a modification.
    pub norm: String,
    /// Trimmed code lines.
    pub code: Vec<String>,
}

/// A protective construct before the "is it new" filter.
#[derive(Debug, Clone)]
pub(crate) struct RawProt {
    pub kind: ProtectionKind,
    pub start: u32,
    pub end: u32,
    /// Line that must be new for the construct to count; also the `text` line.
    pub anchor: u32,
    pub func: Option<usize>,
    /// The protected block (first and last line) whose old lines count as wrapped.
    pub block: Option<(u32, u32)>,
    /// Count `block` only when this line is new too (a swallow whose try is new).
    pub block_if_new: Option<u32>,
    /// Guards: false when the `if` does not only exit, so it counts only when it wraps.
    pub exits: bool,
    /// The construct's own text from its anchor to the end of that line, at most 200
    /// characters: what the "fewest shared tokens" choice compares.
    pub head: String,
    /// Set for constructs that wrap a block (a try or do with a handler, `with suppress`,
    /// `catch_unwind`, an `if` without `else`).
    pub wrap: Option<Wrap>,
}

/// What a wrapping construct is, for "the old function already had one" comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Wrap {
    Try,
    If,
}

pub(crate) struct Scan {
    pub funcs: Vec<Func>,
    pub prots: Vec<RawProt>,
    pub shared: u32,
}

struct Ctx<'t> {
    node: Node<'t>,
    func: Option<usize>,
    depth: u32,
    scope: bool,
}

struct Scanner<'t, 's> {
    fam: Fam,
    src: &'s str,
    funcs: Vec<Func>,
    parents: Vec<Option<usize>>,
    prots: Vec<RawProt>,
    shared: u32,
    want_prots: bool,
    stack: Vec<Ctx<'t>>,
    scopes: Vec<String>,
    wrappers: HashSet<usize>,
}

pub(crate) fn scan(fam: Fam, tree: &Tree, src: &str, want_prots: bool) -> Scan {
    let mut s = Scanner {
        fam,
        src,
        funcs: Vec::new(),
        parents: Vec::new(),
        prots: Vec::new(),
        shared: 0,
        want_prots,
        stack: Vec::new(),
        scopes: Vec::new(),
        wrappers: HashSet::new(),
    };
    let root = tree.root_node();
    walk(root, |n, enter| {
        if enter {
            s.enter(n);
        } else if let Some(ctx) = s.stack.pop() {
            if ctx.scope {
                s.scopes.pop();
            }
        }
    });
    Scan {
        funcs: s.funcs,
        prots: s.prots,
        shared: s.shared,
    }
}

const JS_FN_EXPR: &[&str] = &[
    "function_expression",
    "arrow_function",
    "generator_function",
    "function",
];

impl<'t, 's> Scanner<'t, 's> {
    fn t(&self, n: Node) -> &'s str {
        txt(n, self.src)
    }

    fn parent(&self) -> Option<Node<'t>> {
        self.stack.last().map(|c| c.node)
    }

    /// Ancestor `k` levels up (0 = parent).
    fn up(&self, k: usize) -> Option<Node<'t>> {
        let len = self.stack.len();
        if k < len {
            Some(self.stack[len - 1 - k].node)
        } else {
            None
        }
    }

    fn enter(&mut self, n: Node<'t>) {
        let (mut func, mut depth) = match self.stack.last() {
            Some(c) => (c.func, c.depth),
            None => (None, 0),
        };
        let mut scope = false;
        let outer = func;
        if self.fam == Fam::Js && JS_FN_EXPR.contains(&n.kind()) && self.is_wrapper(n) {
            self.wrappers.insert(n.id());
        } else if let Some(seg) = self.fn_entry(n) {
            let idx = self.funcs.len();
            let mut qual = self.scopes.join(".");
            if !qual.is_empty() {
                qual.push('.');
            }
            qual.push_str(&seg);
            let f = self.build_func(n, qual);
            self.funcs.push(f);
            self.parents.push(func);
            let mut p = func;
            while let Some(i) = p {
                self.funcs[i].nested += 1;
                p = self.parents[i];
            }
            self.scopes.push(seg);
            scope = true;
            func = Some(idx);
            depth = 0;
        } else if let Some(name) = self.container(n) {
            self.scopes.push(name);
            scope = true;
        } else if let Some(fi) = func {
            if self.is_control(n) || self.is_arg_closure(n) {
                depth += 1;
                if depth > self.funcs[fi].max_depth {
                    self.funcs[fi].max_depth = depth;
                }
            }
        }
        if self.want_prots {
            // A function's own declaration belongs to the scope that declares it.
            let owner = if func != outer { outer } else { func };
            self.detect(n, owner);
        }
        if self.fam == Fam::Js {
            self.count_shared(n);
        }
        self.stack.push(Ctx {
            node: n,
            func,
            depth,
            scope,
        });
    }

    // ---------------------------------------------------------------- naming

    /// The name segment when `n` is a named function (Go methods give `Recv.Name`).
    fn fn_entry(&self, n: Node<'t>) -> Option<String> {
        let k = n.kind();
        match self.fam {
            Fam::Js => match k {
                "function_declaration" | "generator_function_declaration" | "method_definition" => {
                    field(n, "body")?;
                    let name = self.t(field(n, "name")?);
                    Some(strip_quotes(name).to_string())
                }
                _ if JS_FN_EXPR.contains(&k) => self.js_binding_name(n),
                _ => None,
            },
            Fam::Py => match k {
                "function_definition" => Some(self.t(field(n, "name")?).to_string()),
                "lambda" => {
                    let p = self.parent()?;
                    if p.kind() == "assignment" && is_field(p, "right", n) {
                        self.target_last(field(p, "left")?)
                    } else {
                        None
                    }
                }
                _ => None,
            },
            Fam::Rs => match k {
                "function_item" => {
                    field(n, "body")?;
                    Some(self.t(field(n, "name")?).to_string())
                }
                "closure_expression" => {
                    let p = self.parent()?;
                    match p.kind() {
                        "let_declaration" if is_field(p, "value", n) => {
                            let pat = field(p, "pattern")?;
                            (pat.kind() == "identifier").then(|| self.t(pat).to_string())
                        }
                        "assignment_expression" if is_field(p, "right", n) => {
                            self.target_last(field(p, "left")?)
                        }
                        _ => None,
                    }
                }
                _ => None,
            },
            Fam::Swift => match k {
                "function_declaration" => {
                    field(n, "body")?;
                    Some(self.t(field(n, "name")?).to_string())
                }
                "init_declaration" => Some("init".to_string()),
                "deinit_declaration" => Some("deinit".to_string()),
                "lambda_literal" => {
                    let p = self.parent()?;
                    match p.kind() {
                        "property_declaration" if is_field(p, "value", n) => {
                            let pat = field(p, "name")?;
                            let id = field(pat, "bound_identifier").unwrap_or(pat);
                            Some(self.t(id).to_string())
                        }
                        "assignment" if is_field(p, "result", n) => {
                            let target = field(p, "target")?;
                            let inner = named(target).into_iter().next()?;
                            self.target_last(inner)
                        }
                        _ => None,
                    }
                }
                _ => None,
            },
            Fam::Go => match k {
                "function_declaration" => Some(self.t(field(n, "name")?).to_string()),
                "method_declaration" => {
                    let name = self.t(field(n, "name")?);
                    match self.go_receiver_type(n) {
                        Some(r) => Some(format!("{r}.{name}")),
                        None => Some(name.to_string()),
                    }
                }
                "func_literal" => self.go_binding_name(n),
                _ => None,
            },
        }
    }

    /// Last name segment of an assignment target.
    fn target_last(&self, t: Node) -> Option<String> {
        match t.kind() {
            "identifier" | "simple_identifier" => Some(self.t(t).to_string()),
            "member_expression" => Some(self.t(field(t, "property")?).to_string()),
            "attribute" => Some(self.t(field(t, "attribute")?).to_string()),
            "field_expression" => Some(self.t(field(t, "field")?).to_string()),
            "selector_expression" => Some(self.t(field(t, "field")?).to_string()),
            "navigation_expression" => {
                let suf = field(t, "suffix")?;
                Some(self.t(field(suf, "suffix")?).to_string())
            }
            _ => None,
        }
    }

    /// The name a function expression, class expression or object literal is bound to.
    fn js_binding_name(&self, n: Node) -> Option<String> {
        let p = self.parent()?;
        match p.kind() {
            "variable_declarator" if is_field(p, "value", n) => {
                let name = field(p, "name")?;
                (name.kind() == "identifier").then(|| self.t(name).to_string())
            }
            "assignment_expression" if is_field(p, "right", n) => {
                self.target_last(field(p, "left")?)
            }
            "pair" if is_field(p, "value", n) => {
                let key = field(p, "key")?;
                match key.kind() {
                    "property_identifier"
                    | "identifier"
                    | "number"
                    | "private_property_identifier" => Some(self.t(key).to_string()),
                    "string" => Some(strip_quotes(self.t(key)).to_string()),
                    _ => None,
                }
            }
            "field_definition" | "public_field_definition" if is_field(p, "value", n) => {
                let name = field(p, "property").or_else(|| field(p, "name"))?;
                Some(strip_quotes(self.t(name)).to_string())
            }
            _ => None,
        }
    }

    fn go_binding_name(&self, n: Node) -> Option<String> {
        let list = self.parent()?;
        if list.kind() != "expression_list" {
            return None;
        }
        let holder = self.up(1)?;
        let idx = named(list).iter().position(|c| c.id() == n.id())?;
        let targets: Vec<Node> = match holder.kind() {
            "var_spec" | "const_spec" if is_field(holder, "value", list) => {
                let mut c = holder.walk();
                let v: Vec<Node> = holder.children_by_field_name("name", &mut c).collect();
                v
            }
            "short_var_declaration" | "assignment_statement" if is_field(holder, "right", list) => {
                named(field(holder, "left")?)
            }
            _ => return None,
        };
        let t = *targets.get(idx)?;
        if self.t(t) == "_" {
            return None;
        }
        self.target_last(t)
    }

    fn go_receiver_type(&self, n: Node) -> Option<String> {
        let recv = field(n, "receiver")?;
        let decl = named(recv).into_iter().next()?;
        let mut ty = field(decl, "type")?;
        loop {
            match ty.kind() {
                "pointer_type" => ty = named(ty).into_iter().next()?,
                "generic_type" => ty = field(ty, "type")?,
                "parenthesized_type" => ty = named(ty).into_iter().next()?,
                _ => break,
            }
        }
        Some(self.t(ty).to_string())
    }

    /// Name of a class-like scope that contributes to qualified names.
    fn container(&self, n: Node) -> Option<String> {
        match self.fam {
            Fam::Js => match n.kind() {
                "class_declaration" | "abstract_class_declaration" | "class" => {
                    match field(n, "name") {
                        Some(name) => Some(self.t(name).to_string()),
                        None => self.js_binding_name(n),
                    }
                }
                "object" => self.js_binding_name(n),
                _ => None,
            },
            Fam::Py => (n.kind() == "class_definition")
                .then(|| field(n, "name").map(|x| self.t(x).to_string()))?,
            Fam::Rs => match n.kind() {
                "impl_item" => Some(rust_type_base(field(n, "type")?, self.src)),
                "trait_item" => Some(self.t(field(n, "name")?).to_string()),
                _ => None,
            },
            Fam::Swift => match n.kind() {
                "class_declaration" | "protocol_declaration" => {
                    let name = self.t(field(n, "name")?);
                    Some(name.split('<').next().unwrap_or(name).trim().to_string())
                }
                _ => None,
            },
            Fam::Go => None,
        }
    }

    // ---------------------------------------------------------------- nesting

    fn is_control(&self, n: Node) -> bool {
        let k = n.kind();
        let parent_kind = self.parent().map(|p| p.kind()).unwrap_or("");
        match self.fam {
            Fam::Js => match k {
                "if_statement" => parent_kind != "else_clause",
                "for_statement" | "for_in_statement" | "for_of_statement" | "while_statement"
                | "do_statement" | "switch_statement" | "try_statement" => true,
                _ => false,
            },
            Fam::Py => matches!(
                k,
                "if_statement"
                    | "for_statement"
                    | "while_statement"
                    | "try_statement"
                    | "with_statement"
                    | "match_statement"
            ),
            Fam::Rs => match k {
                "if_expression" => parent_kind != "else_clause",
                "for_expression" | "while_expression" | "loop_expression" | "match_expression" => {
                    true
                }
                _ => false,
            },
            Fam::Swift => match k {
                "if_statement" => parent_kind != "if_statement",
                "guard_statement"
                | "for_statement"
                | "while_statement"
                | "repeat_while_statement"
                | "switch_statement"
                | "do_statement" => true,
                _ => false,
            },
            Fam::Go => match k {
                "if_statement" => parent_kind != "if_statement",
                "for_statement"
                | "expression_switch_statement"
                | "type_switch_statement"
                | "select_statement" => true,
                _ => false,
            },
        }
    }

    /// A block-bodied anonymous function passed as an argument.
    fn is_arg_closure(&self, n: Node) -> bool {
        let Some(p) = self.parent() else { return false };
        match self.fam {
            Fam::Js => {
                JS_FN_EXPR.contains(&n.kind())
                    && p.kind() == "arguments"
                    && field(n, "body")
                        .map(|b| b.kind() == "statement_block")
                        .unwrap_or(false)
            }
            Fam::Rs => {
                n.kind() == "closure_expression"
                    && p.kind() == "arguments"
                    && field(n, "body")
                        .map(|b| b.kind() == "block")
                        .unwrap_or(false)
            }
            Fam::Swift => {
                n.kind() == "lambda_literal" && matches!(p.kind(), "value_argument" | "call_suffix")
            }
            Fam::Go => n.kind() == "func_literal" && p.kind() == "argument_list",
            Fam::Py => false,
        }
    }

    /// `(function(){...})()`, `(() => {...})()`, `!function(){}()`, `void (async () => {})()`,
    /// `(function(){}).call(this)` as a statement at the top of the file.
    fn is_wrapper(&self, n: Node) -> bool {
        let mut i = 0;
        let mut child = n;
        let mut cur = match self.up(i) {
            Some(c) => c,
            None => return false,
        };
        while cur.kind() == "parenthesized_expression" {
            child = cur;
            i += 1;
            cur = match self.up(i) {
                Some(c) => c,
                None => return false,
            };
        }
        if cur.kind() == "member_expression" && is_field(cur, "object", child) {
            let prop = field(cur, "property").map(|p| self.t(p)).unwrap_or("");
            if prop != "call" && prop != "apply" {
                return false;
            }
            child = cur;
            i += 1;
            cur = match self.up(i) {
                Some(c) => c,
                None => return false,
            };
        }
        if cur.kind() != "call_expression" || !is_field(cur, "function", child) {
            return false;
        }
        loop {
            i += 1;
            cur = match self.up(i) {
                Some(c) => c,
                None => return false,
            };
            match cur.kind() {
                "parenthesized_expression" | "unary_expression" | "await_expression" => continue,
                "expression_statement" => break,
                _ => return false,
            }
        }
        matches!(self.up(i + 1).map(|p| p.kind()), Some("program")) && self.up(i + 2).is_none()
    }

    // ---------------------------------------------------------------- shared bindings

    fn count_shared(&mut self, n: Node) {
        let is_let = match n.kind() {
            "lexical_declaration" => field(n, "kind")
                .map(|k| self.t(k) == "let")
                .unwrap_or(false),
            "variable_declaration" => true,
            _ => false,
        };
        if !is_let {
            return;
        }
        let Some(p) = self.parent() else { return };
        let module_level = match p.kind() {
            "program" => true,
            "export_statement" => self.up(1).map(|g| g.kind() == "program").unwrap_or(false),
            "statement_block" => self
                .up(1)
                .map(|g| self.wrappers.contains(&g.id()))
                .unwrap_or(false),
            _ => false,
        };
        if !module_level {
            return;
        }
        let mut count = 0;
        for d in named(n) {
            if d.kind() == "variable_declarator" {
                if let Some(name) = field(d, "name") {
                    count += js_pattern_names(name, self.src).len() as u32;
                }
            }
        }
        self.shared += count;
    }

    // ---------------------------------------------------------------- function facts

    fn build_func(&self, n: Node<'t>, qual: String) -> Func {
        let text = self.t(n);
        let lines = split_lines(text);
        let norm = lines
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let code = lines
            .iter()
            .filter(|l| is_code_line(l, self.fam))
            .map(|l| l.trim().to_string())
            .collect();
        let (params_key, sig) = self.signature(n);
        let params = self.params(n);
        let forwards_to = self.forwards(n, &params);
        Func {
            qual,
            start: first_line(n),
            end: last_line(n),
            max_depth: 0,
            nested: 0,
            params,
            params_key,
            sig,
            forwards_to,
            norm,
            code,
        }
    }

    /// (parameter list, parameter list with return type), whitespace collapsed.
    fn signature(&self, n: Node) -> (String, String) {
        let src = self.src;
        let span = |a: usize, b: usize| collapse(src.get(a..b).unwrap_or(""));
        match self.fam {
            Fam::Swift => {
                let target = if n.kind() == "lambda_literal" {
                    match field(n, "type") {
                        Some(t) => t,
                        None => return (String::new(), String::new()),
                    }
                } else {
                    n
                };
                let kids = fields(target);
                let open = kids.iter().position(|(_, c)| c.kind() == "(");
                let Some(open) = open else {
                    if n.kind() == "lambda_literal" {
                        let s = collapse(self.t(target));
                        return (s.clone(), s);
                    }
                    return (String::new(), String::new());
                };
                let close = kids[open..]
                    .iter()
                    .position(|(_, c)| c.kind() == ")")
                    .map(|i| i + open);
                let start = kids[open].1.start_byte();
                let pend = close.map(|i| kids[i].1.end_byte()).unwrap_or(start);
                let body_start = kids
                    .iter()
                    .find(|(f, c)| *f == Some("body") || c.kind() == "statements")
                    .map(|(_, c)| c.start_byte())
                    .unwrap_or_else(|| target.end_byte());
                let full_end = kids
                    .iter()
                    .filter(|(_, c)| c.end_byte() <= body_start && !is_comment(*c))
                    .map(|(_, c)| c.end_byte())
                    .max()
                    .unwrap_or(pend)
                    .max(pend);
                (span(start, pend), span(start, full_end))
            }
            _ => {
                let params = field(n, "parameters").or_else(|| field(n, "parameter"));
                let ret = field(n, "return_type").or_else(|| field(n, "result"));
                match params {
                    Some(p) => {
                        let end = ret
                            .map(|r| r.end_byte())
                            .unwrap_or(p.end_byte())
                            .max(p.end_byte());
                        (
                            span(p.start_byte(), p.end_byte()),
                            span(p.start_byte(), end),
                        )
                    }
                    None => (String::new(), String::new()),
                }
            }
        }
    }

    fn params(&self, n: Node) -> Vec<P> {
        let mut out = Vec::new();
        match self.fam {
            Fam::Js => {
                if let Some(single) = field(n, "parameter") {
                    out.push(P {
                        name: self.t(single).to_string(),
                        optional: false,
                        boolean: false,
                    });
                    return out;
                }
                let Some(list) = field(n, "parameters") else {
                    return out;
                };
                for p in named(list) {
                    out.extend(self.js_params(p));
                }
            }
            Fam::Py => {
                let Some(list) = field(n, "parameters") else {
                    return out;
                };
                for p in named(list) {
                    let (name, ty, val) = match p.kind() {
                        "identifier" => (self.t(p).to_string(), None, None),
                        "typed_parameter" => {
                            let id = named(p).into_iter().next();
                            let name = id.map(|i| self.py_splat_name(i)).unwrap_or_default();
                            (name, field(p, "type"), None)
                        }
                        "default_parameter" | "typed_default_parameter" => (
                            field(p, "name")
                                .map(|x| self.t(x).to_string())
                                .unwrap_or_default(),
                            field(p, "type"),
                            field(p, "value"),
                        ),
                        "list_splat_pattern" | "dictionary_splat_pattern" => {
                            out.push(P {
                                name: self.py_splat_name(p),
                                optional: true,
                                boolean: false,
                            });
                            continue;
                        }
                        _ => continue,
                    };
                    let boolean = ty.map(|t| self.t(t).trim() == "bool").unwrap_or(false)
                        || val
                            .map(|v| matches!(v.kind(), "true" | "false"))
                            .unwrap_or(false);
                    out.push(P {
                        name,
                        optional: val.is_some(),
                        boolean,
                    });
                }
            }
            Fam::Rs => {
                let Some(list) = field(n, "parameters") else {
                    return out;
                };
                for p in named(list) {
                    match p.kind() {
                        "self_parameter" => out.push(P {
                            name: "self".into(),
                            optional: false,
                            boolean: false,
                        }),
                        "parameter" => {
                            let name = field(p, "pattern")
                                .map(|x| self.t(x).to_string())
                                .unwrap_or_default();
                            let ty = field(p, "type");
                            let optional = ty.map(|t| rust_is_option(t, self.src)).unwrap_or(false);
                            let boolean = ty.map(|t| self.t(t).trim() == "bool").unwrap_or(false);
                            out.push(P {
                                name,
                                optional,
                                boolean,
                            });
                        }
                        "identifier" => out.push(P {
                            name: self.t(p).to_string(),
                            optional: false,
                            boolean: false,
                        }),
                        _ => {}
                    }
                }
            }
            Fam::Swift => {
                let holder = if n.kind() == "lambda_literal" {
                    match field(n, "type")
                        .and_then(|t| child_of_kind(t, "lambda_function_type_parameters"))
                    {
                        Some(h) => h,
                        None => return out,
                    }
                } else {
                    n
                };
                for (f, c) in fields(holder) {
                    if c.kind() == "parameter" || c.kind() == "lambda_parameter" {
                        let mut internal = None;
                        let mut label = None;
                        let mut ty = None;
                        for (pf, pc) in fields(c) {
                            match (pf, pc.kind()) {
                                (Some("external_name"), _) => label = Some(self.t(pc)),
                                (Some("name"), "simple_identifier") => internal = Some(self.t(pc)),
                                (Some("name"), _) => ty = Some(pc),
                                _ => {}
                            }
                        }
                        let name = internal.or(label).unwrap_or("").to_string();
                        let boolean = ty
                            .map(|t| matches!(self.t(t).trim(), "Bool" | "Bool?"))
                            .unwrap_or(false);
                        out.push(P {
                            name,
                            optional: false,
                            boolean,
                        });
                    } else if f == Some("default_value") {
                        if let Some(last) = out.last_mut() {
                            last.optional = true;
                            if c.kind() == "boolean_literal" {
                                last.boolean = true;
                            }
                        }
                    }
                }
            }
            Fam::Go => {
                let Some(list) = field(n, "parameters") else {
                    return out;
                };
                for p in named(list) {
                    let ty = field(p, "type");
                    let boolean = ty.map(|t| self.t(t).trim() == "bool").unwrap_or(false);
                    let variadic = p.kind() == "variadic_parameter_declaration";
                    let mut c = p.walk();
                    let names: Vec<Node> = p.children_by_field_name("name", &mut c).collect();
                    if names.is_empty() {
                        let name = ty.map(|t| self.t(t).to_string()).unwrap_or_default();
                        out.push(P {
                            name,
                            optional: variadic,
                            boolean,
                        });
                    }
                    for nm in names {
                        out.push(P {
                            name: self.t(nm).to_string(),
                            optional: variadic,
                            boolean,
                        });
                    }
                }
            }
        }
        out
    }

    /// One parameter, or each name bound by an object-destructuring parameter.
    fn js_params(&self, p: Node) -> Vec<P> {
        let (pattern, whole_optional) = match p.kind() {
            "assignment_pattern" => (field(p, "left"), true),
            "required_parameter" | "optional_parameter" => (
                field(p, "pattern"),
                p.kind() == "optional_parameter" || field(p, "value").is_some(),
            ),
            _ => (Some(p), false),
        };
        let Some(pattern) = pattern.filter(|x| x.kind() == "object_pattern") else {
            return vec![self.js_param(p)];
        };
        let is_bool = |v: Option<Node>| {
            v.map(|v| matches!(v.kind(), "true" | "false"))
                .unwrap_or(false)
        };
        let mut out = Vec::new();
        for c in named(pattern) {
            match c.kind() {
                "shorthand_property_identifier_pattern" => out.push(P {
                    name: self.t(c).to_string(),
                    optional: whole_optional,
                    boolean: false,
                }),
                "object_assignment_pattern" | "assignment_pattern" => {
                    let boolean = is_bool(field(c, "right"));
                    for name in field(c, "left")
                        .map(|l| js_pattern_names(l, self.src))
                        .unwrap_or_default()
                    {
                        out.push(P {
                            name,
                            optional: true,
                            boolean,
                        });
                    }
                }
                "pair_pattern" => {
                    let Some(v) = field(c, "value") else { continue };
                    let (target, optional, boolean) = if v.kind() == "assignment_pattern" {
                        (field(v, "left"), true, is_bool(field(v, "right")))
                    } else {
                        (Some(v), whole_optional, false)
                    };
                    for name in target
                        .map(|t| js_pattern_names(t, self.src))
                        .unwrap_or_default()
                    {
                        out.push(P {
                            name,
                            optional,
                            boolean,
                        });
                    }
                }
                _ => {
                    for name in js_pattern_names(c, self.src) {
                        out.push(P {
                            name,
                            optional: whole_optional,
                            boolean: false,
                        });
                    }
                }
            }
        }
        out
    }

    fn js_param(&self, p: Node) -> P {
        let boolean_value = |v: Option<Node>| {
            v.map(|v| matches!(v.kind(), "true" | "false"))
                .unwrap_or(false)
        };
        match p.kind() {
            "assignment_pattern" => {
                let left = field(p, "left");
                P {
                    name: left.map(|l| self.js_param_name(l)).unwrap_or_default(),
                    optional: true,
                    boolean: boolean_value(field(p, "right")),
                }
            }
            "required_parameter" | "optional_parameter" => {
                let value = field(p, "value");
                let ty = field(p, "type")
                    .map(|t| self.t(t).trim_start_matches(':').trim().to_string())
                    .unwrap_or_default();
                P {
                    name: field(p, "pattern")
                        .map(|x| self.js_param_name(x))
                        .unwrap_or_default(),
                    optional: p.kind() == "optional_parameter" || value.is_some(),
                    boolean: ty == "boolean" || boolean_value(value),
                }
            }
            _ => P {
                name: self.js_param_name(p),
                optional: false,
                boolean: false,
            },
        }
    }

    fn js_param_name(&self, p: Node) -> String {
        match p.kind() {
            "rest_pattern" => named(p)
                .into_iter()
                .next()
                .map(|i| self.t(i).to_string())
                .unwrap_or_else(|| self.t(p).to_string()),
            _ => collapse(self.t(p)),
        }
    }

    fn py_splat_name(&self, p: Node) -> String {
        match p.kind() {
            "list_splat_pattern" | "dictionary_splat_pattern" => named(p)
                .into_iter()
                .next()
                .map(|i| self.t(i).to_string())
                .unwrap_or_default(),
            _ => self.t(p).to_string(),
        }
    }

    // ---------------------------------------------------------------- forwarding

    fn forwards(&self, n: Node, params: &[P]) -> Option<String> {
        let mut names: HashSet<String> = HashSet::new();
        for p in params {
            names.insert(p.name.clone());
        }
        if self.fam == Fam::Js {
            // Destructured parameters: every bound name counts.
            if let Some(list) = field(n, "parameters") {
                for p in named(list) {
                    for nm in js_pattern_names(p, self.src) {
                        names.insert(nm);
                    }
                }
            }
        }
        if self.fam == Fam::Go {
            if let Some(recv) = field(n, "receiver") {
                for d in named(recv) {
                    if let Some(nm) = field(d, "name") {
                        names.insert(self.t(nm).to_string());
                    }
                }
            }
        }
        let stmts = self.body_statements(n)?;
        if stmts.len() != 1 {
            return None;
        }
        let call = self.unwrap_value(stmts[0])?;
        let (callee, args) = self.call_parts(call)?;
        for a in args {
            if !self.allowed_arg(a, &names) {
                return None;
            }
        }
        Some(clip(&collapse(self.t(callee)), 60))
    }

    /// Statements of a function body, comments dropped; an expression body is one statement.
    fn body_statements(&self, n: Node<'t>) -> Option<Vec<Node<'t>>> {
        match self.fam {
            Fam::Swift => {
                let holder = if n.kind() == "lambda_literal" {
                    n
                } else {
                    field(n, "body")?
                };
                match child_of_kind(holder, "statements") {
                    Some(s) => Some(named(s)),
                    None => Some(Vec::new()),
                }
            }
            Fam::Go => {
                let body = field(n, "body")?;
                match child_of_kind(body, "statement_list") {
                    Some(s) => Some(named(s)),
                    None => Some(Vec::new()),
                }
            }
            _ => {
                let body = field(n, "body")?;
                match body.kind() {
                    "statement_block" | "block" => {
                        let mut v = named(body);
                        if self.fam == Fam::Py && v.len() > 1 && is_docstring(v[0]) {
                            v.remove(0);
                        }
                        Some(v)
                    }
                    _ => Some(vec![body]),
                }
            }
        }
    }

    /// Strip `return`, `await`, `try`, expression statements and parentheses.
    fn unwrap_value(&self, mut n: Node<'t>) -> Option<Node<'t>> {
        for _ in 0..8 {
            let next = match (self.fam, n.kind()) {
                (_, "expression_statement")
                | (_, "parenthesized_expression")
                | (_, "await_expression")
                | (Fam::Py, "await")
                | (Fam::Rs, "try_expression")
                | (Fam::Rs, "return_expression")
                | (Fam::Js, "return_statement")
                | (Fam::Py, "return_statement") => named(n).into_iter().next(),
                (Fam::Swift, "control_transfer_statement") => {
                    let first = n.child(0).map(|c| self.t(c)).unwrap_or("");
                    if first != "return" {
                        return None;
                    }
                    field(n, "result")
                }
                (Fam::Swift, "try_expression") => field(n, "expr"),
                (Fam::Go, "return_statement") => {
                    let list = named(n).into_iter().next()?;
                    let items = named(list);
                    if items.len() != 1 {
                        return None;
                    }
                    Some(items[0])
                }
                _ => return Some(n),
            };
            n = next?;
        }
        Some(n)
    }

    /// (callee, arguments) when `n` is a call.
    fn call_parts(&self, n: Node<'t>) -> Option<(Node<'t>, Vec<Node<'t>>)> {
        match self.fam {
            Fam::Js | Fam::Rs | Fam::Go => {
                if n.kind() != "call_expression" {
                    return None;
                }
                let args = field(n, "arguments")?;
                if args.kind() != "arguments" && args.kind() != "argument_list" {
                    return None;
                }
                Some((field(n, "function")?, named(args)))
            }
            Fam::Py => {
                if n.kind() != "call" {
                    return None;
                }
                let args = field(n, "arguments")?;
                if args.kind() != "argument_list" {
                    return None;
                }
                Some((field(n, "function")?, named(args)))
            }
            Fam::Swift => {
                if n.kind() != "call_expression" {
                    return None;
                }
                let parts = named(n);
                let callee = *parts.first()?;
                let suffix = parts.iter().find(|c| c.kind() == "call_suffix")?;
                if child_of_kind(*suffix, "lambda_literal").is_some() {
                    return None;
                }
                let mut args = Vec::new();
                if let Some(va) = child_of_kind(*suffix, "value_arguments") {
                    for a in named(va) {
                        args.push(field(a, "value")?);
                    }
                }
                Some((callee, args))
            }
        }
    }

    fn allowed_arg(&self, a: Node, names: &HashSet<String>) -> bool {
        let k = a.kind();
        if is_literal(k) {
            return true;
        }
        match k {
            "identifier" | "simple_identifier" => names.contains(self.t(a)),
            "this" | "self" | "self_expression" => true,
            "spread_element"
            | "list_splat"
            | "dictionary_splat"
            | "reference_expression"
            | "variadic_argument" => named(a)
                .into_iter()
                .next()
                .map(|c| self.allowed_arg(c, names))
                .unwrap_or(false),
            "keyword_argument" => field(a, "value")
                .map(|v| self.allowed_arg(v, names))
                .unwrap_or(false),
            "member_expression"
            | "attribute"
            | "field_expression"
            | "selector_expression"
            | "navigation_expression" => {
                let mut cur = a;
                for _ in 0..64 {
                    let obj = match cur.kind() {
                        "member_expression" | "attribute" => field(cur, "object"),
                        "field_expression" => field(cur, "value"),
                        "selector_expression" => field(cur, "operand"),
                        "navigation_expression" => field(cur, "target"),
                        _ => break,
                    };
                    match obj {
                        Some(o) => cur = o,
                        None => return false,
                    }
                }
                matches!(cur.kind(), "this" | "self" | "self_expression")
                    || (matches!(cur.kind(), "identifier" | "simple_identifier")
                        && names.contains(self.t(cur)))
            }
            _ => false,
        }
    }

    // ---------------------------------------------------------------- protection

    fn push(
        &mut self,
        kind: ProtectionKind,
        node: Node,
        anchor_node: Node,
        func: Option<usize>,
    ) -> usize {
        let anchor = first_line(anchor_node);
        let head = head_at(self.src, anchor_node.start_byte());
        self.prots.push(RawProt {
            head,
            kind,
            start: anchor.min(first_line(node)),
            end: last_line(node),
            anchor,
            func,
            block: None,
            block_if_new: None,
            exits: true,
            wrap: None,
        });
        self.prots.len() - 1
    }

    fn detect(&mut self, n: Node<'t>, func: Option<usize>) {
        match self.fam {
            Fam::Js => self.detect_js(n, func),
            Fam::Py => self.detect_py(n, func),
            Fam::Rs => self.detect_rs(n, func),
            Fam::Swift => self.detect_swift(n, func),
            Fam::Go => self.detect_go(n, func),
        }
        self.detect_retry(n, func);
    }

    /// try/catch, try/except, do/catch: ErrorHandling, or one Swallow when every handler
    /// is empty, plus a Swallow for each empty handler of a try that also handles.
    fn handlers(
        &mut self,
        n: Node,
        body: Option<Node>,
        handlers: &[(Node, bool)],
        func: Option<usize>,
    ) {
        if handlers.is_empty() {
            return;
        }
        let block = body.and_then(block_range);
        if handlers.iter().all(|(_, empty)| *empty) {
            let h = handlers[0].0;
            let i = self.push(ProtectionKind::Swallow, h, h, func);
            self.prots[i].block = block;
            self.prots[i].block_if_new = Some(first_line(n));
            self.prots[i].wrap = Some(Wrap::Try);
            return;
        }
        let i = self.push(ProtectionKind::ErrorHandling, n, n, func);
        self.prots[i].block = block;
        self.prots[i].wrap = Some(Wrap::Try);
        for (h, empty) in handlers {
            if *empty {
                self.push(ProtectionKind::Swallow, *h, *h, func);
            }
        }
    }

    /// An `if` without `else`: a guard when it only exits, otherwise a candidate that
    /// counts only when it wraps old lines.
    fn guard_if(&mut self, n: Node, consequence: Option<Node>, exits: bool, func: Option<usize>) {
        let i = self.push(ProtectionKind::Guard, n, n, func);
        self.prots[i].block = consequence.and_then(block_range);
        self.prots[i].exits = exits;
        self.prots[i].wrap = Some(Wrap::If);
    }

    fn detect_js(&mut self, n: Node<'t>, func: Option<usize>) {
        match n.kind() {
            "try_statement" => {
                let mut hs = Vec::new();
                if let Some(h) = field(n, "handler") {
                    let empty = field(h, "body")
                        .map(|b| named(b).is_empty())
                        .unwrap_or(true);
                    hs.push((h, empty));
                }
                self.handlers(n, field(n, "body"), &hs, func);
            }
            "call_expression" => {
                let Some(f) = field(n, "function") else {
                    return;
                };
                if f.kind() != "member_expression" {
                    return;
                }
                let Some(prop) = field(f, "property") else {
                    return;
                };
                if self.t(prop) != "catch" {
                    return;
                }
                let Some(args) = field(n, "arguments") else {
                    return;
                };
                let Some(first) = named(args).into_iter().next() else {
                    return;
                };
                let swallow = if JS_FN_EXPR.contains(&first.kind()) {
                    match field(first, "body") {
                        Some(b) if b.kind() == "statement_block" => named(b).is_empty(),
                        Some(b) => {
                            matches!(b.kind(), "null" | "undefined")
                                || (b.kind() == "unary_expression" && self.t(b).starts_with("void"))
                        }
                        None => true,
                    }
                } else {
                    false
                };
                let kind = if swallow {
                    ProtectionKind::Swallow
                } else {
                    ProtectionKind::ErrorHandling
                };
                let anchor = first_line(prop);
                let end = last_line(n);
                let head = head_at(self.src, prop.start_byte());
                self.prots.push(RawProt {
                    head,
                    kind,
                    start: anchor,
                    end,
                    anchor,
                    func,
                    block: None,
                    block_if_new: None,
                    exits: true,
                    wrap: None,
                });
            }
            "if_statement" => {
                if field(n, "alternative").is_some()
                    || self.parent().map(|p| p.kind()) == Some("else_clause")
                {
                    return;
                }
                let cons = field(n, "consequence");
                let exits = cons
                    .map(|c| {
                        only_exits(
                            c,
                            &[
                                "return_statement",
                                "throw_statement",
                                "continue_statement",
                                "break_statement",
                            ],
                        )
                    })
                    .unwrap_or(false);
                self.guard_if(n, cons, exits, func);
            }
            "binary_expression" => {
                let op = field(n, "operator").map(|o| self.t(o)).unwrap_or("");
                let right = field(n, "right");
                if op == "??"
                    || (op == "||" && right.map(|r| self.js_default_literal(r)).unwrap_or(false))
                {
                    self.push(ProtectionKind::Fallback, n, n, func);
                }
            }
            "augmented_assignment_expression" => {
                let op = field(n, "operator").map(|o| self.t(o)).unwrap_or("");
                let right = field(n, "right");
                if op == "??="
                    || (op == "||=" && right.map(|r| self.js_default_literal(r)).unwrap_or(false))
                {
                    self.push(ProtectionKind::Fallback, n, n, func);
                }
            }
            "member_expression" | "subscript_expression" => {
                if let Some(oc) = child_of_kind(n, "optional_chain") {
                    self.push(ProtectionKind::Fallback, n, oc, func);
                }
            }
            _ => {}
        }
        if n.kind() == "call_expression" {
            if let Some(oc) = child_of_kind(n, "optional_chain") {
                self.push(ProtectionKind::Fallback, n, oc, func);
            }
        }
    }

    fn js_default_literal(&self, r: Node) -> bool {
        match r.kind() {
            "string" | "number" | "true" | "false" | "null" | "undefined" => true,
            "template_string" => child_of_kind(r, "template_substitution").is_none(),
            "array" | "object" => named(r).is_empty(),
            _ => false,
        }
    }

    fn detect_py(&mut self, n: Node<'t>, func: Option<usize>) {
        match n.kind() {
            "try_statement" => {
                let mut hs = Vec::new();
                for c in named(n) {
                    if c.kind() == "except_clause" || c.kind() == "except_group_clause" {
                        let body = child_of_kind(c, "block");
                        let empty = body
                            .map(|b| {
                                named(b).iter().all(|s| {
                                    s.kind() == "pass_statement"
                                        || (s.kind() == "expression_statement"
                                            && named(*s)
                                                .first()
                                                .map(|e| e.kind() == "ellipsis")
                                                .unwrap_or(false))
                                })
                            })
                            .unwrap_or(true);
                        hs.push((c, empty));
                    }
                }
                self.handlers(n, field(n, "body"), &hs, func);
            }
            "with_statement" => {
                let Some(clause) = child_of_kind(n, "with_clause") else {
                    return;
                };
                for item in named(clause) {
                    let Some(mut v) = field(item, "value") else {
                        continue;
                    };
                    if v.kind() == "as_pattern" {
                        match named(v).into_iter().next() {
                            Some(x) => v = x,
                            None => continue,
                        }
                    }
                    if v.kind() != "call" {
                        continue;
                    }
                    let callee = field(v, "function").map(|f| self.t(f)).unwrap_or("");
                    if callee == "suppress" || callee.ends_with(".suppress") {
                        let i = self.push(ProtectionKind::Swallow, n, n, func);
                        self.prots[i].block = field(n, "body").and_then(block_range);
                        self.prots[i].wrap = Some(Wrap::Try);
                        break;
                    }
                }
            }
            "if_statement" => {
                if field(n, "alternative").is_some() {
                    return;
                }
                let cons = field(n, "consequence");
                let exits = cons
                    .map(|c| {
                        only_exits(
                            c,
                            &[
                                "return_statement",
                                "raise_statement",
                                "continue_statement",
                                "break_statement",
                            ],
                        )
                    })
                    .unwrap_or(false);
                self.guard_if(n, cons, exits, func);
            }
            "boolean_operator" => {
                let op = field(n, "operator").map(|o| self.t(o)).unwrap_or("");
                if op != "or" {
                    return;
                }
                let lit = field(n, "right")
                    .map(|r| match r.kind() {
                        "string"
                        | "concatenated_string"
                        | "integer"
                        | "float"
                        | "true"
                        | "false"
                        | "none" => true,
                        "list" | "dictionary" | "tuple" => named(r).is_empty(),
                        _ => false,
                    })
                    .unwrap_or(false);
                if lit {
                    self.push(ProtectionKind::Fallback, n, n, func);
                }
            }
            "call" => {
                let Some(f) = field(n, "function") else {
                    return;
                };
                let argc = field(n, "arguments")
                    .filter(|a| a.kind() == "argument_list")
                    .map(|a| named(a).len())
                    .unwrap_or(0);
                let hit = match f.kind() {
                    "attribute" => {
                        field(f, "attribute")
                            .map(|a| self.t(a) == "get")
                            .unwrap_or(false)
                            && argc == 2
                    }
                    "identifier" => self.t(f) == "getattr" && argc == 3,
                    _ => false,
                };
                if hit {
                    self.push(ProtectionKind::Fallback, n, n, func);
                }
            }
            _ => {}
        }
    }

    fn detect_rs(&mut self, n: Node<'t>, func: Option<usize>) {
        match n.kind() {
            "call_expression" => {
                let Some(f) = field(n, "function") else {
                    return;
                };
                let last = self.callee_last(f).unwrap_or_default();
                if last == "catch_unwind" {
                    let i = self.push(ProtectionKind::ErrorHandling, n, n, func);
                    let closure_body = field(n, "arguments")
                        .and_then(|a| {
                            named(a)
                                .into_iter()
                                .find(|c| c.kind() == "closure_expression")
                        })
                        .and_then(|c| field(c, "body"));
                    self.prots[i].block = closure_body.and_then(block_range);
                    self.prots[i].wrap = Some(Wrap::Try);
                }
                if matches!(
                    last.as_str(),
                    "unwrap_or" | "unwrap_or_else" | "unwrap_or_default"
                ) && f.kind() == "field_expression"
                {
                    let anchor = field(f, "field").unwrap_or(n);
                    self.push(ProtectionKind::Fallback, n, anchor, func);
                }
            }
            "let_declaration" => {
                let pat = field(n, "pattern");
                if pat.map(|p| self.t(p) == "_").unwrap_or(false) {
                    let mut v = field(n, "value");
                    while let Some(x) = v {
                        if matches!(x.kind(), "try_expression" | "await_expression") {
                            v = named(x).into_iter().next();
                        } else {
                            break;
                        }
                    }
                    if v.map(|x| x.kind() == "call_expression").unwrap_or(false) {
                        self.push(ProtectionKind::Swallow, n, n, func);
                    }
                }
                if let Some(alt) = field(n, "alternative") {
                    let exits = self.rs_only_exits(alt);
                    if exits {
                        self.push(ProtectionKind::Guard, n, n, func);
                    }
                }
            }
            "expression_statement" => {
                let Some(e) = named(n).into_iter().next() else {
                    return;
                };
                if e.kind() == "call_expression" {
                    let is_ok = field(e, "function")
                        .filter(|f| f.kind() == "field_expression")
                        .and_then(|f| field(f, "field"))
                        .map(|x| self.t(x) == "ok")
                        .unwrap_or(false);
                    let no_args = field(e, "arguments")
                        .map(|a| named(a).is_empty())
                        .unwrap_or(false);
                    if is_ok && no_args {
                        self.push(ProtectionKind::Swallow, n, n, func);
                    }
                }
            }
            "if_expression" => {
                if field(n, "alternative").is_some()
                    || self.parent().map(|p| p.kind()) == Some("else_clause")
                {
                    return;
                }
                let cons = field(n, "consequence");
                let exits = cons.map(|c| self.rs_only_exits(c)).unwrap_or(false);
                self.guard_if(n, cons, exits, func);
            }
            _ => {}
        }
    }

    fn rs_only_exits(&self, block: Node) -> bool {
        let stmts = named(block);
        !stmts.is_empty()
            && stmts.iter().all(|s| {
                let e = if s.kind() == "expression_statement" {
                    match named(*s).into_iter().next() {
                        Some(e) => e,
                        None => return false,
                    }
                } else {
                    *s
                };
                match e.kind() {
                    "return_expression" | "continue_expression" | "break_expression" => true,
                    "macro_invocation" => {
                        let m = field(e, "macro").map(|m| self.t(m)).unwrap_or("");
                        let m = m.rsplit("::").next().unwrap_or(m);
                        matches!(m, "panic" | "unreachable" | "todo" | "unimplemented")
                    }
                    _ => false,
                }
            })
    }

    fn detect_swift(&mut self, n: Node<'t>, func: Option<usize>) {
        match n.kind() {
            "do_statement" => {
                let mut hs = Vec::new();
                let mut body = None;
                for c in named(n) {
                    match c.kind() {
                        "statements" if body.is_none() && hs.is_empty() => body = Some(c),
                        "catch_block" => {
                            let empty = child_of_kind(c, "statements")
                                .map(|s| named(s).is_empty())
                                .unwrap_or(true);
                            hs.push((c, empty));
                        }
                        _ => {}
                    }
                }
                self.handlers(n, body, &hs, func);
            }
            "try_expression" => {
                let op = child_of_kind(n, "try_operator")
                    .map(|o| collapse(self.t(o)))
                    .unwrap_or_default();
                if op != "try?" {
                    return;
                }
                let p = self.parent();
                match p.map(|p| p.kind()) {
                    Some("statements") => {
                        self.push(ProtectionKind::Swallow, n, n, func);
                    }
                    Some("assignment") => {
                        let p = p.unwrap();
                        let blank = field(p, "target")
                            .map(|t| self.t(t).trim() == "_")
                            .unwrap_or(false);
                        if blank {
                            self.push(ProtectionKind::Swallow, p, p, func);
                        } else {
                            self.push(ProtectionKind::Fallback, n, n, func);
                        }
                    }
                    _ => {
                        self.push(ProtectionKind::Fallback, n, n, func);
                    }
                }
            }
            "guard_statement" => {
                self.push(ProtectionKind::Guard, n, n, func);
            }
            "if_statement" => {
                if child_of_kind(n, "else").is_some()
                    || self.parent().map(|p| p.kind()) == Some("if_statement")
                {
                    return;
                }
                let cons = child_of_kind(n, "statements");
                let exits = cons
                    .map(|c| only_exits(c, &["control_transfer_statement"]))
                    .unwrap_or(false);
                self.guard_if(n, cons, exits, func);
            }
            "nil_coalescing_expression" => {
                self.push(ProtectionKind::Fallback, n, n, func);
            }
            _ => {}
        }
    }

    fn detect_go(&mut self, n: Node<'t>, func: Option<usize>) {
        match n.kind() {
            "call_expression" => {
                let f = field(n, "function");
                if f.map(|f| f.kind() == "identifier" && self.t(f) == "recover")
                    .unwrap_or(false)
                {
                    self.push(ProtectionKind::ErrorHandling, n, n, func);
                }
            }
            "assignment_statement" => {
                let op = field(n, "operator").map(|o| self.t(o)).unwrap_or("");
                if op != "=" {
                    return;
                }
                let left = field(n, "left").map(named).unwrap_or_default();
                let right = field(n, "right").map(named).unwrap_or_default();
                if !left.is_empty()
                    && left.iter().all(|l| self.t(*l) == "_")
                    && right.len() == 1
                    && right[0].kind() == "call_expression"
                {
                    self.push(ProtectionKind::Swallow, n, n, func);
                }
            }
            "if_statement" => {
                if field(n, "alternative").is_some()
                    || self.parent().map(|p| p.kind()) == Some("if_statement")
                {
                    return;
                }
                let cons = field(n, "consequence");
                let exits = cons.map(|c| self.go_only_exits(c)).unwrap_or(false);
                let idiom = exits && self.go_err_idiom(n);
                self.guard_if(n, cons, exits && !idiom, func);
            }
            _ => {}
        }
    }

    fn go_only_exits(&self, block: Node) -> bool {
        let stmts = match child_of_kind(block, "statement_list") {
            Some(l) => named(l),
            None => return false,
        };
        !stmts.is_empty()
            && stmts.iter().all(|s| match s.kind() {
                "return_statement" | "continue_statement" | "break_statement"
                | "goto_statement" => true,
                "expression_statement" => named(*s)
                    .first()
                    .filter(|c| c.kind() == "call_expression")
                    .and_then(|c| field(*c, "function"))
                    .map(|f| self.t(f) == "panic")
                    .unwrap_or(false),
                _ => false,
            })
    }

    /// `if err != nil { return ... }`
    fn go_err_idiom(&self, n: Node) -> bool {
        let Some(c) = field(n, "condition") else {
            return false;
        };
        if c.kind() != "binary_expression" {
            return false;
        }
        let op = field(c, "operator").map(|o| self.t(o)).unwrap_or("");
        let left = field(c, "left");
        let right = field(c, "right");
        let is_err = left
            .filter(|l| l.kind() == "identifier")
            .map(|l| {
                let t = self.t(l);
                t == "err" || t.ends_with("Err") || t.ends_with("err")
            })
            .unwrap_or(false);
        op == "!=" && is_err && right.map(|r| r.kind() == "nil").unwrap_or(false)
    }

    // ---------------------------------------------------------------- retry

    fn callee_last(&self, f: Node) -> Option<String> {
        let mut f = f;
        loop {
            let next = match (self.fam, f.kind()) {
                (Fam::Rs, "generic_function") => field(f, "function"),
                (Fam::Js, "parenthesized_expression") => named(f).into_iter().next(),
                _ => break,
            };
            f = next?;
        }
        match f.kind() {
            "identifier" | "simple_identifier" | "field_identifier" | "property_identifier" => {
                Some(self.t(f).to_string())
            }
            "scoped_identifier" => Some(self.t(field(f, "name")?).to_string()),
            _ => self.target_last(f),
        }
    }

    fn detect_retry(&mut self, n: Node<'t>, func: Option<usize>) {
        let sleeps: &[&str] = match self.fam {
            Fam::Js => &["sleep", "setTimeout", "delay"],
            Fam::Py | Fam::Rs => &["sleep"],
            Fam::Swift => &["sleep", "usleep"],
            Fam::Go => &["Sleep"],
        };
        let call_kind = if self.fam == Fam::Py {
            "call"
        } else {
            "call_expression"
        };
        if n.kind() == call_kind {
            let callee = if self.fam == Fam::Swift {
                named(n).into_iter().next()
            } else {
                field(n, "function")
            };
            if let Some(last) = callee.and_then(|c| self.callee_last(c)) {
                let low = last.to_lowercase();
                if sleeps.contains(&last.as_str())
                    || low.contains("retry")
                    || low.contains("backoff")
                {
                    self.push(ProtectionKind::Retry, n, n, func);
                }
            }
            return;
        }
        let mut names: Vec<Node> = Vec::new();
        match (self.fam, n.kind()) {
            (Fam::Js, "variable_declarator") => {
                names.extend(field(n, "name").filter(|x| x.kind() == "identifier"))
            }
            (
                Fam::Js,
                "function_declaration" | "generator_function_declaration" | "method_definition",
            ) => names.extend(field(n, "name")),
            (Fam::Js, "field_definition" | "public_field_definition") => {
                names.extend(field(n, "property").or_else(|| field(n, "name")))
            }
            (Fam::Py, "function_definition") => names.extend(field(n, "name")),
            (Fam::Py, "assignment") => {
                if let Some(l) = field(n, "left") {
                    match l.kind() {
                        "identifier" => names.push(l),
                        "attribute" => names.extend(field(l, "attribute")),
                        _ => {}
                    }
                }
            }
            (Fam::Rs, "let_declaration") => {
                names.extend(field(n, "pattern").filter(|x| x.kind() == "identifier"))
            }
            (Fam::Rs, "function_item" | "const_item" | "static_item") => {
                names.extend(field(n, "name"))
            }
            (Fam::Swift, "property_declaration") => {
                if let Some(p) = field(n, "name") {
                    names.push(field(p, "bound_identifier").unwrap_or(p));
                }
            }
            (Fam::Swift, "function_declaration") => names.extend(field(n, "name")),
            (Fam::Go, "var_spec" | "const_spec") => {
                let mut c = n.walk();
                names.extend(n.children_by_field_name("name", &mut c));
            }
            (Fam::Go, "short_var_declaration") => {
                if let Some(l) = field(n, "left") {
                    names.extend(named(l));
                }
            }
            (Fam::Go, "function_declaration" | "method_declaration") => {
                names.extend(field(n, "name"))
            }
            _ => {}
        }
        for nm in names {
            let low = self.t(nm).to_lowercase();
            if low.contains("retry") || low.contains("retries") || low.contains("backoff") {
                self.push(ProtectionKind::Retry, n, n, func);
                break;
            }
        }
    }
}

/// Text from `byte` to the end of its line, at most 200 characters.
fn head_at(src: &str, byte: usize) -> String {
    let mut end = (byte + 800).min(src.len());
    while end > byte && !src.is_char_boundary(end) {
        end -= 1;
    }
    let rest = src.get(byte..end).unwrap_or("");
    let line = rest.split('\n').next().unwrap_or("");
    clip(line.trim(), 200)
}

fn strip_quotes(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2 {
        let b = t.as_bytes();
        if (b[0] == b'\'' || b[0] == b'"' || b[0] == b'`') && b[t.len() - 1] == b[0] {
            return &t[1..t.len() - 1];
        }
    }
    t
}

pub(crate) fn string_content(s: &str) -> String {
    strip_quotes(s).to_string()
}

fn is_literal(k: &str) -> bool {
    matches!(
        k,
        "string"
            | "number"
            | "true"
            | "false"
            | "null"
            | "undefined"
            | "template_string"
            | "integer"
            | "float"
            | "none"
            | "concatenated_string"
            | "string_literal"
            | "raw_string_literal"
            | "integer_literal"
            | "float_literal"
            | "boolean_literal"
            | "char_literal"
            | "nil_literal"
            | "line_string_literal"
            | "multi_line_string_literal"
            | "real_literal"
            | "int_literal"
            | "interpreted_string_literal"
            | "rune_literal"
            | "nil"
            | "iota"
            | "imaginary_literal"
    )
}

fn is_docstring(n: Node) -> bool {
    n.kind() == "expression_statement" && named(n).len() == 1 && named(n)[0].kind() == "string"
}

/// The span of the statements inside a block (or the node itself when it is a single
/// statement); None for an empty block.
fn block_range(n: Node) -> Option<(u32, u32)> {
    match n.kind() {
        "statement_block" | "block" | "statements" | "function_body" | "statement_list" => {
            let mut inner = named(n);
            if n.kind() == "block" && inner.len() == 1 && inner[0].kind() == "statement_list" {
                inner = named(inner[0]);
            }
            let first = inner.first()?;
            let last = inner.last()?;
            Some((first_line(*first), last_line(*last)))
        }
        _ => Some((first_line(n), last_line(n))),
    }
}

/// Every statement in the body is one of `kinds` (a single statement body included).
fn only_exits(body: Node, kinds: &[&str]) -> bool {
    let stmts = match body.kind() {
        "statement_block" | "block" | "statements" => named(body),
        _ => vec![body],
    };
    !stmts.is_empty() && stmts.iter().all(|s| kinds.contains(&s.kind()))
}

/// Names bound by a JavaScript binding pattern.
pub(crate) fn js_pattern_names(p: Node, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![p];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                out.push(txt(n, src).to_string())
            }
            "pair_pattern" => stack.extend(field(n, "value")),
            "assignment_pattern" | "object_assignment_pattern" => stack.extend(field(n, "left")),
            "required_parameter" | "optional_parameter" => stack.extend(field(n, "pattern")),
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                let mut kids = named(n);
                kids.reverse();
                stack.extend(kids);
            }
            _ => {}
        }
    }
    out
}

fn rust_type_base(t: Node, src: &str) -> String {
    let mut t = t;
    for _ in 0..16 {
        let next = match t.kind() {
            "generic_type" => field(t, "type"),
            "scoped_type_identifier" => field(t, "name"),
            "reference_type" | "pointer_type" => field(t, "type"),
            _ => break,
        };
        match next {
            Some(n) => t = n,
            None => break,
        }
    }
    let s = txt(t, src);
    s.split('<').next().unwrap_or(s).trim().to_string()
}

fn rust_is_option(t: Node, src: &str) -> bool {
    if t.kind() != "generic_type" {
        return false;
    }
    let base = field(t, "type").map(|b| txt(b, src)).unwrap_or("");
    base == "Option" || base.ends_with("::Option")
}
