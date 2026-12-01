//! `trace.realize` turns colouring edits into bounded source variants with optional compiler measurements.
//! GC/2.7 numbering replays use the register and instruction provenance in `evidence`.
//!
//! The older heuristics find vregs in the traced source through their definitions
//! and uses (the trace's instruction lines, inside the function's own braces) and their names (`--cse`'s: a local
//! of the source, a common subexpression's temporary, or another temporary). The rewrites, by edit:
//!
//! * `move` and `order` of a named local: its declaration's qualifier and signedness (`T* x` / `T* const x`,
//!   `int` / `unsigned int`), its declaration moved beside the anchor's, its initializer split from it, or the
//!   local made a temporary (its one use given its initializer); a `move`'s anchor, when a local, its
//!   declaration's qualifier and signedness too;
//! * `move` and `order` of a temporary: the temporary named (`__typeof__(e) temp = e;`, with and without
//!   `const`), and the declarations on its definition's statement as for a local;
//! * `drop`: a local made a temporary; a temporary's comparison with zero spelled `e ? 1 : 0`, or it named;
//! * `degree +`, `neighbours +` and `link`: a use extended (its last statement swapped with the next);
//! * `degree -`, `neighbours -` and `unlink`: the definition split (`x = a op b;` as `x = a; x op= b;`), started
//!   later, or a part of it named.
//!
//! The rewrites read the source as text (there is no C++ parser): a variant that does not compile is reported so
//! by its row. A statement swap is only made between statements without calls whose identifiers are disjoint, so
//! that it keeps the function's meaning; the others (a hoisted call, a changed type) can change it, and a row that
//! matches is a suggestion to review, not a proof.
use crate::{
    Call, Method,
    colouring::{class_of, describe, edits, loaded, one},
};
use anyhow::{Context, Result, ensure};
use mwcc_experiment::plan::Candidate;
use mwcc_mutation::{
    ASSIGNMENT, CONST, Code, Declaration, IDENT, KEYWORDS, Span, Statement, Variant, calls,
    declaration, declaration_variants, function_span, ident_char, identifiers, indent_of,
    inline_local, move_declaration, next_statement, split_initializer, statement, whole_lines,
};
use mwcc_oracle_core::{
    colouring::{self, Edit},
    cse,
    trace::{Allocation, Round},
    version::class_name,
};
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

mod evidence;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RealizeParams {
    /// The loaded trace (`trace.load`), whose source text it rewrites.
    pub trace: String,
    pub function: Option<String>,
    /// GPR (default), FPR, VR or CR.
    pub class: Option<String>,
    /// One solution's edits, as `trace.search` gives them (`["move", 97, "after", 33]`, ...).
    #[schemars(with = "Vec<Value>")]
    pub edits: Vec<Value>,
    /// The candidates kept (default 8 for GC/2.7 numbering replays, 32 otherwise).
    pub limit: Option<usize>,
    /// Compile the captured source and its candidates with this unit's build recipe.
    pub evaluate: Option<evidence::EvaluateParams>,
    /// Give the report's lines (`text`).
    #[serde(default)]
    pub text: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RealizeResult {
    pub function: String,
    pub class: String,
    /// The file the candidates change, as an experiment's plan names it.
    pub file: String,
    /// Source and provenance evidence for the virtual registers named by the replay.
    #[schemars(with = "Vec<Value>")]
    pub vregs: Vec<Value>,
    /// `experiment.run`'s candidates (`space: {"list": candidates}`), complete files each labelled `suggested`.
    #[schemars(with = "Vec<Value>")]
    pub candidates: Vec<Value>,
    /// Each candidate's change, by name: the lines it changes, before and after.
    #[schemars(with = "BTreeMap<String, Value>")]
    pub changes: BTreeMap<String, Value>,
    /// What no rewrite was found for, and why.
    pub skipped: Vec<String>,
    /// The variants found before `limit` kept some.
    pub found: usize,
    /// Allocation replay, control comparison and measured candidate effects, when requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evaluation: Option<evidence::Evaluation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<Vec<String>>,
}

fn source_function_name(function: &str, link: &str) -> String {
    let destructor = link.strip_prefix("__dt__");
    let owner = destructor
        .or_else(|| link.strip_prefix("__ct__"))
        .and_then(|encoded| mwcc_oracle_core::inline_calibrate::demangle_type(encoded).ok());
    let name = owner.as_deref().unwrap_or(function);
    let short = name
        .rsplit("::")
        .next()
        .unwrap_or(name)
        .split('<')
        .next()
        .unwrap_or("");
    if destructor.is_some() && owner.is_some() {
        format!("~{short}")
    } else {
        short.to_owned()
    }
}

/// The postfix expressions (calls, members, elements) and call arguments in a statement worth naming.
fn subexpressions(code: &Code, s: &Statement) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = vec![];
    let text = code.code(s.start, s.end);
    // (only what is evaluated unconditionally: before any `&&`, `||` or `?`)
    let limit = ["&&", "||", "?"]
        .iter()
        .filter_map(|op| text.find(op))
        .min()
        .map_or(s.end, |p| s.start + p);
    let b = &code.code;
    let mut i = s.start;
    while i < limit {
        if b[i] == b'(' {
            let Some(close) = code.matching(i) else { break };
            // (a call: the name and the postfix chain before it)
            let mut from = i;
            let mut j = i;
            while j > s.start && b[j - 1].is_ascii_whitespace() {
                j -= 1;
            }
            if j > s.start && ident_char(b[j - 1]) {
                let mut k = j;
                loop {
                    while k > s.start && ident_char(b[k - 1]) {
                        k -= 1;
                    }
                    let word = code.code(k, j);
                    if KEYWORDS.contains(&word) || word.is_empty() {
                        break;
                    }
                    from = k;
                    // (`a.b`, `a->b`, `a::b`)
                    let chain = [".", "->", "::"]
                        .iter()
                        .find(|op| code.code(s.start, k).ends_with(**op));
                    match chain {
                        Some(op) => {
                            let mut m = k - op.len();
                            if m > s.start && matches!(b[m - 1], b')' | b']') {
                                let Some(open) = code.matching_back(m - 1) else {
                                    break;
                                };
                                m = open;
                                from = m;
                                k = m;
                                j = m;
                                if m > s.start && ident_char(b[m - 1]) {
                                    continue;
                                }
                                break;
                            }
                            k = m;
                            j = m;
                        }
                        None => break,
                    }
                }
                let word = code.code(from, i).trim();
                let callee = word.rsplit(['.', ':', '>', ' ']).next().unwrap_or("");
                if from < i && !KEYWORDS.contains(&callee) && !callee.ends_with("_cast") {
                    // (to the end of the chain after it)
                    let mut to = close + 1;
                    loop {
                        let rest = code.code(to, s.end);
                        if let Some(r) = rest.strip_prefix('.').or_else(|| rest.strip_prefix("->"))
                        {
                            let word = IDENT.find(r).filter(|m| m.start() == 0);
                            let Some(word) = word else { break };
                            to += rest.len() - r.len() + word.end();
                        } else if rest.starts_with('(') || rest.starts_with('[') {
                            let Some(c) = code.matching(to) else { break };
                            to = c + 1;
                        } else {
                            break;
                        }
                    }
                    out.push((from, to));
                }
            }
            // (each argument that is not a name or a literal)
            let mut depth = 0;
            let mut arg = i + 1;
            for (k, &byte) in b.iter().enumerate().take(close + 1).skip(i + 1) {
                match byte {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' if depth > 0 => depth -= 1,
                    b',' | b')' if depth == 0 => {
                        let text = code.code(arg, k);
                        let trimmed = text.trim();
                        if !trimmed.is_empty()
                            && !trimmed.bytes().all(|c| ident_char(c) || c == b'.')
                        {
                            let lead = text.len() - text.trim_start().len();
                            out.push((arg + lead, arg + lead + trimmed.len()));
                        }
                        arg = k + 1;
                    }
                    _ => (),
                }
            }
        }
        i += 1;
    }
    // (an assignment or initializer's right side)
    let text = code.code(s.start, s.end);
    if let Some(eq) = text.find('=').filter(|&p| {
        let t = text.as_bytes();
        t.get(p + 1) != Some(&b'=')
            && !matches!(t.get(p.wrapping_sub(1)), Some(b'=' | b'!' | b'<' | b'>'))
    }) {
        let rhs = &text[eq + 1..text.len() - 1];
        let lead = rhs.len() - rhs.trim_start().len();
        let from = s.start + eq + 1 + lead;
        let to = from + rhs.trim().len();
        if from < to && from < limit {
            out.push((from, to));
        }
    }
    let mut seen = BTreeSet::new();
    // (not the statement's whole expression: a call statement's value may be void)
    let whole = code
        .code(s.start, s.end)
        .trim_end_matches(';')
        .trim_end()
        .len();
    out.retain(|&(from, to)| {
        let t = code.code(from, to);
        from < limit
            && !(from == s.start && to - from == whole)
            && to <= s.end
            && seen.insert((from, to))
            && !t.contains("++")
            && !t.contains("--")
            && !t.contains("&&")
            && !t.contains("||")
            && !ASSIGNMENT.is_match(t)
    });
    out
}

/// A temporary named at its statement: `__typeof__(e) temp = e;` (with and without `const`: GC 2.7 refuses
/// `__typeof__(e) const`) for each of its expressions, those sharing the tree's names first.
fn name_temporary(
    code: &Code,
    s: &Statement,
    v: u32,
    tree: Option<&str>,
    taken: &BTreeSet<String>,
) -> Vec<Variant> {
    // (a statement that starts its line: what is inserted before it stays out of a loop on the line)
    let line_start = code.line_start(code.line(s.start));
    if !(s.simple() || s.word == "return" || (s.word == "if" || s.word == "switch"))
        || !code.code(line_start, s.start).trim().is_empty()
    {
        return vec![];
    }
    let mut name = format!("temp{v}");
    while taken.contains(&name) {
        name.push('_');
    }
    let wanted = tree.map(identifiers).unwrap_or_default();
    let mut found = subexpressions(code, s);
    // (the expressions sharing most names with the temporary's tree first, then the smaller)
    found.sort_by_key(|&(from, to)| {
        let shared = identifiers(code.code(from, to))
            .intersection(&wanted)
            .count();
        (std::cmp::Reverse(shared), to - from)
    });
    let indent = indent_of(code, s.start);
    let mut out = vec![];
    for (from, to) in found {
        let e = code.src(from, to);
        for constant in ["", "const "] {
            out.push(Variant {
                what: format!(
                    "line {}: `{}` named {name}{}",
                    code.line(from),
                    e,
                    if constant.is_empty() { "" } else { " (const)" }
                ),
                replacements: vec![
                    (
                        line_start,
                        line_start,
                        format!("{indent}{constant}__typeof__({e}) {name} = {e};\n"),
                    ),
                    (from, to, name.clone()),
                ],
            });
        }
    }
    out
}

/// A comparison with zero spelled as a choice: `e != 0` as `e ? TRUE : FALSE` (each pair the file names, then
/// `true`/`false` and `1`/`0`), `e == 0` the other way round.
fn spell_boolean(code: &Code, s: &Statement) -> Vec<Variant> {
    static CMP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"([A-Za-z_][\w.\->]*(?:\[[^\]]*\])?)\s*(!=|==)\s*0\b").unwrap()
    });
    let names = identifiers(std::str::from_utf8(&code.code).unwrap_or(""));
    let mut pairs: Vec<(String, String)> = names
        .iter()
        .filter_map(|n| {
            let yes = n.strip_suffix("FALSE").map(|p| format!("{p}TRUE"))?;
            names.contains(&yes).then(|| (yes, n.clone()))
        })
        .collect();
    pairs.push(("true".into(), "false".into()));
    pairs.push(("1".into(), "0".into()));
    let text = code.code(s.start, s.end);
    let mut out = vec![];
    for c in CMP.captures_iter(text) {
        let m = c.get(0).unwrap();
        let e = c.get(1).unwrap().as_str();
        for (yes, no) in &pairs {
            let (a, b) = if &c[2] == "!=" { (yes, no) } else { (no, yes) };
            let new = format!("{e} ? {a} : {b}");
            out.push(Variant {
                what: format!(
                    "line {}: `{}` as `{new}`",
                    code.line(s.start + m.start()),
                    m.as_str()
                ),
                replacements: vec![(s.start + m.start(), s.start + m.end(), new)],
            });
        }
    }
    out
}

/// The statement swapped with the next one (both without calls, their identifiers disjoint).
fn swap_next(code: &Code, span: Span, s: &Statement, why: &str) -> Option<Variant> {
    let next = next_statement(code, span, s.end)?;
    if !s.simple() || !next.simple() {
        return None;
    }
    let (a, b) = (code.code(s.start, s.end), code.code(next.start, next.end));
    if calls(a) || calls(b) || !identifiers(a).is_disjoint(&identifiers(b)) {
        return None;
    }
    Some(Variant {
        what: format!(
            "lines {} and {} swapped ({why})",
            code.line(s.start),
            code.line(next.start)
        ),
        replacements: vec![
            (s.start, s.end, code.src(next.start, next.end).to_owned()),
            (next.start, next.end, code.src(s.start, s.end).to_owned()),
        ],
    })
}

/// `[T] x = a op b;` as `[T] x = a; x op= b;` at the last top-level binary operator.
fn split_expression(code: &Code, s: &Statement) -> Option<Variant> {
    if !s.simple() {
        return None;
    }
    let text = code.code(s.start, s.end);
    let eq = text
        .find('=')
        .filter(|&p| text.as_bytes().get(p + 1) != Some(&b'='))?;
    let left = text[..eq].trim_end();
    if left.ends_with(['!', '<', '>', '+', '-', '*', '/', '|', '&', '^', '%'])
        || CONST.is_match(left)
        || left.contains('&')
    {
        return None;
    }
    let lhs = IDENT.find_iter(left).last()?.as_str();
    if !left.ends_with(lhs) {
        return None;
    }
    let rhs_from = eq + 1;
    let bytes = text.as_bytes();
    let mut depth = 0;
    let mut split = None;
    for k in rhs_from..text.len() - 1 {
        match bytes[k] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'?' | b':' if depth == 0 => return None,
            op @ (b'+' | b'-' | b'*' | b'|' | b'^' | b'&') if depth == 0 => {
                let prev = text[rhs_from..k].trim_end().as_bytes().last().copied();
                let doubled = bytes.get(k + 1) == Some(&op) || (k > 0 && bytes[k - 1] == op);
                let arrow = op == b'-' && bytes.get(k + 1) == Some(&b'>');
                if !doubled
                    && !arrow
                    && prev.is_some_and(|p| ident_char(p) || p == b')' || p == b']')
                {
                    split = Some(k);
                }
            }
            _ => (),
        }
    }
    let k = split?;
    let (a, b) = (text[rhs_from..k].trim(), text[k + 1..text.len() - 1].trim());
    if identifiers(b).contains(lhs) || a.is_empty() || b.is_empty() {
        return None;
    }
    let op = bytes[k] as char;
    let indent = indent_of(code, s.start);
    let source = code.src(s.start, s.end);
    let head = &source[..eq];
    Some(Variant {
        what: format!(
            "line {}: `{}` split at `{op}`",
            code.line(s.start),
            source.trim()
        ),
        replacements: vec![(
            s.start,
            s.end,
            format!(
                "{}= {};\n{indent}{lhs} {op}= {};",
                head,
                code.src(s.start + rhs_from, s.start + k).trim(),
                code.src(s.start + k + 1, s.end - 1).trim()
            ),
        )],
    })
}

/// A vreg as the source has it.
#[derive(Clone, Debug, Default)]
struct Vreg {
    v: u32,
    name: Option<String>,
    /// `local`, `cse` (a common subexpression's temporary), `temporary` (another's), or `unnamed`.
    kind: &'static str,
    tree: Option<String>,
    defs: BTreeSet<usize>,
    uses: BTreeSet<usize>,
    declaration: Option<Declaration>,
}

fn vreg_lines(allocation: &Allocation, class: &str, v: u32) -> (BTreeSet<usize>, BTreeSet<usize>) {
    let (mut defs, mut uses) = (BTreeSet::new(), BTreeSet::new());
    for block in &allocation.before.blocks {
        for i in &block.instructions {
            let Some(line) = i.line.filter(|l| *l > 0) else {
                continue;
            };
            for o in &i.operands {
                if o.is_register() && o.register() == v && o.class() == class {
                    if o.defines() {
                        defs.insert(line as usize);
                    }
                    if o.uses() {
                        uses.insert(line as usize);
                    }
                }
            }
        }
    }
    (defs, uses)
}

/// The original graph can bind a neighbor to a named local or to the temporary that
/// expression propagation forwarded through that local on its declaration line.
fn interfering_rereads(
    code: &Code,
    span: Span,
    names: &BTreeMap<(String, u32), String>,
    class: &str,
    function: Option<&cse::Function>,
    neighbors: BTreeSet<u32>,
    rereads: &[mwcc_mutation::Suggestion],
) -> Vec<Variant> {
    if neighbors.is_empty() || rereads.is_empty() {
        return vec![];
    }
    // The expression tree for a direct assignment (30) between object leaves (4).
    static COPY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\(30#\d+ \(4#\d+ ([A-Za-z_]\w*)\) \(4#\d+ (@\d+)\)\)$").unwrap()
    });
    let copies: Vec<_> = function
        .into_iter()
        .flat_map(|f| &f.propagations)
        .filter(|prop| prop["kind"] == "copy")
        .filter_map(|prop| {
            let capture = COPY.captures(prop["tree"].as_str()?)?;
            let local = capture.get(1)?.as_str();
            let temporary = capture.get(2)?.as_str();
            let declaration = declaration(code, span, local, span.close)?;
            let line = code.line(declaration.name);
            (prop["line"].as_u64() == Some(line as u64)).then_some((local, temporary))
        })
        .collect();
    let mut variants = Vec::new();
    for neighbor in neighbors {
        let Some(binding) = names.get(&(class.to_owned(), neighbor)) else {
            continue;
        };
        for s in rereads {
            let tag = &s.tags[0];
            let local = &tag.local;
            if binding != local && !copies.contains(&(local.as_str(), binding.as_str())) {
                continue;
            }
            let mut variant = s.variant.clone();
            let binding = if local == binding {
                local.clone()
            } else {
                format!("{local} via {binding}")
            };
            let risk = if tag.may_change_meaning {
                " (may change meaning)"
            } else {
                ""
            };
            variant.what = format!("neighbor %{neighbor} ({binding}): {}{risk}", variant.what);
            variants.push(variant);
        }
    }
    variants
}

fn realize(call: &mut Call<'_>, params: RealizeParams) -> Result<RealizeResult> {
    let input = loaded(call, &params.trace)?;
    let class = class_of(&params.class)?;
    let allocation = one(&input, params.function.as_deref())?;
    let source = input.text.as_deref().context(
        "the trace has no source text (a unit's trace has it; a saved trace needs its PREFIX.source)",
    )?;
    let file = input
        .source
        .clone()
        .context("the trace names no source file")?
        .replace('\\', "/");
    let round: &Round = allocation
        .before
        .rounds
        .iter()
        .rfind(|r| class_name(r.class) == class)
        .with_context(|| {
            format!(
                "{}: no {class} colouring traced",
                allocation.before.function
            )
        })?;
    let parsed = cse::parse(&input.trace.records)?;
    let function = parsed.get(&allocation.before.link);
    let names = function.map(cse::names).transpose()?.unwrap_or_default();
    let edits = edits(&params.edits)?;
    ensure!(!edits.is_empty(), "no edits to realize");
    if input.version == mwcc_oracle_core::version::Version::Gc27
        && edits
            .iter()
            .all(|edit| matches!(edit, Edit::Move { .. } | Edit::Order(_)))
    {
        return evidence::realize(call, &params, &input, allocation, round, &edits, file);
    }
    ensure!(
        params.evaluate.is_none(),
        "realize evaluation needs a GC/2.7 register numbering replay"
    );
    let code = Code::new(source);
    let short = source_function_name(&allocation.before.function, &allocation.before.link);
    let all_lines: BTreeSet<usize> = allocation
        .before
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|i| i.line.filter(|l| *l > 0).map(|l| l as usize))
        .collect();
    let span = function_span(&code, &short, &all_lines).with_context(|| {
        format!(
            "{} is not defined in {file} (the trace's lines are not in its body)",
            allocation.before.function
        )
    })?;
    let (first, last) = (code.line(span.open), code.line(span.close));
    let taken = identifiers(code.code(span.open, span.close));

    let mut vregs: BTreeMap<u32, Vreg> = BTreeMap::new();
    let mut vreg = |v: u32| -> Vreg {
        vregs
            .entry(v)
            .or_insert_with(|| {
                let (defs, uses) = vreg_lines(allocation, &class, v);
                let inside = |l: &usize| (first..=last).contains(l);
                let (defs, uses): (BTreeSet<_>, BTreeSet<_>) = (
                    defs.into_iter().filter(inside).collect(),
                    uses.into_iter().filter(inside).collect(),
                );
                let name = names.get(&(class.clone(), v)).cloned();
                let (kind, tree) = match (&name, function) {
                    (None, _) => ("unnamed", None),
                    (Some(n), Some(f)) => {
                        let temp = f
                            .passes
                            .iter()
                            .flat_map(|p| p["temps"].as_array().cloned().unwrap_or_default())
                            .find(|t| t["name"] == n.as_str());
                        if let Some(t) = temp {
                            (
                                "cse",
                                t["tree"].as_str().map(|t| {
                                    cse::tree(t, mwcc_oracle_core::version::enode_names(), false)
                                }),
                            )
                        } else if f.objects.iter().any(|(o, _)| o == n) {
                            ("temporary", None)
                        } else {
                            ("local", None)
                        }
                    }
                    (Some(_), None) => ("local", None),
                };
                let at = defs
                    .iter()
                    .chain(&uses)
                    .min()
                    .map_or(span.close, |l| code.line_start(*l) + 1);
                let declaration = (kind == "local")
                    .then(|| declaration(&code, span, name.as_deref().unwrap(), at))
                    .flatten();
                Vreg {
                    v,
                    name,
                    kind,
                    tree,
                    defs,
                    uses,
                    declaration,
                }
            })
            .clone()
    };

    let rereads = if edits.iter().any(|e| {
        matches!(e, Edit::Degree(_, d) | Edit::Neighbours(_, d) if *d > 0)
            || matches!(e, Edit::Link(_, _))
    }) {
        mwcc_mutation::singles(&code, span, &[mwcc_mutation::Family::Reread], false).0
    } else {
        vec![]
    };
    let mut skipped = vec![];
    let mut per_edit: Vec<(String, Vec<Variant>)> = vec![];
    // (the statements of a vreg's definitions, or its uses when it has none here)
    let statements_of = |r: &Vreg| -> Vec<Statement> {
        let lines = if r.defs.is_empty() { &r.uses } else { &r.defs };
        let mut out: Vec<Statement> = vec![];
        for l in lines {
            let start = code.line_start(*l);
            let end = code.line_end(*l);
            let first = (start..end).find(|&i| !code.code[i].is_ascii_whitespace());
            if let Some(s) = first.and_then(|i| statement(&code, span, i))
                && !out.iter().any(|o| o.start == s.start)
            {
                out.push(s);
            }
        }
        out
    };
    let locals_declared_in = |s: &Statement| -> Vec<(String, Declaration)> {
        identifiers(code.code(s.start, s.end))
            .into_iter()
            .filter_map(|n| {
                declaration(&code, span, &n, s.end)
                    .filter(|d| d.statement.start == s.start)
                    .map(|d| (n, d))
            })
            .collect()
    };
    for edit in &edits {
        let said = describe(edit, &class, &names, round);
        let mut variants = vec![];
        let mut on = |v: u32,
                      anchor: Option<(u32, bool)>,
                      kind: &str,
                      variants: &mut Vec<Variant>,
                      skipped: &mut Vec<String>| {
            let r = vreg(v);
            let label = format!(
                "%{v}{}",
                r.name.as_ref().map_or(String::new(), |n| format!(" ({n})"))
            );
            let before = variants.len();
            match (kind, r.kind) {
                ("number", "local") | ("drop", "local") => {
                    let (Some(d), Some(name)) = (&r.declaration, &r.name) else {
                        skipped.push(format!("{said}: {label} is not declared in the function (a local of an inlined function?)"));
                        return;
                    };
                    if kind == "drop" {
                        variants.extend(inline_local(&code, span, d, name));
                        variants.extend(declaration_variants(&code, d, name));
                        return;
                    }
                    variants.extend(declaration_variants(&code, d, name));
                    if let Some((a, after)) = anchor {
                        let ar = vreg(a);
                        if let (Some(ad), Some(_)) = (&ar.declaration, &ar.name) {
                            variants.extend(move_declaration(&code, span, d, name, ad, after));
                        }
                    }
                    variants.extend(split_initializer(&code, d, name));
                    variants.extend(inline_local(&code, span, d, name));
                }
                // (a move is relative: the anchor's number can move instead)
                ("anchor", "local") => {
                    if let (Some(d), Some(name)) = (&r.declaration, &r.name) {
                        variants.extend(declaration_variants(&code, d, name));
                    }
                    return;
                }
                ("anchor", _) => return,
                ("number", _) | ("drop", _) => {
                    let statements = statements_of(&r);
                    if statements.is_empty() {
                        skipped.push(format!(
                            "{said}: {label} has no line in the function's body"
                        ));
                        return;
                    }
                    for s in &statements {
                        for (name, d) in locals_declared_in(s) {
                            variants.extend(declaration_variants(&code, &d, &name));
                            if kind == "drop" {
                                variants.extend(inline_local(&code, span, &d, &name));
                            }
                        }
                        if kind == "drop" {
                            variants.extend(spell_boolean(&code, s));
                        }
                        variants.extend(name_temporary(&code, s, v, r.tree.as_deref(), &taken));
                    }
                }
                ("longer", _) => {
                    let last_line = r.defs.iter().chain(&r.uses).max();
                    if let Some(l) = last_line {
                        let start = code.line_start(*l);
                        let i = (start..code.line_end(*l))
                            .find(|&i| !code.code[i].is_ascii_whitespace());
                        if let Some(s) = i.and_then(|i| statement(&code, span, i)) {
                            variants.extend(swap_next(
                                &code,
                                span,
                                &s,
                                &format!("{label}'s last use later"),
                            ));
                        }
                    }
                }
                ("shorter", _) => {
                    for s in statements_of(&r) {
                        variants.extend(split_expression(&code, &s));
                        variants.extend(swap_next(
                            &code,
                            span,
                            &s,
                            &format!("{label}'s definition later"),
                        ));
                        variants.extend(name_temporary(&code, &s, v, r.tree.as_deref(), &taken));
                    }
                }
                _ => (),
            }
            if variants.len() == before {
                skipped.push(format!(
                    "{said}: no rewrite of {label} ({}) applies",
                    r.kind
                ));
            }
        };
        match edit {
            Edit::Move {
                node,
                after,
                anchor,
            } => {
                on(
                    *node,
                    Some((*anchor, *after)),
                    "number",
                    &mut variants,
                    &mut skipped,
                );
                on(*anchor, None, "anchor", &mut variants, &mut skipped);
            }
            Edit::Order(order) => {
                for v in colouring::renumbered(order) {
                    on(v, None, "number", &mut variants, &mut skipped);
                }
            }
            Edit::Drop(v) => on(*v, None, "drop", &mut variants, &mut skipped),
            Edit::Degree(v, d) | Edit::Neighbours(v, d) => on(
                *v,
                None,
                if *d > 0 { "longer" } else { "shorter" },
                &mut variants,
                &mut skipped,
            ),
            Edit::Link(a, b) => {
                on(*a, None, "longer", &mut variants, &mut skipped);
                on(*b, None, "longer", &mut variants, &mut skipped);
            }
            Edit::Unlink(a, b) => {
                on(*a, None, "shorter", &mut variants, &mut skipped);
                on(*b, None, "shorter", &mut variants, &mut skipped);
            }
        }
        let edited = match edit {
            Edit::Degree(v, d) | Edit::Neighbours(v, d) if *d > 0 => vec![*v],
            Edit::Link(a, b) => vec![*a, *b],
            _ => vec![],
        };
        let neighbors = edited
            .iter()
            .filter_map(|v| round.nodes.get(v))
            .flat_map(|node| node.neighbors.iter().copied())
            .filter(|v| !edited.contains(v))
            .collect();
        variants.extend(interfering_rereads(
            &code, span, &names, &class, function, neighbors, &rereads,
        ));
        per_edit.push((said, variants));
    }

    // (the edits' variants in turn, each text once)
    let limit = params.limit.unwrap_or(32);
    let found: usize = per_edit.iter().map(|(_, v)| v.len()).sum();
    let mut seen: BTreeSet<String> = BTreeSet::from([code.text.clone()]);
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let (mut candidates, mut changes, mut lines) = (vec![], BTreeMap::new(), vec![]);
    let longest = per_edit.iter().map(|(_, v)| v.len()).max().unwrap_or(0);
    'all: for k in 0..longest {
        for (said, variants) in &per_edit {
            let Some(variant) = variants.get(k) else {
                continue;
            };
            if candidates.len() >= limit {
                break 'all;
            }
            let text = variant.apply(&code.text);
            if !seen.insert(text.clone()) {
                continue;
            }
            let name = format!("suggested {}: {}", candidates.len() + 1, variant.what);
            let changed = Code::new(&text);
            let (from, to) = (
                code.line(variant.replacements.iter().map(|r| r.0).min().unwrap_or(0)),
                code.line(variant.replacements.iter().map(|r| r.1).max().unwrap_or(0)),
            );
            let grown = changed.starts.len() as i64 - code.starts.len() as i64;
            let new_to = (to as i64 + grown).max(from as i64) as usize;
            let before: Vec<&str> = (from..=to)
                .map(|l| code.src(code.line_start(l), code.line_end(l)))
                .collect();
            let after: Vec<&str> = (from..=new_to.min(changed.starts.len()))
                .map(|l| changed.src(changed.line_start(l), changed.line_end(l)))
                .collect();
            changes.insert(name.clone(), json!({"edit": said, "what": variant.what, "line": from, "before": before, "after": after}));
            lines.push(format!("{name}\n   realizes: {said}"));
            candidates.push(serde_json::to_value(Candidate {
                name,
                files: BTreeMap::from([(file.clone(), Some(text.replace('\n', newline)))]),
                suggested: Some(said.clone()),
                ..Candidate::default()
            })?);
        }
    }
    let vregs_out: Vec<Value> = vregs
        .values()
        .map(|r| {
            json!({
                "vreg": r.v,
                "name": r.name,
                "kind": r.kind,
                "tree": r.tree,
                "defs": r.defs,
                "uses": r.uses,
                "declaration": r.declaration.as_ref().map(|d| code.line(d.name)),
            })
        })
        .collect();
    let text = params.text.then(|| {
        let mut out = vec![format!(
            "== {}: {} candidates from {} edits ({found} variants found) in {file} lines {first}-{last} ==",
            allocation.before.function,
            candidates.len(),
            edits.len()
        )];
        out.extend(lines);
        out.extend(skipped.iter().map(|s| format!("   skipped: {s}")));
        out
    });
    Ok(RealizeResult {
        function: allocation.before.function.clone(),
        class,
        file,
        vregs: vregs_out,
        candidates,
        changes,
        skipped,
        found,
        evaluation: None,
        text,
    })
}

pub(crate) fn methods() -> Vec<Method> {
    vec![crate::method!(
        "trace.realize",
        "turn a colouring replay into bounded source variants, with optional GC/2.7 compiler measurements",
        RealizeParams,
        RealizeResult,
        realize
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "// f\nint f(S* s) {\n    int n = s->n * 3;\n    void* dest = Get();\n    const uint size = Size(); /* ; */\n    int k = n + s->m;\n    a = 1;\n    b = 2;\n    Use(dest, size, n != 0);\n    return k;\n}\n";

    fn span(code: &Code) -> Span {
        function_span(code, "f", &BTreeSet::from([3, 9])).unwrap()
    }

    #[test]
    fn special_members_use_the_owner_name_from_the_link_symbol() {
        let code = Code::new(concat!(
            "ns::Widget::Widget(int value) : value(value) {\n",
            "    init();\n",
            "}\n",
            "ns::Widget::~Widget() {\n",
            "    reset();\n",
            "}\n",
        ));
        let constructor = source_function_name("__ct", "__ct__Q22ns6WidgetFi");
        assert_eq!(constructor, "Widget");
        let span = function_span(&code, &constructor, &BTreeSet::from([2])).unwrap();
        assert_eq!(code.line(span.open), 1);

        let destructor = source_function_name("__dt", "__dt__Q22ns6WidgetFv");
        assert_eq!(destructor, "~Widget");
        let span = function_span(&code, &destructor, &BTreeSet::from([5])).unwrap();
        assert_eq!(code.line(span.open), 4);

        assert_eq!(
            source_function_name("__ct", "__ct__15CSaveGameScreenFv"),
            "CSaveGameScreen"
        );
        assert_eq!(
            source_function_name("ns::Widget::reset", "reset__Q22ns6WidgetFv"),
            "reset"
        );
    }

    #[test]
    fn statements_and_declarations_are_found_in_the_function() {
        let code = Code::new(SOURCE);
        let span = span(&code);
        assert_eq!(code.line(span.open), 2);
        let d = declaration(&code, span, "dest", span.close).unwrap();
        assert_eq!(code.src(d.type_start, d.name), "void* ");
        assert!(d.init.is_some());
        let s = statement(&code, span, code.line_start(5) + 6).unwrap();
        assert_eq!(code.src(s.start, s.end), "const uint size = Size();");
        assert!(declaration(&code, span, "a", span.close).is_none());
    }

    #[test]
    fn declarations_change_qualifier_and_sign() {
        let code = Code::new(SOURCE);
        let span = span(&code);
        let d = declaration(&code, span, "dest", span.close).unwrap();
        let v = declaration_variants(&code, &d, "dest");
        assert!(v[0].apply(&code.text).contains("void* const dest = Get();"));
        let d = declaration(&code, span, "size", span.close).unwrap();
        let texts: Vec<String> = declaration_variants(&code, &d, "size")
            .iter()
            .map(|v| v.apply(&code.text))
            .collect();
        assert!(texts[0].contains("    uint size = Size();"));
        assert!(texts[1].contains("const int size = Size();"));
        assert!(texts[2].contains("    int size = Size();"));
    }

    #[test]
    fn temporaries_are_named_and_expressions_split() {
        let code = Code::new(SOURCE);
        let span = span(&code);
        let s = statement(&code, span, code.line_start(9) + 4).unwrap();
        let named = name_temporary(&code, &s, 40, Some("Get()"), &BTreeSet::new());
        assert!(
            named.iter().any(|v| v
                .apply(&code.text)
                .contains("    __typeof__(n != 0) temp40 = n != 0;\n    Use(dest, size, temp40);"))
        );
        assert!(named.iter().any(|v| {
            v.apply(&code.text)
                .contains("    const __typeof__(n != 0) temp40 = n != 0;")
        }));
        assert!(
            !named
                .iter()
                .any(|v| v.apply(&code.text).contains("__typeof__(Use("))
        );
        let spelled: Vec<String> = spell_boolean(&code, &s)
            .iter()
            .map(|v| v.apply(&code.text))
            .collect();
        assert!(spelled[0].contains("Use(dest, size, n ? true : false);"));
        assert!(spelled[1].contains("Use(dest, size, n ? 1 : 0);"));
        let s = statement(&code, span, code.line_start(6) + 4).unwrap();
        assert!(
            split_expression(&code, &s)
                .unwrap()
                .apply(&code.text)
                .contains("    int k = n;\n    k += s->m;")
        );
        let s = statement(&code, span, code.line_start(7) + 4).unwrap();
        assert!(
            swap_next(&code, span, &s, "")
                .unwrap()
                .apply(&code.text)
                .contains("    b = 2;\n    a = 1;")
        );
        let s = statement(&code, span, code.line_start(4) + 4).unwrap();
        assert!(swap_next(&code, span, &s, "").is_none());
        // (a statement after others on its line is not named before them)
        let code = Code::new(
            "void g() {
    for (;;) { x = F(a + b); }
}
",
        );
        let span = function_span(&code, "g", &BTreeSet::from([2])).unwrap();
        let s = statement(&code, span, code.line_start(2) + 15).unwrap();
        assert_eq!(code.src(s.start, s.end), "x = F(a + b);");
        assert!(name_temporary(&code, &s, 40, None, &BTreeSet::new()).is_empty());
    }

    #[test]
    fn locals_are_inlined_split_and_moved() {
        let code = Code::new(SOURCE);
        let span = span(&code);
        let k = declaration(&code, span, "k", span.close).unwrap();
        assert!(inline_local(&code, span, &k, "k").is_none());
        let dest = declaration(&code, span, "dest", span.close).unwrap();
        assert!(
            split_initializer(&code, &dest, "dest")
                .unwrap()
                .apply(&code.text)
                .contains("    void* dest;\n    dest = Get();")
        );
        let n = declaration(&code, span, "n", span.close).unwrap();
        let moved = move_declaration(&code, span, &dest, "dest", &n, false)
            .unwrap()
            .apply(&code.text);
        assert!(
            moved.contains("{\n    void* dest;\n    int n = s->n * 3;\n    dest = Get();"),
            "{moved}"
        );
    }
}
