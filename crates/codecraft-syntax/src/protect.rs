//! Which protective constructs a change introduced.
//!
//! A construct is a candidate when its first line is in `added_ignoring_space`. Two rules
//! keep edited or moved old constructs out:
//!
//! * Wrapping constructs (try/do with a handler, `with suppress`, `catch_unwind`, an `if`
//!   without `else` around old code) are not reported when the old version of the function
//!   had a construct of the same class whose block holds at least half of the old code lines
//!   the new one wraps: a condition or handler was edited, nothing was newly wrapped.
//! * Guard clauses, Swallow, Fallback and Retry are paired by position. The crate diffs the
//!   two texts by lines (all whitespace removed); within one change block and one kind, old
//!   constructs on removed lines and candidates on added lines are paired one to one, most
//!   shared tokens first, then longest common prefix. A paired candidate is an edited construct and is not reported. An
//!   unpaired candidate is also dropped when a construct of the same kind with the same
//!   trimmed first line disappeared from the same function (it moved within the function).

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use similar::{capture_diff_slices_deadline, Algorithm, DiffOp};

use crate::scan::{RawProt, Scan, Wrap};
use crate::tree::{clip, is_code_line, Fam};
use crate::{Lines, Protection, ProtectionKind};

/// Kinds that are paired by position.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Cat {
    GuardClause,
    Swallow,
    Fallback,
    Retry,
}

fn cat(p: &RawProt) -> Option<Cat> {
    match p.kind {
        ProtectionKind::Guard if p.exits => Some(Cat::GuardClause),
        ProtectionKind::Guard | ProtectionKind::ErrorHandling => None,
        ProtectionKind::Swallow => Some(Cat::Swallow),
        ProtectionKind::Fallback => Some(Cat::Fallback),
        ProtectionKind::Retry => Some(Cat::Retry),
    }
}

/// Fallback and Retry: one construct per line.
fn dedupe(prots: &[RawProt]) -> Vec<&RawProt> {
    let mut seen: HashSet<(u8, u32)> = HashSet::new();
    prots
        .iter()
        .filter(|p| {
            !matches!(p.kind, ProtectionKind::Fallback | ProtectionKind::Retry)
                || seen.insert((p.kind as u8, p.anchor))
        })
        .collect()
}

fn tokens(s: &str) -> HashSet<&str> {
    s.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
        .collect()
}

fn line_text<'a>(lines: &[&'a str], l: u32) -> &'a str {
    lines
        .get((l as usize).wrapping_sub(1))
        .copied()
        .unwrap_or("")
}

fn hash_of(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Line hashes with all whitespace removed (re-indented lines compare equal).
fn ws_hashes(lines: &[&str]) -> Vec<u64> {
    lines
        .iter()
        .map(|l| {
            let mut h = DefaultHasher::new();
            for c in l.chars().filter(|c| !c.is_whitespace()) {
                c.hash(&mut h);
            }
            h.finish()
        })
        .collect()
}

/// Change-block id of every line (index 0 = line 1): None for equal lines.
fn change_blocks(before: &[&str], after: &[&str]) -> (Vec<Option<u32>>, Vec<Option<u32>>) {
    let (b, a) = (ws_hashes(before), ws_hashes(after));
    let mut old = vec![None; b.len()];
    let mut new = vec![None; a.len()];
    let deadline = Instant::now() + Duration::from_millis(250);
    let mut block = 0u32;
    let mut open = false;
    for op in capture_diff_slices_deadline(Algorithm::Myers, &b, &a, Some(deadline)) {
        let (o, n) = match op {
            DiffOp::Equal { .. } => {
                open = false;
                continue;
            }
            DiffOp::Delete {
                old_index, old_len, ..
            } => (old_index..old_index + old_len, 0..0),
            DiffOp::Insert {
                new_index, new_len, ..
            } => (0..0, new_index..new_index + new_len),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => (
                old_index..old_index + old_len,
                new_index..new_index + new_len,
            ),
        };
        if !open {
            block += 1;
            open = true;
        }
        for i in o {
            if let Some(x) = old.get_mut(i) {
                *x = Some(block);
            }
        }
        for i in n {
            if let Some(x) = new.get_mut(i) {
                *x = Some(block);
            }
        }
    }
    (old, new)
}

/// Trimmed code lines of `lines` in `s..=e` as a multiset.
fn code_multiset<'a>(lines: &[&'a str], s: u32, e: u32, fam: Fam) -> HashMap<&'a str, u32> {
    let mut m = HashMap::new();
    let e = e.min(lines.len() as u32);
    for l in s.max(1)..=e {
        let t = line_text(lines, l);
        if is_code_line(t, fam) {
            *m.entry(t.trim()).or_insert(0) += 1;
        }
    }
    m
}

pub(crate) struct Inputs<'a> {
    pub fam: Fam,
    pub after: &'a Scan,
    pub before: &'a Scan,
    /// For each function of `after`, its partner in `before`.
    pub pair: &'a [Option<usize>],
    pub file_is_new: bool,
    pub after_lines: &'a [&'a str],
    pub before_lines: &'a [&'a str],
    pub added_ignoring_space: &'a [Lines],
}

pub(crate) fn select(inp: &Inputs) -> Vec<Protection> {
    let fam = inp.fam;
    let n = inp.after_lines.len();
    // new[l]: line l is in added_ignoring_space; old_code[l]: lines 1..=l that are code
    // and not new (prefix sums, so a block's count is O(1)).
    let mut new = vec![false; n + 2];
    for r in inp.added_ignoring_space {
        let s = (r.start.max(1) as usize).min(n + 1);
        let e = (r.end as usize).min(n);
        for flag in new.iter_mut().take(e + 1).skip(s) {
            *flag = true;
        }
    }
    let mut old_code = vec![0u32; n + 1];
    for l in 1..=n {
        let code = !new[l] && is_code_line(inp.after_lines[l - 1], fam);
        old_code[l] = old_code[l - 1] + code as u32;
    }
    let is_new = |l: u32| inp.file_is_new || new.get(l as usize).copied().unwrap_or(false);
    let wraps = |s: u32, e: u32| -> u32 {
        if inp.file_is_new {
            return 0;
        }
        let s = (s as usize).max(1);
        let e = (e as usize).min(n);
        if s > e {
            return 0;
        }
        old_code[e] - old_code[s - 1]
    };

    let after = dedupe(&inp.after.prots);
    let before = dedupe(&inp.before.prots);

    // The old scope of an `after` function: Some(Some(j)) function j, Some(None) file
    // level, None a function that did not exist.
    let old_scope = |func: Option<usize>| -> Option<Option<usize>> {
        if inp.file_is_new {
            return None;
        }
        match func {
            None => Some(None),
            Some(i) => inp.pair.get(i).copied().flatten().map(Some),
        }
    };
    let mut before_wraps: HashMap<(Option<usize>, Wrap), Vec<&RawProt>> = HashMap::new();
    for p in &before {
        if let (Some(w), Some(_)) = (p.wrap, p.block) {
            before_wraps.entry((p.func, w)).or_default().push(p);
        }
    }

    struct Cand<'p> {
        p: &'p RawProt,
        w: u32,
    }
    let mut keep: Vec<Cand> = Vec::new();
    let mut paired_kinds: Vec<Cand> = Vec::new();
    for p in &after {
        if !is_new(p.anchor) {
            continue;
        }
        let mut w = match (p.block, p.block_if_new) {
            (Some((s, e)), Some(l)) if is_new(l) => wraps(s, e),
            (Some((s, e)), None) => wraps(s, e),
            _ => 0,
        };
        if let (Some(class), Some((s, e)), true) = (p.wrap, p.block, w > 0) {
            if let Some(scope) = old_scope(p.func) {
                if was_wrapped_before(inp, &new, class, scope, s, e, &before_wraps) {
                    if p.kind == ProtectionKind::Swallow {
                        w = 0;
                    } else {
                        continue;
                    }
                }
            }
        }
        if p.kind == ProtectionKind::Guard && !p.exits && w == 0 {
            continue;
        }
        match cat(p) {
            Some(_) if !inp.file_is_new && (w == 0 || p.kind != ProtectionKind::Guard) => {
                paired_kinds.push(Cand { p, w })
            }
            _ => keep.push(Cand { p, w }),
        }
    }

    if !paired_kinds.is_empty() {
        let (old_block, new_block) = change_blocks(inp.before_lines, inp.after_lines);
        let block_of =
            |v: &[Option<u32>], l: u32| v.get((l as usize).wrapping_sub(1)).copied().flatten();

        // Old constructs by (block, kind).
        let mut olds: HashMap<(u32, Cat), Vec<usize>> = HashMap::new();
        for (i, p) in before.iter().enumerate() {
            if let (Some(c), Some(b)) = (cat(p), block_of(&old_block, p.anchor)) {
                olds.entry((b, c)).or_default().push(i);
            }
        }
        // Candidates by (block, kind); a candidate on a line the crate's own diff calls
        // equal stays unpaired.
        let mut groups: HashMap<(u32, Cat), Vec<usize>> = HashMap::new();
        let mut unpaired: Vec<usize> = Vec::new();
        for (i, c) in paired_kinds.iter().enumerate() {
            let k = cat(c.p).expect("paired kinds have a category");
            match block_of(&new_block, c.p.anchor) {
                Some(b) => groups.entry((b, k)).or_default().push(i),
                None => unpaired.push(i),
            }
        }
        let mut used_old: HashSet<usize> = HashSet::new();
        for (key, cands) in &groups {
            let Some(old_ids) = olds.get(key) else {
                unpaired.extend(cands);
                continue;
            };
            // Greedy one-to-one pairing, most shared tokens first, earlier lines on ties.
            // A huge block (a minified line) pairs in order instead, to stay linear.
            let mut done_c: HashSet<usize> = HashSet::new();
            if cands.len() * old_ids.len() > 10_000 {
                for (&ci, &oi) in cands.iter().zip(old_ids.iter()) {
                    done_c.insert(ci);
                    used_old.insert(oi);
                }
            } else {
                let theirs: Vec<HashSet<&str>> =
                    old_ids.iter().map(|&oi| tokens(&before[oi].head)).collect();
                // (shared tokens, common prefix, candidate line, old line, ci, oi)
                let mut scores: Vec<(usize, usize, u32, u32, usize, usize)> = Vec::new();
                for &ci in cands {
                    let head = &paired_kinds[ci].p.head;
                    let mine = tokens(head);
                    for (k, &oi) in old_ids.iter().enumerate() {
                        let s = mine.intersection(&theirs[k]).count();
                        let prefix = head
                            .chars()
                            .zip(before[oi].head.chars())
                            .take_while(|(a, b)| a == b)
                            .count();
                        scores.push((
                            s,
                            prefix,
                            paired_kinds[ci].p.anchor,
                            before[oi].anchor,
                            ci,
                            oi,
                        ));
                    }
                }
                scores.sort_by(|a, b| {
                    b.0.cmp(&a.0)
                        .then(b.1.cmp(&a.1))
                        .then(a.2.cmp(&b.2))
                        .then(a.3.cmp(&b.3))
                });
                for (_, _, _, _, ci, oi) in scores {
                    if done_c.contains(&ci) || used_old.contains(&oi) {
                        continue;
                    }
                    done_c.insert(ci);
                    used_old.insert(oi);
                }
            }
            unpaired.extend(cands.iter().filter(|c| !done_c.contains(c)));
        }

        // Moved within a function: an unpaired old construct on a removed line with the
        // same kind, function and trimmed first line.
        let mut line_hash_b: HashMap<u32, u64> = HashMap::new();
        let mut gone: HashMap<(Option<usize>, Cat, u64), u32> = HashMap::new();
        for (i, p) in before.iter().enumerate() {
            if used_old.contains(&i) || block_of(&old_block, p.anchor).is_none() {
                continue;
            }
            if let Some(c) = cat(p) {
                let h = *line_hash_b
                    .entry(p.anchor)
                    .or_insert_with(|| hash_of(line_text(inp.before_lines, p.anchor).trim()));
                *gone.entry((p.func, c, h)).or_insert(0) += 1;
            }
        }
        let mut line_hash_a: HashMap<u32, u64> = HashMap::new();
        unpaired.sort_unstable();
        for ci in unpaired {
            let c = &paired_kinds[ci];
            let k = cat(c.p).expect("paired kinds have a category");
            if let Some(scope) = old_scope(c.p.func) {
                let h = *line_hash_a
                    .entry(c.p.anchor)
                    .or_insert_with(|| hash_of(line_text(inp.after_lines, c.p.anchor).trim()));
                if let Some(cnt) = gone.get_mut(&(scope, k, h)) {
                    if *cnt > 0 {
                        *cnt -= 1;
                        continue;
                    }
                }
            }
            keep.push(Cand { p: c.p, w: c.w });
        }
    }

    let mut out: Vec<Protection> = keep
        .into_iter()
        .map(|Cand { p, w }| {
            let (function, function_is_new) = match p.func {
                Some(i) => (
                    Some(inp.after.funcs[i].qual.clone()),
                    inp.file_is_new || inp.pair.get(i).copied().flatten().is_none(),
                ),
                None => (None, inp.file_is_new),
            };
            Protection {
                kind: p.kind,
                lines: Lines {
                    start: p.start,
                    end: p.end,
                },
                function,
                function_is_new,
                wraps_existing_lines: w,
                text: clip(line_text(inp.after_lines, p.anchor).trim(), 100),
            }
        })
        .collect();
    out.sort_by_key(|p| (p.lines.start, p.lines.end, p.kind as u8));
    out
}

/// Did the old function have a construct of the same class whose block holds at least
/// half of the old lines this one wraps?
fn was_wrapped_before(
    inp: &Inputs,
    new: &[bool],
    class: Wrap,
    scope: Option<usize>,
    s: u32,
    e: u32,
    before_wraps: &HashMap<(Option<usize>, Wrap), Vec<&RawProt>>,
) -> bool {
    let Some(olds) = before_wraps.get(&(scope, class)) else {
        return false;
    };
    let mut wrapped: Vec<&str> = Vec::new();
    let e = e.min(inp.after_lines.len() as u32);
    for l in s.max(1)..=e {
        if new.get(l as usize).copied().unwrap_or(false) {
            continue;
        }
        let t = line_text(inp.after_lines, l);
        if is_code_line(t, inp.fam) {
            wrapped.push(t.trim());
        }
    }
    if wrapped.is_empty() {
        return false;
    }
    olds.iter().any(|o| {
        let Some((os, oe)) = o.block else {
            return false;
        };
        let mut m = code_multiset(inp.before_lines, os, oe, inp.fam);
        let mut hit = 0;
        for t in &wrapped {
            if let Some(c) = m.get_mut(t) {
                if *c > 0 {
                    *c -= 1;
                    hit += 1;
                }
            }
        }
        hit * 2 >= wrapped.len()
    })
}
