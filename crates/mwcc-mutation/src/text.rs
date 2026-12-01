//! Shared source-text helpers for variants and trace realization.
use regex::Regex;
use std::{collections::BTreeSet, sync::LazyLock};

pub const KEYWORDS: &[&str] = &[
    "if", "else", "for", "while", "do", "switch", "case", "default", "return", "break", "continue",
    "goto", "sizeof", "new", "delete", "throw", "typedef", "operator", "this", "true", "false",
];
const QUALIFIERS: &[&str] = &[
    "const", "volatile", "static", "register", "unsigned", "signed", "struct", "class", "enum",
];

pub fn ident_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// A source: its text (LF newlines), and the same bytes with comments and literals blanked.
pub struct Code {
    pub text: String,
    pub code: Vec<u8>,
    pub starts: Vec<usize>,
    pub(crate) directives: Vec<usize>,
}

impl Code {
    pub fn new(text: &str) -> Self {
        let text = text.replace("\r\n", "\n");
        let bytes = text.as_bytes();
        let mut code = bytes.to_vec();
        let mut directives = vec![];
        let (mut i, n) = (0, bytes.len());
        while i < n {
            let c = bytes[i];
            let next = bytes.get(i + 1).copied();
            if c == b'/' && next == Some(b'/') {
                while i < n && bytes[i] != b'\n' {
                    code[i] = b' ';
                    i += 1;
                }
            } else if c == b'/' && next == Some(b'*') {
                code[i] = b' ';
                code[i + 1] = b' ';
                i += 2;
                while i < n && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/')) {
                    if bytes[i] != b'\n' {
                        code[i] = b' ';
                    }
                    i += 1;
                }
                code[i..(i + 2).min(n)].fill(b' ');
                i += 2;
            } else if c == b'"' || c == b'\'' {
                i += 1;
                while i < n && bytes[i] != c && bytes[i] != b'\n' {
                    if bytes[i] == b'\\' && i + 1 < n {
                        code[i] = b' ';
                        i += 1;
                    }
                    code[i] = b' ';
                    i += 1;
                }
                i += 1;
            } else if c == b'#'
                && code[..i]
                    .iter()
                    .rev()
                    .take_while(|&&b| b != b'\n')
                    .all(|b| b.is_ascii_whitespace())
            {
                directives.push(i);
                // Mask directives and their continuation lines in the code view.
                loop {
                    let start = i;
                    while i < n && bytes[i] != b'\n' {
                        code[i] = b' ';
                        i += 1;
                    }
                    if i == n || i == start || bytes[i - 1] != b'\\' {
                        break;
                    }
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
        let mut starts = vec![0];
        starts.extend(
            bytes
                .iter()
                .enumerate()
                .filter(|(_, b)| **b == b'\n')
                .map(|(i, _)| i + 1),
        );
        Self {
            text,
            code,
            starts,
            directives,
        }
    }
    pub(crate) fn skip_space(&self, mut at: usize) -> usize {
        while self.code.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        at
    }

    /// The (1-based) line of OFFSET.
    pub fn line(&self, offset: usize) -> usize {
        self.starts.partition_point(|&s| s <= offset)
    }
    pub fn line_start(&self, line: usize) -> usize {
        self.starts[line - 1]
    }
    pub fn line_end(&self, line: usize) -> usize {
        self.starts.get(line).map_or(self.text.len(), |s| s - 1)
    }
    pub fn src(&self, from: usize, to: usize) -> &str {
        &self.text[from..to]
    }
    pub fn code(&self, from: usize, to: usize) -> &str {
        std::str::from_utf8(&self.code[from..to]).unwrap_or("")
    }
    /// The bracket matching the one at OPEN (forwards).
    pub fn matching(&self, open: usize) -> Option<usize> {
        let (o, c) = (
            self.code[open],
            match self.code[open] {
                b'(' => b')',
                b'[' => b']',
                b'{' => b'}',
                _ => return None,
            },
        );
        let mut depth = 0;
        for (i, &b) in self.code.iter().enumerate().skip(open) {
            if b == o {
                depth += 1;
            } else if b == c {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        None
    }

    /// Find a body through alternatives with their own opening braces, so the caller can skip it.
    fn conditional_body_end(&self, open: usize) -> Option<usize> {
        let mut directives = self
            .directives
            .iter()
            .copied()
            .filter(|&at| at > open)
            .peekable();
        let mut depth = 0usize;
        let mut branches = Vec::new();
        for (i, &byte) in self.code.iter().enumerate().skip(open) {
            if directives.peek() == Some(&i) {
                directives.next();
                let directive = self.src(i + 1, self.line_end(self.line(i)));
                match directive.split_whitespace().next() {
                    Some("if" | "ifdef" | "ifndef") => branches.push(depth),
                    Some("else" | "elif") => depth = *branches.last()?,
                    Some("endif") => {
                        branches.pop()?;
                    }
                    _ => {}
                }
            }
            if byte == b'{' {
                depth += 1;
            } else if byte == b'}' {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        None
    }

    /// The bracket matching the one at CLOSE (backwards).
    pub fn matching_back(&self, close: usize) -> Option<usize> {
        let (c, o) = (
            self.code[close],
            match self.code[close] {
                b')' => b'(',
                b']' => b'[',
                b'}' => b'{',
                _ => return None,
            },
        );
        let mut depth = 0;
        for i in (0..=close).rev() {
            let b = self.code[i];
            if b == c {
                depth += 1;
            } else if b == o {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        None
    }
    /// Each whole-word occurrence of WORD in FROM..TO.
    pub fn words(&self, word: &str, from: usize, to: usize) -> Vec<usize> {
        let w = word.as_bytes();
        let mut out = vec![];
        let mut at = from;
        while at + w.len() <= to {
            let Some(found) = self.code[at..to]
                .windows(w.len())
                .position(|x| x == w)
                .map(|p| p + at)
            else {
                break;
            };
            let before = found.checked_sub(1).map(|i| self.code[i]);
            let after = self.code.get(found + w.len()).copied();
            if !before.is_some_and(ident_char) && !after.is_some_and(ident_char) {
                out.push(found);
            }
            at = found + 1;
        }
        out
    }
    /// The innermost `{` around OFFSET at or after FROM.
    pub fn block(&self, from: usize, offset: usize) -> usize {
        let mut stack = vec![from];
        for i in from + 1..offset {
            match self.code[i] {
                b'{' => stack.push(i),
                b'}' if stack.len() > 1 => {
                    stack.pop();
                }
                _ => (),
            }
        }
        *stack.last().unwrap()
    }
}

/// A function's body in the source: its `{` and `}`.
#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub open: usize,
    pub close: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Definition {
    pub name: usize,
    pub params: Span,
    pub span: Span,
}

/// The named definitions, with byte ranges for their parameter lists and bodies.
pub(crate) fn definitions(code: &Code, short: &str, conditional: bool) -> Vec<Definition> {
    let mut found = Vec::new();
    for at in code.words(short, 0, code.code.len()) {
        let open = code.skip_space(at + short.len());
        if code.code.get(open) != Some(&b'(') {
            continue;
        }
        let Some(close) = code.matching(open) else {
            continue;
        };
        let mut i = code.skip_space(close + 1);
        for qualifier in ["const", "volatile"] {
            if code.code(i, code.code.len()).starts_with(qualifier)
                && !code
                    .code
                    .get(i + qualifier.len())
                    .is_some_and(|&b| ident_char(b))
            {
                i = code.skip_space(i + qualifier.len());
            }
        }
        if code.code(i, code.code.len()).starts_with("throw") {
            let start = code.skip_space(i + "throw".len());
            if code.code.get(start) != Some(&b'(') {
                continue;
            }
            let Some(end) = code.matching(start) else {
                continue;
            };
            i = code.skip_space(end + 1);
        }
        if code.code.get(i) == Some(&b':') && code.code.get(i + 1) != Some(&b':') {
            // Constructor member initializers. Their parentheses can contain calls and commas.
            while let Some(&next) = code.code.get(i) {
                match next {
                    b'{' | b';' | b'}' => break,
                    b'(' => {
                        let Some(end) = code.matching(i) else { break };
                        i = end;
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        if code.code.get(i) != Some(&b'{') {
            continue;
        }
        let end = code
            .matching(i)
            .or_else(|| conditional.then(|| code.conditional_body_end(i)).flatten());
        if let Some(end) = end {
            found.push(Definition {
                name: at,
                params: Span { open, close },
                span: Span {
                    open: i,
                    close: end,
                },
            });
        }
    }
    found
}

/// The named definition enclosing the most traced lines, with the first in source order on a tie.
pub fn function_span(code: &Code, short: &str, lines: &BTreeSet<usize>) -> Option<Span> {
    let mut best = None;
    for definition in definitions(code, short, false) {
        let count = lines
            .range(code.line(definition.name)..=code.line(definition.span.close))
            .count();
        if count > 0 && best.is_none_or(|(n, _)| count > n) {
            best = Some((count, definition.span));
        }
    }
    best.map(|(_, span)| span)
}

/// A statement: its text's range (to its `;`, or a header's `{`), and its first word.
#[derive(Clone, Debug)]
pub struct Statement {
    pub start: usize,
    pub end: usize,
    pub header: bool,
    pub word: String,
}

impl Statement {
    /// An expression statement or a declaration (not a header, a label or a jump).
    pub fn simple(&self) -> bool {
        !self.header
            && ![
                "if", "else", "for", "while", "do", "switch", "case", "default", "goto", "return",
                "break", "continue",
            ]
            .contains(&self.word.as_str())
    }
}

/// The statement around OFFSET (inside SPAN).
pub fn statement(code: &Code, span: Span, offset: usize) -> Option<Statement> {
    let (mut closes, mut unmatched) = (0usize, 0usize);
    let mut start = span.open + 1;
    for i in (span.open + 1..offset).rev() {
        match code.code[i] {
            b')' | b']' => closes += 1,
            b'(' | b'[' => {
                if closes > 0 {
                    closes -= 1;
                } else {
                    unmatched += 1;
                }
            }
            b';' if closes == 0 && unmatched == 0 => {
                start = i + 1;
                break;
            }
            b'{' | b'}' => {
                start = i + 1;
                break;
            }
            _ => (),
        }
    }
    while start < span.close && code.code[start].is_ascii_whitespace() {
        start += 1;
    }
    let mut depth = unmatched as i64;
    let mut end = None;
    let mut header = false;
    for i in offset.max(start)..span.close {
        match code.code[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b';' if depth <= 0 => {
                end = Some(i + 1);
                break;
            }
            b'{' if depth <= 0 => {
                // (an initializer list `= {`, or a header's body)
                let before = code.code(start, i).trim_end();
                if before.ends_with('=') {
                    let close = code.matching(i)?;
                    let rest = code.code(close + 1, span.close);
                    let semi = rest.find(';')?;
                    end = Some(close + 1 + semi + 1);
                } else {
                    end = Some(i);
                    header = true;
                }
                break;
            }
            b'}' if depth <= 0 => return None,
            _ => (),
        }
    }
    let end = end?;
    let word: String = code.code[start..end]
        .iter()
        .take_while(|b| ident_char(**b))
        .map(|&b| b as char)
        .collect();
    // (a header without braces: `if (x) y;`)
    let header = header || ["if", "for", "while", "switch", "else", "do"].contains(&word.as_str());
    Some(Statement {
        start,
        end,
        header,
        word,
    })
}

/// The statement starting after END in the same block (none at the block's end).
pub fn next_statement(code: &Code, span: Span, end: usize) -> Option<Statement> {
    let mut i = end;
    while i < span.close && code.code[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= span.close || code.code[i] == b'}' {
        return None;
    }
    statement(code, span, i).filter(|s| s.start == i)
}

pub static IDENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z_]\w*").unwrap());
/// An assignment (`=` that is not part of `==`, `!=`, `<=` or `>=`).
pub static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^=!<>]=[^=]").unwrap());

pub fn identifiers(text: &str) -> BTreeSet<String> {
    IDENT
        .find_iter(text)
        .map(|m| m.as_str().to_owned())
        .filter(|w| !KEYWORDS.contains(&w.as_str()) && !w.as_bytes()[0].is_ascii_digit())
        .collect()
}

/// Whether TEXT (code) calls anything (a cast counts).
pub fn calls(text: &str) -> bool {
    let b = text.as_bytes();
    b.iter().enumerate().any(|(i, &c)| {
        if c != b'(' {
            return false;
        }
        let before = &text[..i];
        let trimmed = before.trim_end();
        match trimmed.as_bytes().last() {
            Some(b')' | b']' | b'>') => true,
            Some(&x) if ident_char(x) => {
                let word = trimmed
                    .rsplit(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                    .next()
                    .unwrap_or("");
                !["if", "while", "for", "switch", "sizeof", "return"].contains(&word)
            }
            _ => false,
        }
    })
}

/// A local's declaration: its statement, its type's range, its name's offset and its initializer's (after `=`).
#[derive(Clone, Debug)]
pub struct Declaration {
    pub statement: Statement,
    pub type_start: usize,
    pub name: usize,
    pub init: Option<(usize, usize)>,
}

static TYPE_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:for\s*\(\s*)?((?:[A-Za-z_][\w]*(?:\s*::\s*[A-Za-z_]\w*)*(?:\s*<[^;(){}=]*>)?[\s*&]*)+)$")
        .unwrap()
});

/// NAME's declaration in SPAN: the last before OFFSET, or the first.
pub fn declaration(code: &Code, span: Span, name: &str, offset: usize) -> Option<Declaration> {
    let found: Vec<_> = code
        .words(name, span.open, span.close)
        .into_iter()
        .filter_map(|at| declaration_at(code, span, name, at))
        .collect();
    found
        .iter()
        .rev()
        .find(|d| d.name < offset)
        .or(found.first())
        .cloned()
}

pub(crate) fn declaration_type(prefix: &str) -> Option<usize> {
    let m = TYPE_PREFIX.captures(prefix)?;
    let types = m.get(1).unwrap();
    let words = identifiers(types.as_str());
    let first = IDENT.find(types.as_str()).map_or("", |m| m.as_str());
    if words.is_empty()
        || KEYWORDS.contains(&first)
        || words.iter().all(|w| QUALIFIERS.contains(&w.as_str()))
    {
        return None;
    }
    Some(types.start())
}

pub(crate) fn declaration_at(
    code: &Code,
    span: Span,
    name: &str,
    at: usize,
) -> Option<Declaration> {
    let statement = statement(code, span, at)?;
    let prefix = code.code(statement.start, at).trim_end();
    let type_start = statement.start + declaration_type(prefix)?;
    let mut after = at + name.len();
    while code.code.get(after).is_some_and(u8::is_ascii_whitespace) {
        after += 1;
    }
    let init = match code.code.get(after) {
        Some(b'=') if code.code.get(after + 1) != Some(&b'=') => {
            Some((after + 1, statement.end - 1))
        }
        Some(b';' | b'[' | b'(') => None,
        _ => return None,
    };
    // (one declarator: `int a, b;` is left alone)
    if code.code(statement.start, statement.end).contains(',')
        && init.is_none_or(|(s, _)| code.code(statement.start, s).contains(','))
    {
        return None;
    }
    Some(Declaration {
        type_start,
        statement,
        name: at,
        init,
    })
}

/// One variant: what it changes (a description), the replacements of the text, and the edit it realizes.
#[derive(Clone, Debug)]
pub struct Variant {
    pub what: String,
    pub replacements: Vec<(usize, usize, String)>,
}

impl Variant {
    pub fn apply(&self, text: &str) -> String {
        let mut out = text.to_owned();
        let mut sorted = self.replacements.clone();
        sorted.sort_by_key(|r| std::cmp::Reverse(r.0));
        for (from, to, new) in sorted {
            out.replace_range(from..to, &new);
        }
        out
    }
}

pub fn indent_of(code: &Code, offset: usize) -> String {
    let start = code.line_start(code.line(offset));
    code.src(start, offset)
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect()
}

/// Signed and unsigned spellings of the same width.
const SIGNS: &[(&str, &str)] = &[
    ("unsigned int", "int"),
    ("unsigned short", "short"),
    ("unsigned char", "signed char"),
    ("unsigned long", "long"),
    ("uint", "int"),
    ("u32", "s32"),
    ("u16", "s16"),
    ("u8", "s8"),
    ("unsigned", "int"),
];

pub static CONST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bconst\b\s*").unwrap());

/// The declaration's qualifier and signedness changed: `const` dropped or added, the type's sign swapped, both.
pub fn declaration_variants(code: &Code, d: &Declaration, name: &str) -> Vec<Variant> {
    let types = code.src(d.type_start, d.name);
    let line = code.line(d.name);
    let mut out = vec![];
    let toggled = if let Some(last) = CONST.find_iter(types).last() {
        format!("{}{}", &types[..last.start()], &types[last.end()..])
    } else if types.trim_end().ends_with(['*', '&']) {
        format!("{types}const ")
    } else {
        format!("const {types}")
    };
    let mut signed = None;
    for (a, b) in SIGNS {
        let swap = |from: &str, to: &str| -> Option<String> {
            let re = Regex::new(&format!(r"\b{}\b", regex::escape(from))).ok()?;
            re.find(types)
                .map(|m| format!("{}{to}{}", &types[..m.start()], &types[m.end()..]))
        };
        if let Some(s) = swap(a, b).or_else(|| swap(b, a)) {
            signed = Some(s);
            break;
        }
    }
    let mut push = |new: String| {
        if new != types {
            out.push(Variant {
                what: format!("line {line}: `{}{name}` as `{}{name}`", types, new),
                replacements: vec![(d.type_start, d.name, new)],
            });
        }
    };
    push(toggled.clone());
    if let Some(signed) = &signed {
        push(signed.clone());
        let both = if let Some(last) = CONST.find_iter(signed).last() {
            format!("{}{}", &signed[..last.start()], &signed[last.end()..])
        } else if signed.trim_end().ends_with(['*', '&']) {
            format!("{signed}const ")
        } else {
            format!("const {signed}")
        };
        push(both);
    }
    out
}

/// `T x = e;` as `T x;` and `x = e;` (not a constant or a reference).
pub fn split_initializer(code: &Code, d: &Declaration, name: &str) -> Option<Variant> {
    let (from, to) = d.init?;
    let types = code.src(d.type_start, d.name);
    // (not a `for` header's declaration)
    if d.statement.header
        || CONST.is_match(types)
        || types.contains('&')
        || code.code(from, to).trim_start().starts_with('{')
    {
        return None;
    }
    let indent = indent_of(code, d.statement.start);
    Some(Variant {
        what: format!(
            "line {}: `{name}`'s initializer split from its declaration",
            code.line(d.name)
        ),
        replacements: vec![(
            d.name + name.len(),
            d.statement.end,
            format!(";\n{indent}{name} ={};", code.src(from, to).trim_end()),
        )],
    })
}

/// The whole lines of a statement (when it has its lines to itself): their range, to remove it.
pub fn whole_lines(code: &Code, s: &Statement) -> Option<(usize, usize)> {
    let (first, last) = (code.line(s.start), code.line(s.end - 1));
    let start = code.line_start(first);
    let end = code.line_end(last);
    (code.code(start, s.start).trim().is_empty() && code.code(s.end, end).trim().is_empty())
        .then(|| (start, (end + 1).min(code.text.len())))
}

/// The local made a temporary: its one use (in the next statement) given its initializer.
pub fn inline_local(code: &Code, span: Span, d: &Declaration, name: &str) -> Option<Variant> {
    let (from, to) = d.init?;
    if d.statement.header {
        return None;
    }
    let uses: Vec<usize> = code
        .words(name, span.open, span.close)
        .into_iter()
        .filter(|&at| at != d.name)
        .collect();
    let [use_at] = uses[..] else { return None };
    let next = next_statement(code, span, d.statement.end)?;
    if !(next.start <= use_at && use_at < next.end) {
        return None;
    }
    // (a use that writes it, or takes its address, is not a read)
    let before = code.code(next.start, use_at).trim_end();
    let after = code.code(use_at + name.len(), next.end).trim_start();
    if before.ends_with('&') && !before.ends_with("&&")
        || after.starts_with("++")
        || after.starts_with("--")
        || (after.starts_with('=') && !after.starts_with("=="))
        || ["+=", "-=", "*=", "/=", "|=", "&=", "^=", "<<=", ">>="]
            .iter()
            .any(|op| after.starts_with(op))
    {
        return None;
    }
    let (start, end) = whole_lines(code, &d.statement)?;
    let init = code.src(from, to).trim();
    let simple = init.bytes().all(|b| ident_char(b) || b == b'.');
    Some(Variant {
        what: format!(
            "line {}: the local `{name}` made a temporary (its use given `{init}`)",
            code.line(d.name)
        ),
        replacements: vec![
            (start, end, String::new()),
            (
                use_at,
                use_at + name.len(),
                if simple {
                    init.to_owned()
                } else {
                    format!("({init})")
                },
            ),
        ],
    })
}

/// The declaration moved just before or after ANCHOR's (in the same block), its initializer left in place when
/// it moves earlier.
pub fn move_declaration(
    code: &Code,
    span: Span,
    d: &Declaration,
    name: &str,
    anchor: &Declaration,
    after: bool,
) -> Option<Variant> {
    let (start, end) = whole_lines(code, &d.statement)?;
    let (astart, aend) = whole_lines(code, &anchor.statement)?;
    if code.block(span.open, d.statement.start) != code.block(span.open, anchor.statement.start)
        || start == astart
    {
        return None;
    }
    let at = if after { aend } else { astart };
    if at == start || at == end {
        return None;
    }
    let lines = code.src(start, end).to_owned();
    let what = format!(
        "line {}: `{name}`'s declaration moved {} `{}`'s (line {})",
        code.line(d.name),
        if after { "after" } else { "before" },
        code.src(
            anchor.name,
            anchor.name + IDENT.find(&code.text[anchor.name..]).map_or(0, |m| m.end())
        ),
        code.line(anchor.name)
    );
    if at < start {
        // (earlier: `T x;` there, `x = e;` here)
        let declared = format!(
            "{}{name};\n",
            code.src(code.line_start(code.line(d.statement.start)), d.name)
        );
        let replacements = match d.init {
            None => vec![(start, end, String::new()), (at, at, lines)],
            Some((from, to)) => {
                if CONST.is_match(code.src(d.type_start, d.name))
                    || code.src(d.type_start, d.name).contains('&')
                {
                    return None;
                }
                let indent = indent_of(code, d.statement.start);
                vec![
                    (
                        start,
                        end,
                        format!("{indent}{name} ={};\n", code.src(from, to).trim_end()),
                    ),
                    (at, at, declared),
                ]
            }
        };
        Some(Variant { what, replacements })
    } else {
        // (later: only a declaration without an initializer, before any use of it)
        if d.init.is_some() || code.words(name, end, at).iter().any(|_| true) {
            return None;
        }
        Some(Variant {
            what,
            replacements: vec![(start, end, String::new()), (at, at, lines)],
        })
    }
}
