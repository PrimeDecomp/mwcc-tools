mod text;
pub use text::*;

use anyhow::{Result, bail, ensure};
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};
use text::{Definition, declaration_at, declaration_type, definitions};

#[derive(
    Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Reread,
    Reuse,
    DeclarationVariants,
    SplitInitializer,
    InlineLocal,
    DeclarationOrder,
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Self::Reread => "reread",
            Self::Reuse => "reuse",
            Self::DeclarationVariants => "declaration_variants",
            Self::SplitInitializer => "split_initializer",
            Self::InlineLocal => "inline_local",
            Self::DeclarationOrder => "declaration_order",
        }
    }
}

fn families() -> Vec<Family> {
    use Family::*;
    vec![
        Reread,
        Reuse,
        DeclarationVariants,
        SplitInitializer,
        InlineLocal,
        DeclarationOrder,
    ]
}

fn depth() -> u8 {
    1
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    /// A short name, qualified name, or qualified C++ signature.
    pub function: String,
    /// The enabled families (default: all).
    #[serde(default = "families")]
    pub families: Vec<Family>,
    /// 1 for singles, 2 to follow the singles with disjoint pairs.
    #[serde(default = "depth")]
    pub depth: u8,
    /// Also try the parenthesized spelling of a rewritten member receiver.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alternate_spellings: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    ConditionalCompilation,
    UnsupportedSyntax,
    Macro,
    ShadowedOrRedeclared,
    IncrementOrDecrementInitializer,
    AssignmentInitializer,
    NewInitializer,
    UnsupportedInitializer,
    Write,
    AddressTaken,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Skip {
    pub line: usize,
    pub local: Option<String>,
    pub reason: SkipReason,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Tag {
    pub family: Family,
    pub line: usize,
    pub local: String,
    pub form: String,
    pub may_change_meaning: bool,
}

#[derive(Clone, Debug)]
pub struct Suggestion {
    pub name: String,
    pub tags: Vec<Tag>,
    pub variant: Variant,
}

#[derive(Default)]
pub struct Generation {
    pub candidates: Vec<Suggestion>,
    /// All eligible candidates before the candidate budget.
    pub generated: usize,
    /// Singles by family. Pairs are counted once, under "pairs".
    pub by_family: BTreeMap<String, usize>,
    pub skipped: Vec<Skip>,
    pub overlapping_pairs: usize,
}

#[derive(Clone, Copy, Debug)]
struct Token<'a> {
    text: &'a str,
    start: usize,
    end: usize,
}

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Za-z_][A-Za-z_0-9]*|[0-9][A-Za-z_0-9.]*|<<=|>>=|::|->|\+\+|--|==|!=|<=|>=|&&|\|\||[+*/%&|^-]=|\S").unwrap()
});

fn tokens(text: &str, start: usize) -> Vec<Token<'_>> {
    TOKEN
        .find_iter(text)
        .map(|m| Token {
            text: m.as_str(),
            start: start + m.start(),
            end: start + m.end(),
        })
        .collect()
}

fn is_ident(text: &str) -> bool {
    text.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
}

fn macro_name(text: &str) -> bool {
    text.len() >= 2 && is_ident(text) && text.bytes().all(|b| !b.is_ascii_lowercase())
}

fn type_words(text: &str, strip_names: bool) -> Vec<Vec<&str>> {
    let list = tokens(text, 0);
    let mut result = Vec::new();
    let mut group = Vec::new();
    let mut brackets = 0i32;
    let mut default = false;
    for t in list.iter().map(|t| t.text).chain([","]) {
        if t == "," && brackets == 0 {
            if strip_names && group.len() > 1 {
                let name = group[group.len() - 1];
                let previous = group[group.len() - 2];
                if is_ident(name)
                    && previous != "::"
                    && ![
                        "const", "volatile", "unsigned", "signed", "long", "short", "struct",
                        "class", "enum",
                    ]
                    .contains(&previous)
                    && ![
                        "const", "volatile", "int", "char", "short", "long", "double", "float",
                        "bool", "void",
                    ]
                    .contains(&name)
                {
                    group.pop();
                }
            }
            if !group.is_empty() && group != ["void"] {
                result.push(std::mem::take(&mut group));
            } else {
                group.clear();
            }
            default = false;
            continue;
        }
        if t == "=" && brackets == 0 {
            default = true;
        }
        if !default {
            group.push(t);
        }
        match t {
            "(" | "[" | "<" => brackets += 1,
            ")" | "]" | ">" => brackets -= 1,
            _ => {}
        }
    }
    result
}

fn qualified_name(code: &Code, definition: Definition, short: &str) -> String {
    let prior = tokens(code.code(0, definition.name), 0);
    let mut parts = vec![short];
    let mut before = prior.len();
    while before >= 2 && prior[before - 1].text == "::" {
        let mut name = before - 2;
        if prior[name].text == ">" {
            let mut depth = 1;
            while name > 0 && depth != 0 {
                name -= 1;
                depth += match prior[name].text {
                    ">" => 1,
                    "<" => -1,
                    _ => 0,
                };
            }
            let Some(template) = name.checked_sub(1) else {
                break;
            };
            name = template;
        }
        if !is_ident(prior[name].text) {
            break;
        }
        parts.push(prior[name].text);
        before = name;
    }
    // Named namespace and class scopes also qualify in-class and namespace definitions.
    let mut scopes = Vec::new();
    for (i, t) in prior.iter().enumerate() {
        match t.text {
            "{" => {
                let prefix = prior[..i]
                    .rsplit(|t| ["}", "{", ";"].contains(&t.text))
                    .next()
                    .unwrap_or(&[]);
                let scope = prefix.iter().enumerate().rev().find_map(|(j, t)| {
                    (["namespace", "class", "struct"].contains(&t.text)
                        && prefix.get(j + 1).is_some_and(|t| is_ident(t.text))
                        && !prefix[j + 2..]
                            .iter()
                            .any(|t| [">", "(", "="].contains(&t.text)))
                    .then(|| prefix[j + 1].text)
                });
                scopes.push(scope);
            }
            "}" => {
                scopes.pop();
            }
            _ => {}
        }
    }
    parts.reverse();
    let enclosing = scopes.into_iter().flatten().collect::<Vec<_>>();
    if parts.starts_with(&enclosing) {
        parts.join("::")
    } else {
        enclosing
            .into_iter()
            .chain(parts)
            .collect::<Vec<_>>()
            .join("::")
    }
}

/// Match a supported source query against a compiled C++ name, ignoring spacing in the signature.
pub fn matches_function(compiled: &str, query: &str) -> bool {
    let (name, signature) = compiled.split_once('(').unwrap_or((compiled, ""));
    let (wanted, params) = query.split_once('(').unwrap_or((query, ""));
    let wanted = wanted.trim().trim_start_matches("::");
    let name_matches = name == wanted
        || name
            .strip_suffix(wanted)
            .is_some_and(|scope| scope.ends_with("::"));
    name_matches
        && (params.is_empty()
            || tokens(signature, 0)
                .iter()
                .map(|t| t.text)
                .eq(tokens(params, 0).iter().map(|t| t.text)))
}

fn select_function(code: &Code, query: &str) -> Result<Span> {
    let signature = query.split_once('(');
    let name = signature.map_or(query, |(name, _)| name).trim();
    let name = name
        .rsplit_once(' ')
        .map_or(name, |(_, name)| name)
        .trim_start_matches("::");
    let short = name.rsplit("::").next().unwrap_or("");
    ensure!(!short.is_empty(), "give a function name");
    let wanted_params = signature
        .map(|(_, tail)| -> Result<_> {
            let (params, qualifiers) = tail
                .rsplit_once(')')
                .ok_or_else(|| anyhow::anyhow!("unclosed signature {query:?}"))?;
            Ok((type_words(params, false), qualifiers.trim()))
        })
        .transpose()?;
    let matches: Vec<_> = definitions(code, short, true)
        .into_iter()
        .filter(|d| {
            let actual = qualified_name(code, *d, short);
            if name.contains("::") && actual != name && !actual.ends_with(&format!("::{name}")) {
                return false;
            }
            wanted_params.as_ref().is_none_or(|(wanted, qualifiers)| {
                let actual = code.code(d.params.open + 1, d.params.close);
                let suffix = code.code(d.params.close + 1, d.span.open).trim();
                (*wanted == type_words(actual, true) || *wanted == type_words(actual, false))
                    && (suffix == *qualifiers || (qualifiers.is_empty() && suffix.starts_with(':')))
            })
        })
        .collect();
    match matches.as_slice() {
        [one] => Ok(one.span),
        [] => bail!("no supported definition of {query:?} in the source"),
        _ => bail!(
            "ambiguous function {query:?}; matching definitions at lines {}; give a qualified signature",
            matches
                .iter()
                .map(|d| code.line(d.name).to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn assignment(t: &str) -> bool {
    matches!(
        t,
        "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>="
    )
}

fn unsafe_initializer(ts: &[Token<'_>]) -> Option<SkipReason> {
    if ts.iter().any(|t| matches!(t.text, "++" | "--")) {
        Some(SkipReason::IncrementOrDecrementInitializer)
    } else if ts.iter().any(|t| assignment(t.text)) {
        Some(SkipReason::AssignmentInitializer)
    } else if ts.iter().any(|t| t.text == "new") {
        Some(SkipReason::NewInitializer)
    } else {
        None
    }
}

fn tail(ts: &[Token<'_>], mut i: usize, open: &str, close: &str) -> Option<usize> {
    let mut depth = 1usize;
    i += 1;
    while let Some(t) = ts.get(i) {
        if t.text == open {
            depth += 1;
        } else if t.text == close {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

fn member_end(ts: &[Token<'_>], i: usize) -> Option<usize> {
    let mut end = i + 1;
    if !ts.get(i).is_some_and(|t| is_ident(t.text)) {
        return None;
    }
    if ts.get(end).is_some_and(|t| t.text == "<") {
        end = tail(ts, end, "<", ">")?;
    }
    Some(end)
}

/// A small grammar for reads of names, members, dereferences, subscripts and empty calls.
fn read_expression(ts: &[Token<'_>]) -> bool {
    let prefixes = ts
        .iter()
        .take_while(|t| matches!(t.text, "*" | "&"))
        .count();
    let mut end = match ts.get(prefixes).map(|t| t.text) {
        Some("(") => match tail(ts, prefixes, "(", ")") {
            Some(end) if read_expression(&ts[prefixes + 1..end - 1]) => end,
            _ => return false,
        },
        _ => match member_end(ts, prefixes) {
            Some(end) if !KEYWORDS.contains(&ts[prefixes].text) || ts[prefixes].text == "this" => {
                end
            }
            _ => return false,
        },
    };
    while let Some(t) = ts.get(end) {
        end = match t.text {
            "::" | "." | "->" => match member_end(ts, end + 1) {
                Some(end) => end,
                None => return false,
            },
            "(" if ts.get(end + 1).is_some_and(|t| t.text == ")") => end + 2,
            "[" => match tail(ts, end, "[", "]") {
                Some(next)
                    if next > end + 2
                        && !ts[end + 1..next - 1].windows(2).any(|p| {
                            (is_ident(p[0].text) || matches!(p[0].text, ")" | "]" | ">"))
                                && p[1].text == "("
                        }) =>
                {
                    next
                }
                _ => return false,
            },
            _ => return false,
        };
    }
    true
}

fn unary_context(ts: &[Token<'_>], i: usize) -> bool {
    i == 0
        || matches!(
            ts[i - 1].text,
            "(" | "["
                | "{"
                | ";"
                | ","
                | "="
                | "return"
                | "?"
                | ":"
                | "+"
                | "-"
                | "*"
                | "/"
                | "%"
                | "!"
                | "~"
                | "&"
                | "|"
                | "^"
                | "&&"
                | "||"
                | "=="
                | "!="
                | "<"
                | ">"
                | "<="
                | ">="
        )
}

fn unsafe_use(ts: &[Token<'_>], mut start: usize, mut end: usize) -> Option<SkipReason> {
    let mut receiver = false;
    let mut called = false;
    // Check an assignment to an access through the local, as well as a direct assignment.
    while let Some(t) = ts.get(end) {
        let next = match t.text {
            "." | "->" => member_end(ts, end + 1),
            "[" => tail(ts, end, "[", "]"),
            "(" if receiver => {
                called = true;
                tail(ts, end, "(", ")")
            }
            _ => break,
        };
        let Some(next) = next else { break };
        receiver = true;
        end = next;
    }
    while start > 0
        && ts[start - 1].text == "("
        && ts.get(end).is_some_and(|t| t.text == ")")
        && (start < 2 || !is_ident(ts[start - 2].text) || ts[start - 2].text == "return")
    {
        start -= 1;
        end += 1;
    }
    if ts
        .get(end)
        .is_some_and(|t| assignment(t.text) || matches!(t.text, "++" | "--"))
        || (start > 0 && matches!(ts[start - 1].text, "++" | "--"))
    {
        Some(SkipReason::Write)
    } else if !called && start > 0 && ts[start - 1].text == "&" && unary_context(ts, start - 1) {
        Some(SkipReason::AddressTaken)
    } else {
        None
    }
}

fn directives(code: &Code, span: Span) -> (BTreeSet<&str>, Vec<usize>) {
    let mut macros = BTreeSet::new();
    let mut conditionals = Vec::new();
    for &offset in &code.directives {
        let line = code.line(offset);
        let directive = code.src(offset + 1, code.line_end(line));
        let mut words = directive.split_whitespace();
        match words.next() {
            Some("define") => {
                if let Some(name) = words.next().and_then(|word| IDENT.find(word)) {
                    macros.insert(name.as_str());
                }
            }
            Some("if" | "ifdef" | "ifndef" | "elif" | "else" | "endif")
                if span.open < offset && offset < span.close =>
            {
                conditionals.push(line);
            }
            _ => {}
        }
    }
    (macros, conditionals)
}

fn push(
    out: &mut Vec<Suggestion>,
    family: Family,
    line: usize,
    local: &str,
    form: String,
    may_change_meaning: bool,
    variant: Variant,
) {
    out.push(Suggestion {
        name: format!("{}:{line}:{local}:{form}", family.name()),
        tags: vec![Tag {
            family,
            line,
            local: local.to_owned(),
            form,
            may_change_meaning,
        }],
        variant,
    });
}

fn reread_variant(
    code: &Code,
    ts: &[Token<'_>],
    i: usize,
    init: &[Token<'_>],
    alternate: bool,
) -> (String, Variant) {
    let first = ts[i];
    let initializer = code.src(init[0].start, init.last().unwrap().end);
    let mut end = first.end;
    let mut replacement = initializer.to_owned();
    let mut form = "expression";
    if let Some(access) = ts.get(i + 1).filter(|t| matches!(t.text, "." | "->")) {
        form = "receiver";
        let unary = init[0].text;
        if !alternate
            && matches!((unary, access.text), ("*", ".") | ("&", "->"))
            && !matches!(init.get(1).map(|t| t.text), Some("*" | "&"))
        {
            end = access.end;
            let arrow = if unary == "*" { "->" } else { "." };
            replacement = format!(
                "{}{arrow}",
                code.src(init[1].start, init.last().unwrap().end)
            );
            form = if unary == "*" { "arrow" } else { "dot" };
        } else if matches!(unary, "*" | "&") || alternate {
            replacement = format!("({initializer})");
            form = "parenthesized";
        }
    }
    if ts.get(i + 1).is_some_and(|t| matches!(t.text, "[" | "("))
        && matches!(init[0].text, "*" | "&")
    {
        replacement = format!("({initializer})");
        form = "parenthesized";
    }
    (
        format!(
            "{form}-col{}",
            first.start - code.line_start(code.line(first.start)) + 1
        ),
        Variant {
            what: format!(
                "line {}: reread {} as {}",
                code.line(first.start),
                first.text,
                replacement
            ),
            replacements: vec![(first.start, end, replacement)],
        },
    )
}

fn adjacent_swap(
    code: &Code,
    d: &Declaration,
    anchor: &Declaration,
    name: &str,
    other: &str,
) -> Option<Variant> {
    let (a, b) = whole_lines(code, &d.statement)?;
    let (c, e) = whole_lines(code, &anchor.statement)?;
    if b > c
        || !code.src(b, c).trim().is_empty()
        || !code.words(name, c, e).is_empty()
        || !code.words(other, a, b).is_empty()
    {
        return None;
    }
    Some(Variant {
        what: format!(
            "line {}: move {other} before {name}",
            code.line(anchor.name)
        ),
        replacements: vec![(
            a,
            e,
            format!("{}{}{}", code.src(c, e), code.src(b, c), code.src(a, b)),
        )],
    })
}

fn secondary_declarations<'a>(code: &Code, span: Span, ts: &[Token<'a>]) -> BTreeSet<&'a str> {
    let mut names = BTreeSet::new();
    for (i, comma) in ts.iter().enumerate() {
        if comma.text != "," {
            continue;
        }
        let Some(s) = statement(code, span, comma.start) else {
            continue;
        };
        let start = ts.partition_point(|t| t.start < s.start);
        let prefix = &ts[start..i];
        let first = prefix
            .windows(2)
            .find(|p| is_ident(p[0].text) && matches!(p[1].text, "=" | ","));
        let Some(first) = first else {
            // In a list without an initializer, the first comma follows the first name.
            if let Some(name) = prefix.last().filter(|t| is_ident(t.text))
                && declaration_type(code.code(s.start, name.start).trim_end()).is_some()
                && let Some(next) = ts[i + 1..].iter().find(|t| !matches!(t.text, "*" | "&"))
                && is_ident(next.text)
            {
                names.insert(name.text);
                names.insert(next.text);
            }
            continue;
        };
        if declaration_type(code.code(s.start, first[0].start).trim_end()).is_none() {
            continue;
        }
        let mut depth = 0i32;
        for t in prefix {
            match t.text {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                _ => (),
            }
        }
        if depth == 0
            && let Some(next) = ts[i + 1..].iter().find(|t| !matches!(t.text, "*" | "&"))
            && is_ident(next.text)
        {
            names.insert(first[0].text);
            names.insert(next.text);
        }
    }
    names
}

pub fn singles(
    code: &Code,
    span: Span,
    enabled: &[Family],
    alternate_spellings: bool,
) -> (Vec<Suggestion>, Vec<Skip>) {
    let (known, conditionals) = directives(code, span);
    if !conditionals.is_empty() {
        return (
            vec![],
            conditionals
                .into_iter()
                .map(|line| Skip {
                    line,
                    local: None,
                    reason: SkipReason::ConditionalCompilation,
                })
                .collect(),
        );
    }
    let body = span.open + 1;
    let ts = tokens(code.code(body, span.close), body);
    // A C++98 source sweep leaves a modern capture/body unparsed.
    if let Some((_, capture)) = ts.iter().enumerate().find(|(i, t)| {
        t.text == "["
            && unary_context(&ts, *i)
            && tail(&ts, *i, "[", "]")
                .and_then(|next| ts.get(next))
                .is_some_and(|t| matches!(t.text, "(" | "{"))
    }) {
        return (
            vec![],
            vec![Skip {
                line: code.line(capture.start),
                local: None,
                reason: SkipReason::UnsupportedSyntax,
            }],
        );
    }
    let secondary = secondary_declarations(code, span, &ts);
    let is_macro = |t: &Token<'_>| known.contains(t.text) || macro_name(t.text);
    let invocation_spans = ts
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            (is_macro(t) && ts.get(i + 1).is_some_and(|t| t.text == "("))
                .then(|| code.matching(ts[i + 1].start).map(|end| (t.start, end)))
                .flatten()
        })
        .collect::<Vec<_>>();
    let in_macro = |from: usize, to: usize| {
        invocation_spans.iter().any(|&(a, b)| from <= b && to >= a)
            || ts
                .iter()
                .skip_while(|t| t.start < from)
                .take_while(|t| t.start < to)
                .any(is_macro)
    };
    let mut declarations = BTreeMap::<&str, Vec<Declaration>>::new();
    for t in &ts {
        if is_ident(t.text)
            && let Some(d) = declaration_at(code, span, t.text, t.start)
        {
            declarations.entry(t.text).or_default().push(d);
        }
    }
    let (mut suggestions, mut skips, mut order) = (Vec::new(), Vec::new(), Vec::new());
    for (name, ds) in declarations {
        let mut skip = |at, reason| {
            skips.push(Skip {
                line: code.line(at),
                local: Some(name.to_owned()),
                reason,
            })
        };
        let [d] = ds.as_slice() else {
            for d in &ds {
                skip(d.name, SkipReason::ShadowedOrRedeclared);
            }
            continue;
        };
        if secondary.contains(name) {
            skip(d.name, SkipReason::ShadowedOrRedeclared);
            continue;
        }
        if d.statement.header {
            continue;
        }
        let init = d
            .init
            .map(|(a, b)| tokens(code.code(a, b), a))
            .unwrap_or_default();
        if in_macro(d.statement.start, d.statement.end) {
            skip(d.name, SkipReason::Macro);
            continue;
        }
        if let Some(reason) = unsafe_initializer(&init) {
            skip(d.name, reason);
            continue;
        }
        let line = code.line(d.name);
        order.push((name, d.clone()));
        if enabled.contains(&Family::DeclarationVariants) {
            for (variant, form) in declaration_variants(code, d, name).into_iter().zip([
                "const",
                "signedness",
                "const-signedness",
            ]) {
                push(
                    &mut suggestions,
                    Family::DeclarationVariants,
                    line,
                    name,
                    form.into(),
                    true,
                    variant,
                );
            }
        }
        if enabled.contains(&Family::SplitInitializer)
            && let Some(variant) = split_initializer(code, d, name)
        {
            push(
                &mut suggestions,
                Family::SplitInitializer,
                line,
                name,
                "assignment".into(),
                true,
                variant,
            );
        }
        let wants_reads = enabled.contains(&Family::Reread);
        let wants_reuse = enabled.contains(&Family::Reuse);
        let wants_inline = enabled.contains(&Family::InlineLocal);
        let can_read = !init.is_empty() && read_expression(&init);
        if !init.is_empty() && !can_read && (wants_reads || wants_reuse) {
            skip(d.name, SkipReason::UnsupportedInitializer);
        }
        let block = code.block(span.open, d.name);
        let scope_end = code.matching(block).unwrap_or(span.close);
        let start = ts.partition_point(|t| t.start < d.statement.end);
        let end = ts.partition_point(|t| t.start < scope_end);
        let last = end.max(start);
        let mut unsafe_inline = false;
        for i in start..last {
            let t = ts[i];
            if t.text != name || i > 0 && matches!(ts[i - 1].text, "." | "->" | "::") {
                continue;
            }
            if !(can_read && wants_reads || wants_inline) {
                continue;
            }
            if let Some(reason) = if in_macro(t.start, t.end) {
                Some(SkipReason::Macro)
            } else {
                unsafe_use(&ts, i, i + 1)
            } {
                skip(t.start, reason);
                unsafe_inline = true;
                continue;
            }
            if can_read && wants_reads {
                let between = code.code(d.statement.end, t.start);
                let risk = calls(code.code(init[0].start, init.last().unwrap().end))
                    || calls(between)
                    || tokens(between, 0)
                        .iter()
                        .any(|t| assignment(t.text) || matches!(t.text, "++" | "--"))
                    || code.block(span.open, t.start) != block;
                for alternate in
                    [false, true]
                        .into_iter()
                        .take(if alternate_spellings { 2 } else { 1 })
                {
                    if alternate && !ts.get(i + 1).is_some_and(|t| matches!(t.text, "." | "->")) {
                        continue;
                    }
                    let (form, variant) = reread_variant(code, &ts, i, &init, alternate);
                    if !alternate
                        || !suggestions
                            .iter()
                            .any(|s| s.variant.replacements == variant.replacements)
                    {
                        push(
                            &mut suggestions,
                            Family::Reread,
                            code.line(t.start),
                            name,
                            form,
                            risk,
                            variant,
                        );
                    }
                }
            }
        }
        if wants_inline
            && !unsafe_inline
            && let Some(variant) = inline_local(code, span, d, name)
        {
            push(
                &mut suggestions,
                Family::InlineLocal,
                line,
                name,
                "temporary".into(),
                true,
                variant,
            );
        }
        if can_read && wants_reuse {
            for i in start..last {
                let end = i + init.len();
                let t = ts[i];
                if end > last
                    || !ts[i..end].iter().zip(&init).all(|(a, b)| a.text == b.text)
                    || (i > 0 && matches!(ts[i - 1].text, "." | "->" | "::"))
                    || ts.get(end).is_some_and(|t| t.text == "::")
                    || (matches!(init[0].text, "*" | "&")
                        && (!unary_context(&ts, i)
                            || ts
                                .get(end)
                                .is_some_and(|t| matches!(t.text, "." | "->" | "[" | "("))))
                {
                    continue;
                }
                let to = ts[end - 1].end;
                if let Some(reason) = if in_macro(t.start, to) {
                    Some(SkipReason::Macro)
                } else {
                    unsafe_use(&ts, i, end)
                } {
                    skip(t.start, reason);
                    continue;
                }
                let line = code.line(t.start);
                push(
                    &mut suggestions,
                    Family::Reuse,
                    line,
                    name,
                    format!("local-col{}", t.start - code.line_start(line) + 1),
                    true,
                    Variant {
                        what: format!("line {line}: reuse {name}"),
                        replacements: vec![(t.start, to, name.into())],
                    },
                );
            }
        }
    }
    if enabled.contains(&Family::DeclarationOrder) {
        order.sort_by_key(|(_, d)| d.name);
        for pair in order.windows(2) {
            let [(name, d), (other, anchor)] = pair else {
                continue;
            };
            if let Some(variant) = adjacent_swap(code, d, anchor, name, other) {
                push(
                    &mut suggestions,
                    Family::DeclarationOrder,
                    code.line(anchor.name),
                    other,
                    format!("before-{name}"),
                    true,
                    variant,
                );
            }
        }
    }
    suggestions.sort_by(|a, b| {
        let (a, b) = (&a.tags[0], &b.tags[0]);
        (a.family, a.line, &a.local, &a.form).cmp(&(b.family, b.line, &b.local, &b.form))
    });
    skips.sort_by_key(|s| s.line);
    (suggestions, skips)
}

fn disjoint(a: &Variant, b: &Variant) -> bool {
    a.replacements.iter().all(|(left, end, _)| {
        b.replacements
            .iter()
            .all(|(right, until, _)| (end <= right || until <= left) && left != right)
    })
}

pub fn generate(code: &Code, spec: &Spec, limit: Option<usize>) -> Result<Generation> {
    ensure!(matches!(spec.depth, 1 | 2), "mutation depth must be 1 or 2");
    let span = select_function(code, &spec.function)?;
    let (suggestions, skipped) = singles(code, span, &spec.families, spec.alternate_spellings);
    let mut out = Generation {
        skipped,
        generated: suggestions.len(),
        ..Generation::default()
    };
    let limit = limit.unwrap_or(usize::MAX);
    for s in &suggestions {
        *out.by_family
            .entry(s.tags[0].family.name().into())
            .or_default() += 1;
    }
    out.candidates
        .extend(suggestions.iter().take(limit).cloned());
    if spec.depth == 2 {
        // Singles are in family order, so the pairs with a reread precede every other pair.
        for (i, a) in suggestions.iter().enumerate() {
            for b in &suggestions[i + 1..] {
                if !disjoint(&a.variant, &b.variant) {
                    out.overlapping_pairs += 1;
                    continue;
                }
                out.generated += 1;
                *out.by_family.entry("pairs".into()).or_default() += 1;
                if out.candidates.len() < limit {
                    out.candidates.push(Suggestion {
                        name: format!("{} + {}", a.name, b.name),
                        tags: a.tags.iter().chain(&b.tags).cloned().collect(),
                        variant: Variant {
                            what: format!("{} + {}", a.variant.what, b.variant.what),
                            replacements: a
                                .variant
                                .replacements
                                .iter()
                                .chain(&b.variant.replacements)
                                .cloned()
                                .collect(),
                        },
                    });
                }
            }
        }
    }
    Ok(out)
}
