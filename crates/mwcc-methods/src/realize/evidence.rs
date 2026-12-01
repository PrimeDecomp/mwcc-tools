//! Evidence for the allocation nodes named by a replay. Instruction and object
//! identities are capture-local, including when a source line was inlined.
use super::*;
use crate::{oracle::trace_unit, unit::UnitRef};
use mwcc_oracle_core::{
    colouring::{correspondence, target},
    elf::Elf,
    provenance,
    release::sha256,
    runner::TraceOptions,
    source_guided::state::{SymbolicRelocation, relocations},
    trace::{self, Block, Instruction, Record},
    version::{Version, opcode_names},
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvaluateParams {
    /// A unit.load handle, or project and unit below.
    pub handle: Option<String>,
    pub project: Option<std::path::PathBuf>,
    pub unit: Option<String>,
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Evaluation {
    pub control: Value,
    pub replay: Value,
    pub candidates: BTreeMap<String, Value>,
}

struct Stage {
    name: String,
    position: usize,
    blocks: Vec<Block>,
}

impl Stage {
    fn instructions(&self) -> impl Iterator<Item = &Instruction> {
        self.blocks.iter().flat_map(|b| &b.instructions)
    }

    fn find(&self, pointer: &str) -> Option<(&Block, &Instruction)> {
        let mut matches = self.blocks.iter().flat_map(|b| {
            b.instructions
                .iter()
                .filter(move |i| i.pointer == pointer)
                .map(move |i| (b, i))
        });
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
}

struct Capture {
    frontend: Vec<(String, Vec<Value>)>,
    stages: Vec<Stage>,
    objects: BTreeMap<String, BTreeSet<String>>,
    provenance: provenance::Report,
}

impl Capture {
    fn read(trace: &trace::Trace, link: &str) -> Result<Self> {
        let mut stages = Vec::new();
        let mut objects = BTreeMap::<String, BTreeSet<String>>::new();
        let mut stage = None::<Stage>;
        let mut listing = "";
        let mut backend = String::new();
        for r in &trace.records {
            if r.kind.starts_with("pv.") {
                backend.push_str(&r.raw);
            }
            // Keep the original trace positions used by the provenance parser.
            backend.push('\n');
            match r.kind.as_str() {
                "pc.object" => {
                    objects
                        .entry(r.get("p")?.into())
                        .or_default()
                        .insert(r.get("name")?.into());
                }
                "st.stage" => listing = r.get("name")?,
                "st.block" => {
                    if let Some(stage) = &mut stage {
                        stage.blocks.push(Block {
                            pointer: r.get("p")?.into(),
                            index: r.number("index")?,
                            weight: r.number("weight")?,
                            successors: r
                                .get("succ")?
                                .split(',')
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .collect(),
                            instructions: vec![],
                        });
                    }
                }
                "st.i" => {
                    if let Some(stage) = &mut stage {
                        stage
                            .blocks
                            .last_mut()
                            .context("st.i precedes st.block")?
                            .instructions
                            .push(trace::instruction(r)?);
                    }
                }
                "st.end" => stages.extend(stage.take()),
                kind if kind.starts_with("st.")
                    && r.fields.get("link").is_some_and(|s| s == link) =>
                {
                    stage = Some(Stage {
                        name: match kind {
                            "st.codegen" => "code generation",
                            "st.listing" => listing,
                            _ => kind.trim_start_matches("st."),
                        }
                        .into(),
                        position: r.line,
                        blocks: vec![],
                    });
                }
                _ => {}
            }
        }
        let frontend = frontend_passes(
            &trace.records,
            link,
            stages.first().map_or(0, |s| s.position),
        );
        Ok(Self {
            frontend,
            stages,
            objects,
            provenance: provenance::parse(&backend)?,
        })
    }

    fn object_name(&self, pointer: &str) -> Option<&str> {
        let names = self.objects.get(pointer)?;
        (names.len() == 1).then(|| names.first().unwrap().as_str())
    }
}

fn frontend_passes(records: &[Record], link: &str, codegen: usize) -> Vec<(String, Vec<Value>)> {
    static GENERATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@\d+").unwrap());
    let mut passes = vec![];
    if let Some(expand) = records
        .iter()
        .rposition(|r| r.line < codegen && r.kind == "inl.expand")
    {
        let decisions = records[expand..].iter().take_while(|r| r.line < codegen && r.kind != "pv.function.begin")
            .filter(|r| matches!(r.kind.as_str(), "inl.begin" | "inl.end"))
            .map(|r| json!({"record": r.kind, "function": r.fields.get("function"),
                "link": r.fields.get("link"), "depth": r.fields.get("depth"), "expanded": r.fields.get("expanded")}))
            .collect();
        passes.push(("inlining".into(), decisions));
    }
    let mut pass = None::<(String, Vec<Value>)>;
    let mut names = BTreeMap::new();
    for r in records {
        match r.kind.as_str() {
            "ce.pass" if r.fields.get("link").is_some_and(|s| s == link) => {
                names.clear();
                pass = Some((
                    format!("IRO common subexpressions {}", r.get("n").unwrap_or("?")),
                    vec![],
                ));
            }
            "ce.end" => passes.extend(pass.take()),
            "ce.l" | "ce.move" | "ce.replace" | "ce.temp" => {
                if let Some((_, tokens)) = &mut pass {
                    let mut fields = r.fields.clone();
                    fields.remove("line");
                    for field in fields.values_mut() {
                        *field = GENERATED
                            .replace_all(field, |m: &regex::Captures<'_>| {
                                let next = names.len();
                                format!("@{}", names.entry(m[0].to_owned()).or_insert(next))
                            })
                            .into_owned();
                    }
                    tokens.push(json!({"record": r.kind, "fields": fields}));
                }
            }
            _ => {}
        }
    }
    passes
}

fn object_pointer(operand: &trace::Operand) -> String {
    format!(
        "{:08x}",
        u32::from_le_bytes(operand.raw[6..10].try_into().unwrap())
    )
}

fn register(operand: &trace::Operand, class: u8, number: u32) -> bool {
    operand.is_register() && operand.raw[1] == class && operand.register() == number
}

#[derive(Serialize)]
struct Site<'a> {
    instruction: &'a str,
    block: i32,
    operand: usize,
    line: Option<i32>,
}

fn sites(blocks: &[Block], class: u8, number: u32, definition: bool) -> Vec<Site<'_>> {
    blocks
        .iter()
        .flat_map(|block| {
            block.instructions.iter().flat_map(move |i| {
                i.operands
                    .iter()
                    .enumerate()
                    .filter_map(move |(operand, o)| {
                        (register(o, class, number)
                            && if definition { o.defines() } else { o.uses() })
                        .then_some(Site {
                            instruction: &i.pointer,
                            block: block.index,
                            operand,
                            line: i.line,
                        })
                    })
            })
        })
        .collect()
}

/// Reaching definitions for one register. A live-in or a join with multiple
/// definitions cannot establish a use of the particular definition.
fn reaching_uses<'a>(blocks: &'a [Block], class: u8, number: u32, pointer: &str) -> Vec<Site<'a>> {
    let indexes: BTreeMap<_, _> = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.pointer.as_str(), i))
        .collect();
    let mut predecessors = vec![vec![]; blocks.len()];
    for (i, b) in blocks.iter().enumerate() {
        for s in &b.successors {
            if let Some(&j) = indexes.get(s.as_str()) {
                predecessors[j].push(i);
            }
        }
    }
    let defines = |i: &Instruction| {
        i.operands
            .iter()
            .any(|o| register(o, class, number) && o.defines())
    };
    let mut entry = vec![BTreeSet::new(); blocks.len()];
    let last: Vec<_> = blocks
        .iter()
        .map(|b| {
            b.instructions
                .iter()
                .rfind(|i| defines(i))
                .map(|i| i.pointer.as_str())
        })
        .collect();
    loop {
        let mut changed = false;
        for (i, pred) in predecessors.iter().enumerate() {
            let mut reaching = BTreeSet::new();
            if i == 0 || pred.is_empty() {
                reaching.insert(None);
            }
            for &j in pred {
                if let Some(p) = last[j] {
                    reaching.insert(Some(p));
                } else {
                    reaching.extend(entry[j].iter().copied());
                }
            }
            changed |= entry[i] != reaching;
            entry[i] = reaching;
        }
        if !changed {
            break;
        }
    }
    let selected = BTreeSet::from([Some(pointer)]);
    let mut out = vec![];
    for (b, mut state) in blocks.iter().zip(entry) {
        for i in &b.instructions {
            if state == selected {
                out.extend(i.operands.iter().enumerate().filter_map(|(operand, o)| {
                    (register(o, class, number) && o.uses()).then_some(Site {
                        instruction: &i.pointer,
                        block: b.index,
                        operand,
                        line: i.line,
                    })
                }));
            }
            if defines(i) {
                state = BTreeSet::from([Some(i.pointer.as_str())]);
            }
        }
    }
    out
}

struct ObjectCode {
    words: Vec<u32>,
    relocations: Vec<SymbolicRelocation>,
    /// A word-sized constant at the relocation target, when resolved in this object.
    data: BTreeMap<u32, u32>,
}

impl ObjectCode {
    fn read(bytes: &[u8], link: &str) -> Result<Self> {
        let elf = Elf::parse(bytes)?;
        let symbol = elf
            .symbols()?
            .into_iter()
            .find(|s| s.kind == 2 && s.name == link)
            .context("function is missing from the emitted object")?;
        let words = elf.function_words(&symbol)?;
        let mut data = BTreeMap::new();
        for r in elf.relocations()? {
            if r.section != symbol.section
                || !(symbol.value..symbol.value + symbol.size).contains(&r.offset)
            {
                continue;
            }
            if let Some((section, offset)) = elf
                .sections
                .get(r.symbol.section)
                .zip(usize::try_from(i64::from(r.symbol.value) + i64::from(r.addend)).ok())
                && matches!(
                    section.name.as_str(),
                    ".sdata2" | ".rodata" | ".sdata" | ".data"
                )
                && let Some(bytes) = section.data.get(offset..).and_then(|data| data.get(..4))
            {
                data.insert(
                    (r.offset - symbol.value) & !3,
                    u32::from_be_bytes(bytes.try_into().unwrap()),
                );
            }
        }
        Ok(Self {
            words,
            relocations: relocations(bytes, link)?,
            data,
        })
    }

    fn emission(&self, capture: &Capture, pointer: &str) -> Option<Value> {
        let final_code = capture
            .stages
            .iter()
            .find(|s| s.name == "FINAL CODE AFTER INSTRUCTION SCHEDULING")?;
        if final_code.instructions().count() != self.words.len() {
            return None;
        }
        let (_, i) = final_code.find(pointer)?;
        let index = final_code
            .instructions()
            .position(|i| i.pointer == pointer)?;
        let word = self.words[index];
        let offset = index as u32 * 4;
        let asm = mwcc_compare::strict::elf::disassemble_word(word, offset);
        let mnemonic = asm.split_whitespace().next()?;
        if !opcode_names(Version::Gc27)
            .get(&i.opcode)?
            .eq_ignore_ascii_case(mnemonic)
        {
            return None;
        }
        let fields = target::register_fields(word)?;
        let defs: BTreeSet<_> = i
            .operands
            .iter()
            .filter(|o| o.defines())
            .map(|o| (o.class(), o.register()))
            .collect();
        let actual: BTreeSet<_> = fields
            .iter()
            .filter(|f| f.3.contains('d'))
            .map(|f| (f.0.to_owned(), f.2))
            .collect();
        if defs.is_empty() || defs != actual {
            return None;
        }
        Some(json!({
            "offset": offset, "word": format!("{word:08x}"), "instruction": asm, "definitions": defs,
            "relocations": self.relocations.iter().filter(|r| r.offset & !3 == offset).collect::<Vec<_>>(),
            "data_word": self.data.get(&offset).map(|bits| format!("{bits:08x}")),
        }))
    }
}

fn node_binding<'a>(
    capture: &'a Capture,
    link: &str,
    round: &Round,
    round_index: usize,
    v: u32,
) -> Option<(
    &'a mwcc_oracle_core::value_history::Function,
    &'a mwcc_oracle_core::value_history::Birth,
)> {
    use mwcc_oracle_core::evidence::EvaluationState;
    let graph = capture
        .provenance
        .graphs
        .graphs
        .iter()
        .filter(|g| g.class == round.class && g.link == link)
        .nth(round_index)?;
    if graph.start != round.start
        || graph.count != round.count
        || !graph.nodes.keys().eq(round.nodes.keys())
        || graph.observations.state != EvaluationState::Satisfied
    {
        return None;
    }
    let binding = &graph.nodes.get(&v)?.binding;
    let [id] = binding.direct.as_slice() else {
        return None;
    };
    if !binding.contributors.is_empty() || binding.evidence.state != EvaluationState::Satisfied {
        return None;
    }
    let function = capture
        .provenance
        .history
        .functions
        .iter()
        .find(|f| f.id == id.function)?;
    let birth = function.births.iter().find(|b| b.id == *id)?;
    Some((function, birth))
}

/// Find the exact source-name side of a simple IRO copy observation, scoped to
/// the same function and the same compiler-created object name.
fn propagated_local<'a>(
    records: &'a [Record],
    link: &str,
    name: &str,
    line: i32,
) -> Option<(&'a str, &'a Record)> {
    static COPY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\(30#\d+ \(4#\d+ ([A-Za-z_]\w*)\) \(4#\d+ (@\d+)\)\)$").unwrap()
    });
    let start = records.iter().position(|r| {
        r.kind == "pv.function.begin" && r.fields.get("link").is_some_and(|s| s == link)
    })?;
    let mut matches = records[start + 1..]
        .iter()
        .take_while(|r| !matches!(r.kind.as_str(), "ra.before" | "pv.function.end"))
        .filter(|r| r.kind == "pp.copy" && r.number::<i32>("line").ok() == Some(line))
        .filter_map(|r| {
            let tree = COPY.captures(r.get("tree").ok()?)?;
            (tree.get(2)?.as_str() == name).then_some((tree.get(1)?.as_str(), r))
        });
    let first = matches.next()?;
    matches.all(|(local, _)| local == first.0).then_some(first)
}

struct Origin {
    data: Value,
    local: Option<(String, Declaration)>,
}

struct Source<'a> {
    code: &'a Code,
    span: Span,
    file: &'a str,
}

fn origin(
    capture: &Capture,
    trace: &trace::Trace,
    allocation: &Allocation,
    round: &Round,
    object: Option<&ObjectCode>,
    source: &Source<'_>,
    v: u32,
) -> Origin {
    let Source { code, span, file } = *source;
    let link = &allocation.before.link;
    let round_index = allocation
        .before
        .rounds
        .iter()
        .filter(|r| r.class == round.class)
        .count()
        - 1;
    let defs = sites(&allocation.before.blocks, round.class, v, true);
    let all_uses = sites(&allocation.before.blocks, round.class, v, false);
    let lines = |sites: &[Site<'_>]| {
        sites
            .iter()
            .filter_map(|s| s.line.filter(|l| *l > 0))
            .collect::<BTreeSet<_>>()
    };
    let mut data = json!({"vreg": v, "definitions": defs, "use_sites": all_uses, "status": "indeterminate",
        "name": null, "kind": "unnamed", "tree": null, "declaration": null, "defs": lines(&defs), "uses": lines(&all_uses)});
    let resolve = |data: &mut Value| -> Result<(String, Declaration)> {
        let (function, birth) = node_binding(capture, link, round, round_index, v).context(
            "no unique graph-to-birth binding (register generation or coalescing evidence missing)",
        )?;
        data["value"] = json!(birth);
        let [definition] = defs.as_slice() else {
            anyhow::bail!(
                "the allocation node has {} definitions; a single source origin is not established",
                defs.len()
            );
        };
        let uses = reaching_uses(
            &allocation.before.blocks,
            round.class,
            v,
            definition.instruction,
        );
        data["reached_uses"] = json!(uses);
        ensure!(
            uses.len() == all_uses.len() && !uses.is_empty(),
            "the definition does not uniquely reach every recorded use"
        );
        let i = allocation
            .before
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .find(|i| i.pointer == definition.instruction)
            .unwrap();
        let mut path = vec![];
        let mut location = None;
        let mut initial = None;
        for stage in capture
            .stages
            .iter()
            .take_while(|s| !s.name.starts_with("precolor") && s.name != "AFTER REGISTER COLORING")
        {
            if stage.position <= birth.trace_position {
                continue;
            }
            if let Some((block, observed)) = stage.find(definition.instruction) {
                if observed.opcode != i.opcode || observed.operands != i.operands {
                    initial = None;
                    path.push(json!({"pass": stage.name, "position": stage.position, "instruction": observed.pointer,
                        "change": "definition operands differ"}));
                    continue;
                }
                let here = (&block.pointer, block.index, block.weight, observed.line);
                if location != Some(here) {
                    path.push(json!({"pass": stage.name, "position": stage.position, "instruction": observed.pointer,
                        "block": block.index, "weight": block.weight, "line": observed.line}));
                    location = Some(here);
                }
                if stage.name == "code generation" {
                    initial = Some(observed);
                }
            } else {
                initial = None;
            }
        }
        data["passes"] = json!(path);
        data["opcode"] = json!(opcode_names(Version::Gc27).get(&i.opcode));
        if let Some(emission) = object.and_then(|o| o.emission(capture, definition.instruction)) {
            data["emission"] = emission;
        }
        let initial = initial.context(
            "the same definition could not be followed from allocation to code generation",
        )?;
        let line = initial
            .line
            .filter(|l| *l > 0)
            .or(birth.line.filter(|l| *l > 0))
            .context("the code generation definition has no source line")?;
        let line_usize = usize::try_from(line)?;
        ensure!(
            (code.line(span.open)..=code.line(span.close)).contains(&line_usize),
            "the definition's source line is outside the selected function"
        );
        data["codegen_uses"] = json!(reaching_uses(
            &capture
                .stages
                .iter()
                .find(|s| s.name == "code generation")
                .unwrap()
                .blocks,
            round.class,
            v,
            &initial.pointer
        ));
        let expression = birth
            .expression
            .and_then(|id| function.expressions.iter().find(|e| e.id == id));
        data["expression_context"] = json!(expression);
        let object_operand = initial
            .operands
            .iter()
            .find(|o| o.kind() == 3)
            .map(object_pointer);
        let operand_name = object_operand
            .as_deref()
            .and_then(|p| capture.object_name(p));
        let binding = birth
            .object
            .as_ref()
            .filter(|o| o.name_complete)
            .and_then(|o| o.name_text.as_deref());
        let is_identifier = |s: &str| IDENT.find(s).is_some_and(|m| m.as_str() == s);
        let (name, source_evidence, alias) = if let Some(name) =
            operand_name.filter(|s| is_identifier(s))
        {
            (
                name,
                "symbolic operand of the code generation definition",
                None,
            )
        } else if let Some(name) = binding.filter(|s| is_identifier(s)) {
            (
                name,
                "object binding of the graph register generation",
                None,
            )
        } else if let Some((name, record)) =
            binding.and_then(|name| propagated_local(&trace.records, link, name, line))
        {
            (
                name,
                "IRO copy propagation from the bound temporary to a source local",
                Some(record),
            )
        } else {
            anyhow::bail!(
                "no named source operand or proven local copy for the code generation definition"
            );
        };
        let at = code.line_end(line_usize);
        let d = declaration(code, span, name, at)
            .context("the named compiler object has no corresponding source declaration")?;
        ensure!(
            code.words(name, code.line_start(line_usize), at).len() == 1,
            "the named source operand has no unique occurrence on the code generation line"
        );
        ensure!(
            d.name < at
                && declaration(code, span, name, span.open)
                    .is_some_and(|first| first.name == d.name),
            "the compiler name cannot be disambiguated between source declarations"
        );
        let expression = if let Some((a, b)) = d.init {
            code.src(a, b).trim()
        } else {
            name
        };
        data["status"] = json!("resolved");
        data["name"] = json!(name);
        data["kind"] = json!("local");
        data["declaration"] = json!(code.line(d.name));
        data["source"] = json!({
            "file": file, "name": name, "line": line, "declaration_line": code.line(d.name),
            "expression": expression, "evidence": source_evidence,
            "operand_object": object_operand, "operand_name": operand_name,
            "copy": alias.map(|r| json!({"pass": "IRO copy propagation", "trace_position": r.line, "tree": r.fields.get("tree")})),
        });
        Ok((name.into(), d))
    };
    match resolve(&mut data) {
        Ok(local) => Origin {
            data,
            local: Some(local),
        },
        Err(error) => {
            data["missing"] = json!(error.to_string());
            Origin { data, local: None }
        }
    }
}

fn nodes(edit: &Edit) -> Vec<u32> {
    match edit {
        Edit::Move { node, .. }
        | Edit::Drop(node)
        | Edit::Degree(node, _)
        | Edit::Neighbours(node, _) => vec![*node],
        Edit::Order(order) => colouring::renumbered(order),
        Edit::Link(a, b) | Edit::Unlink(a, b) => vec![*a, *b],
    }
}

fn variants(code: &Code, span: Span, value: &Origin, v: u32) -> Vec<Variant> {
    let Some((name, d)) = &value.local else {
        return vec![];
    };
    let ty = code.code(d.type_start, d.name).trim();
    let mut out = if ty.contains('&') {
        vec![]
    } else {
        declaration_variants(code, d, name)
    };
    if let Some((start, end)) = d.init {
        let init = code.src(start, end).trim();
        let local = format!("mwccValue{v}");
        let indent = indent_of(code, d.statement.start);
        if !d.statement.header && code.words(&local, span.open, span.close).is_empty() {
            if let Some(ty) = ty.strip_suffix('&').map(str::trim_end)
                && !ty.contains(['&', '*'])
            {
                for qualifier in [" const", ""] {
                    out.push(Variant {
                        what: format!("bind `{name}` through a{} pointer", qualifier),
                        replacements: vec![(
                            d.statement.start, d.statement.end,
                            format!("{ty}*{qualifier} {local} = &({init});\n{indent}{ty}& {name} = *{local};"),
                        )],
                    });
                }
            }
            // A literal initializer can be substituted at a known read without
            // moving a call or changing its evaluation count.
            static FLOAT: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"^\d+(?:\.\d*)?[fF]$").unwrap());
            if ty == "const float"
                && FLOAT.is_match(init)
                && let Some((from, to)) = whole_lines(code, &d.statement)
                && let [use_at] = code
                    .words(name, span.open, span.close)
                    .into_iter()
                    .filter(|&at| at != d.name)
                    .collect::<Vec<_>>()
                    .as_slice()
                && *use_at >= to
                && let Some(s) = statement(code, span, *use_at)
                && s.simple()
                && code.code(s.start, *use_at).trim_end().ends_with([',', '('])
                && code
                    .code(*use_at + name.len(), s.end)
                    .trim_start()
                    .starts_with([',', ')'])
            {
                out.push(Variant {
                    what: format!("pass `{init}` at the recorded use of `{name}`"),
                    replacements: vec![
                        (from, to, String::new()),
                        (*use_at, *use_at + name.len(), init.into()),
                    ],
                });
            }
        }
    }
    if let Some(v) = inline_local(code, span, d, name) {
        out.push(v);
    }
    // Keep trial order independent of the order of regex or map results.
    out.truncate(3);
    out
}

struct Draft {
    edits: Vec<usize>,
    variant: Variant,
}

fn combine(a: &Draft, b: &Draft) -> Option<Draft> {
    let mut replacements = a.variant.replacements.clone();
    replacements.extend(b.variant.replacements.iter().cloned());
    replacements.sort_by_key(|r| (r.0, r.1));
    if replacements
        .windows(2)
        .any(|p| p[0].0 == p[1].0 || p[0].1 > p[1].0)
    {
        return None;
    }
    Some(Draft {
        edits: a.edits.iter().chain(&b.edits).copied().collect(),
        variant: Variant {
            what: format!("{} + {}", a.variant.what, b.variant.what),
            replacements,
        },
    })
}

fn options(link: &str) -> TraceOptions {
    TraceOptions {
        backend: true,
        cse: true,
        stages: true,
        listing: true,
        names: true,
        functions: vec![link.into()],
        ..TraceOptions::default()
    }
}

fn graph_signature(round: &Round) -> Value {
    json!({
        "start": round.start, "count": round.count, "k": round.k,
        "nodes": round.nodes.iter().map(|(n, node)| (n, node.degree, node.flags, node.color, &node.neighbors)).collect::<Vec<_>>(),
        "order": round.order, "colors": round.colors,
    })
}

fn last_round(allocation: &Allocation, class: u8) -> Option<&Round> {
    allocation.before.rounds.iter().rfind(|r| r.class == class)
}

fn snapshot_tokens(stage: &Stage, capture: &Capture) -> Vec<Value> {
    let blocks: BTreeMap<_, _> = stage
        .blocks
        .iter()
        .map(|b| (b.pointer.as_str(), b.index))
        .collect();
    let mut anonymous = BTreeMap::new();
    let mut tokens = vec![];
    for block in &stage.blocks {
        tokens.push(
            json!({"block": block.index, "weight": block.weight, "successors":
            block.successors.iter().map(|s| blocks.get(s.as_str())).collect::<Vec<_>>()}),
        );
        for i in &block.instructions {
            let operands: Vec<_> = i
                .operands
                .iter()
                .map(|o| match o.kind() {
                    0 => json!([o.class(), o.register(), o.effect()]),
                    3 => {
                        let pointer = object_pointer(o);
                        let raw = capture.object_name(&pointer).unwrap_or("?");
                        let name = if raw == "?" || is_generated(raw) {
                            let next = anonymous.len();
                            format!("@{}", anonymous.entry(pointer).or_insert(next))
                        } else {
                            raw.to_owned()
                        };
                        json!([
                            "symbol",
                            name,
                            i32::from_le_bytes(o.raw[2..6].try_into().unwrap())
                        ])
                    }
                    4 => json!([
                        "label",
                        blocks.get(
                            format!(
                                "{:08x}",
                                u32::from_le_bytes(o.raw[2..6].try_into().unwrap())
                            )
                            .as_str()
                        )
                    ]),
                    _ => json!(o.text()),
                })
                .collect();
            tokens.push(json!({"opcode": i.opcode, "flags": i.flags, "operands": operands}));
        }
    }
    tokens
}

fn is_generated(name: &str) -> bool {
    name.strip_prefix('@')
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

fn first_difference<T: PartialEq>(a: &[T], b: &[T]) -> Option<usize> {
    a.iter()
        .zip(b)
        .position(|(a, b)| a != b)
        .or_else(|| (a.len() != b.len()).then_some(a.len().min(b.len())))
}

fn first_divergence(first: &Capture, second: &Capture) -> Value {
    for ((a, x), (b, y)) in first.frontend.iter().zip(&second.frontend) {
        if a != b {
            return json!({"control_pass": a, "candidate_pass": b, "change": "observed IRO pass sequence differs"});
        }
        if let Some(index) = first_difference(x, y) {
            return json!({"pass": a, "index": index, "control": x.get(index), "candidate": y.get(index)});
        }
    }
    if first.frontend.len() != second.frontend.len() {
        return json!({"pass": "IRO common subexpressions", "change": "observed IRO pass count differs",
            "control_count": first.frontend.len(), "candidate_count": second.frontend.len()});
    }
    for (a, b) in first.stages.iter().zip(&second.stages) {
        if a.name != b.name {
            return json!({"control_pass": a.name, "candidate_pass": b.name, "change": "observed pass sequence differs"});
        }
        let x = snapshot_tokens(a, first);
        let y = snapshot_tokens(b, second);
        if let Some(index) = first_difference(&x, &y) {
            return json!({"pass": a.name, "index": index, "control": x.get(index), "candidate": y.get(index)});
        }
    }
    let common = first.stages.len().min(second.stages.len());
    if first.stages.len() != second.stages.len() {
        return json!({"control_pass": first.stages.get(common).map(|s| &s.name),
            "candidate_pass": second.stages.get(common).map(|s| &s.name), "change": "observed pass sequence differs"});
    }
    json!(null)
}

fn object_difference(a: &ObjectCode, b: &ObjectCode) -> Value {
    let mut words = vec![];
    for (i, (x, y)) in (0..a.words.len().max(b.words.len()))
        .map(|i| (a.words.get(i), b.words.get(i)))
        .enumerate()
    {
        if x != y {
            words.push(json!({"offset": i * 4, "control": x.map(|w| format!("{w:08x}")), "candidate": y.map(|w| format!("{w:08x}"))}));
        }
    }
    let references = |code: &ObjectCode, other: &ObjectCode| {
        code.relocations.iter()
        .filter(|r| !other.relocations.contains(r) || code.data.get(&(r.offset & !3)) != other.data.get(&(r.offset & !3)))
        .map(|r| json!({"relocation": r, "data_word": code.data.get(&(r.offset & !3)).map(|bits| format!("{bits:08x}"))}))
        .collect::<Vec<_>>()
    };
    json!({
        "control_bytes": a.words.len() * 4, "candidate_bytes": b.words.len() * 4,
        "instruction_words_changed": words.len(), "instructions": words,
        "relocations_removed": references(a, b), "relocations_added": references(b, a),
    })
}

fn observed_decisions(
    original: &Round,
    edits: &[Edit],
    first: &Allocation,
    second: &Allocation,
    class: &str,
    capture: &Capture,
    object: &ObjectCode,
) -> Result<Value> {
    let Some(candidate) = last_round(second, original.class) else {
        return Ok(json!({"status": "indeterminate", "missing": "no candidate allocation round"}));
    };
    let remap = target::remap(first, second, Version::Gc27);
    let mapping = correspondence::compare(
        first,
        second,
        &remap,
        class,
        Default::default(),
        Default::default(),
    )?
    .inferred_mapping;
    let (_, rename) = colouring::edited(original, edits)?;
    let slot = |v| rename.get(&v).copied().unwrap_or(v);
    let mut rows = vec![];
    for edit in edits {
        let mut pairs = BTreeSet::new();
        for node in nodes(edit) {
            pairs.extend(
                original
                    .nodes
                    .keys()
                    .copied()
                    .filter(|v| *v >= 32 && *v != node)
                    .filter(|&v| (v < node) != (slot(v) < slot(node)))
                    .map(|v| (node, v)),
            );
        }
        let rows_before = rows.len();
        for (node, other) in pairs {
            let expected = slot(node) < slot(other);
            let observed = mapping
                .get(&node)
                .zip(mapping.get(&other))
                .map(|(a, b)| a < b);
            rows.push(json!({"edit": edit, "nodes": [node, other], "candidate_nodes": [mapping.get(&node), mapping.get(&other)],
                "expected_before": expected, "observed_before": observed,
                "status": if observed == Some(expected) { "exercised" } else if observed.is_some() { "not_exercised" } else { "indeterminate" }}));
        }
        if rows.len() == rows_before {
            rows.push(json!({"edit": edit, "status": "indeterminate", "missing": "no observable register-order inversion for this edit"}));
        }
    }
    let status = if rows.iter().any(|r| r["status"] == "not_exercised") {
        "not_exercised"
    } else if rows.iter().any(|r| r["status"] != "exercised") {
        "indeterminate"
    } else {
        "exercised"
    };
    let mut baseline_count = first
        .before
        .rounds
        .iter()
        .filter(|r| r.class == original.class);
    let replay = colouring::replay(
        original,
        class,
        baseline_count.next().map(|r| r.count),
        edits,
        None,
    )?;
    let mut colours = candidate.colors.iter().map(|(v, c)| (*v, c.0)).collect();
    colouring::final_colours(candidate, &mut colours);
    let round_index = second
        .before
        .rounds
        .iter()
        .filter(|r| r.class == original.class)
        .count()
        - 1;
    let values: Vec<_> = edits.iter().flat_map(nodes).collect::<BTreeSet<_>>().into_iter().map(|v| {
        let mapped = mapping.get(&v);
        let definitions = mapped.map(|n| sites(&second.before.blocks, original.class, *n, true)).unwrap_or_default();
        let binding = mapped.and_then(|n| node_binding(capture, &second.before.link, candidate, round_index, *n).map(|(_, b)| b));
        json!({"control_node": v, "candidate_node": mapped, "candidate_value": binding,
            "expected_physical": replay.colour.get(&v), "actual_physical": mapped.and_then(|n| colours.get(n)),
            "candidate_definitions": definitions, "candidate_emission": definitions.iter()
                .filter_map(|d| object.emission(capture, d.instruction)).collect::<Vec<_>>()})
    }).collect();
    let allocation: Vec<_> = replay.colour.iter().filter_map(|(v, expected)| {
        let mapped = mapping.get(v)?;
        let actual = colours.get(mapped)?;
        (expected != actual).then_some(json!({"node": v, "candidate_node": mapped, "expected": expected, "actual": actual}))
    }).collect();
    Ok(
        json!({"status": status, "order": rows, "values": values, "paired_instructions": remap.paired,
        "mapped_nodes": mapping.len(), "replayed_colours_compared": replay.colour.keys().filter(|v| mapping.get(v).is_some_and(|m| colours.contains_key(m))).count(),
        "replayed_colour_disagreements": allocation}),
    )
}

fn allocation_for<'a>(trace: &'a trace::Trace, link: &str) -> Result<&'a Allocation> {
    let mut matches = trace.allocations.iter().filter(|a| a.before.link == link);
    let first = matches
        .next()
        .context("function is missing from compiler trace")?;
    ensure!(
        matches.next().is_none(),
        "multiple allocation traces for {link}"
    );
    Ok(first)
}

pub(super) fn realize(
    call: &mut Call<'_>,
    params: &RealizeParams,
    input: &crate::colouring::LoadedTrace,
    allocation: &Allocation,
    round: &Round,
    edits: &[Edit],
    file: String,
) -> Result<RealizeResult> {
    let class = class_name(round.class);
    let source = input.text.as_deref().unwrap();
    let code = Code::new(source);
    let link = &allocation.before.link;
    let lines = allocation
        .before
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|i| i.line.and_then(|l| usize::try_from(l).ok()))
        .collect();
    let span = function_span(
        &code,
        &source_function_name(&allocation.before.function, link),
        &lines,
    )
    .context("the selected function could not be located in the captured source")?;
    let mut timing = crate::Timing::default();
    let mut compiled_control = None;
    let mut control = json!(null);
    let recipe = params
        .evaluate
        .as_ref()
        .map(|p| {
            crate::unit::resolve(
                call,
                &UnitRef {
                    handle: p.handle.clone(),
                    project: p.project.clone(),
                    unit: p.unit.clone(),
                },
            )
        })
        .transpose()?;
    let trace_options = options(link);
    let timeout = crate::timeout(params.evaluate.as_ref().and_then(|p| p.timeout_ms));
    if let Some(recipe) = &recipe {
        ensure!(
            recipe.unit.version == Some(input.version)
                && recipe.unit.source.replace('\\', "/") == file,
            "the configured unit's compiler version or source path differs from the capture"
        );
        let built = std::fs::read(&recipe.unit.base_path)
            .with_context(|| format!("read build object {}", recipe.unit.base_path.display()))?;
        let overlays = if std::fs::read(recipe.unit.directory.join(&file))
            .ok()
            .as_deref()
            == Some(source.as_bytes())
        {
            BTreeMap::new()
        } else {
            BTreeMap::from([(file.clone(), Some(source.to_owned()))])
        };
        let compiled = trace_unit(
            call,
            &mut timing,
            recipe,
            &overlays,
            None,
            &trace_options,
            timeout,
        )?;
        let parsed = trace::parse(&compiled.trace)?;
        let a = allocation_for(&parsed, link)?;
        let verified = colouring::verify(a, &class)?;
        let same_build = compiled.object == built;
        let same_capture = input.object.as_ref().map(|o| compiled.object == *o);
        let same_graph = last_round(a, round.class)
            .is_some_and(|r| graph_signature(r) == graph_signature(round));
        control = json!({
            "status": if same_build && same_capture != Some(false) && same_graph && verified.as_ref().is_some_and(|v| v["ok"] == true) {
                "verified"
            } else { "mismatch" },
            "project": recipe.project.root, "unit": recipe.unit.name, "flags": recipe.unit.flags,
            "build_object": recipe.unit.base_path, "matches_build_object": same_build,
            "matches_capture_object": same_capture, "matches_capture_graph": same_graph,
            "object_sha256": sha256(&compiled.object), "build_sha256": sha256(&built), "verify": verified,
        });
        if control["status"] == "verified" {
            compiled_control = Some((parsed, compiled.object));
        }
    }
    let (observed_trace, observed_object) = compiled_control
        .as_ref()
        .map_or((&input.trace, input.object.as_deref()), |(t, o)| {
            (t, Some(o.as_slice()))
        });
    let observed = allocation_for(observed_trace, link)?;
    let observed_round =
        last_round(observed, round.class).context("no observed colouring round")?;
    let capture = Capture::read(observed_trace, link)?;
    let object = observed_object
        .map(|o| ObjectCode::read(o, link))
        .transpose()?;
    let source_view = Source {
        code: &code,
        span,
        file: &file,
    };
    let mut origins = BTreeMap::new();
    for v in edits.iter().flat_map(|edit| {
        let mut values = nodes(edit);
        if let Edit::Move { anchor, .. } = edit {
            values.push(*anchor);
        }
        values
    }) {
        origins.entry(v).or_insert_with(|| {
            origin(
                &capture,
                observed_trace,
                observed,
                observed_round,
                object.as_ref(),
                &source_view,
                v,
            )
        });
    }
    let names = crate::colouring::names(input, allocation)?;
    let descriptions: Vec<_> = edits
        .iter()
        .map(|e| describe(e, &class, &names, round))
        .collect();
    let mut skipped = vec![];
    let mut per_edit = vec![];
    for (i, edit) in edits.iter().enumerate() {
        let edits = vec![i];
        let mut proposed = vec![];
        for v in nodes(edit) {
            let value = &origins[&v];
            let mut variants = variants(&code, span, value, v);
            if let Edit::Move { anchor, after, .. } = edit
                && let (Some((name, d)), Some((_, towards))) =
                    (&value.local, &origins[anchor].local)
            {
                let moved = [*after, !*after]
                    .into_iter()
                    .filter_map(|after| move_declaration(&code, span, d, name, towards, after));
                variants.splice(..0, moved);
            }
            if variants.is_empty() {
                skipped.push(format!(
                    "{}: %{v}: {}",
                    descriptions[i],
                    value.data["missing"]
                        .as_str()
                        .unwrap_or("no bounded rewrite for this source expression")
                ));
            }
            proposed.extend(variants.into_iter().map(|variant| Draft {
                edits: edits.clone(),
                variant,
            }));
        }
        per_edit.push(proposed);
    }
    // A small cross product of the strongest independent changes. Give one
    // combined trial a slot before spending the budget on lower-ranked singles.
    let pairs = if let [a, b] = per_edit.as_slice() {
        a.iter()
            .take(2)
            .flat_map(|a| b.iter().take(2).filter_map(move |b| combine(a, b)))
            .collect::<Vec<_>>()
    } else {
        vec![]
    };
    let mut proposals = Vec::new();
    let depth = per_edit.iter().map(Vec::len).max().unwrap_or_default();
    for k in 0..depth {
        proposals.extend(per_edit.iter().filter_map(|v| v.get(k)));
        proposals.extend(pairs.get(k));
    }
    proposals.extend(pairs.iter().skip(depth));
    let found = proposals.len();
    let mut seen = BTreeSet::from([code.text.clone()]);
    let mut candidates = vec![];
    let mut changes = BTreeMap::new();
    let mut measured = BTreeMap::new();
    let limit = params.limit.unwrap_or(8).min(32);
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    for draft in proposals {
        if candidates.len() >= limit {
            break;
        }
        let text = draft.variant.apply(&code.text);
        if !seen.insert(text.clone()) {
            continue;
        }
        let suggested = draft
            .edits
            .iter()
            .map(|i| descriptions[*i].as_str())
            .collect::<Vec<_>>()
            .join(" + ");
        let name = format!("suggested {}: {}", candidates.len() + 1, draft.variant.what);
        let patches: Vec<_> = draft.variant.replacements.iter().map(|(from, to, new)| json!({
            "line": code.line(*from), "column": from - code.line_start(code.line(*from)) + 1,
            "before": code.src(*from, *to), "after": new,
        })).collect();
        let edit_values: Vec<_> = draft.edits.iter().map(|&i| &edits[i]).collect();
        changes.insert(name.clone(), json!({
            "edit": suggested, "edits": edit_values, "what": draft.variant.what, "line": patches[0]["line"],
            "before": patches.iter().map(|p| &p["before"]).collect::<Vec<_>>(),
            "after": patches.iter().map(|p| &p["after"]).collect::<Vec<_>>(), "patches": patches,
            "evidence": edit_values.iter().flat_map(|e| nodes(e)).map(|v| &origins[&v].data).collect::<Vec<_>>(),
        }));
        let files = BTreeMap::from([(file.clone(), Some(text.replace('\n', newline)))]);
        if let (Some(recipe), Some(_), Some(object)) = (&recipe, &compiled_control, &object) {
            ensure!(!(call.cancel)(), "cancelled");
            let evaluated = (|| -> Result<Value> {
                let result = trace_unit(
                    call,
                    &mut timing,
                    recipe,
                    &files,
                    None,
                    &trace_options,
                    timeout,
                )?;
                let trace = trace::parse(&result.trace)?;
                let a = allocation_for(&trace, link)?;
                let candidate_capture = Capture::read(&trace, link)?;
                let candidate_object = ObjectCode::read(&result.object, link)?;
                let edits: Vec<_> = edit_values.iter().map(|e| (*e).clone()).collect();
                Ok(json!({
                    "status": "compiled", "decision": observed_decisions(observed_round, &edits, observed, a, &class, &candidate_capture, &candidate_object)?,
                    "first_divergence": first_divergence(&capture, &candidate_capture),
                    "emission": object_difference(object, &candidate_object),
                    "verify": colouring::verify(a, &class)?,
                }))
            })();
            measured.insert(
                name.clone(),
                evaluated.unwrap_or_else(|e| json!({"status": "error", "error": format!("{e:#}")})),
            );
        }
        candidates.push(serde_json::to_value(Candidate {
            name,
            files,
            suggested: Some(suggested),
            ..Candidate::default()
        })?);
    }
    call.timing.add(&timing);
    let evaluation = recipe.map(|_| {
        let replay = if let Some(asm) = &input.target_asm {
            (|| -> Result<Value> {
                let theirs = mwcc_oracle_core::ppc::target_words(asm, link).context("target assembly does not contain the function")?;
                let ours = &object.as_ref().context("no captured object")?.words;
                let targets = target::derive(observed, ours, &theirs, &class, &BTreeMap::new())?.targets;
                let count = observed.before.rounds.iter().find(|r| r.class == round.class).map(|r| r.count);
                let problem = colouring::search::Problem::new(observed_round, &class, count, targets)?;
                let trial = problem.run(edits)?;
                Ok(json!({"exact": !problem.targets.is_empty() && trial.score() == Some(0),
                    "wrong": trial.wrong, "targets": problem.targets.len(), "colours": trial.replay.colour,
                    "spilled": trial.replay.spilled}))
            })().unwrap_or_else(|e| json!({"missing": format!("{e:#}")}))
        } else { json!({"missing": "no target assembly for exact replay verification"}) };
        Evaluation { control, replay, candidates: measured }
    });
    let vregs: Vec<_> = origins.into_values().map(|o| o.data).collect();
    let text = params.text.then(|| {
        let mut out = vec![format!(
            "== {}: {} source candidates ==",
            allocation.before.function,
            candidates.len()
        )];
        for value in &vregs {
            if let Some(expression) = value["source"]["expression"].as_str() {
                let offset = value["emission"]["offset"]
                    .as_u64()
                    .map(|o| format!(" at +0x{o:x}"))
                    .unwrap_or_default();
                out.push(format!(
                    "   %{}{offset}: {} = {expression} (line {}, generation {})",
                    value["vreg"],
                    value["source"]["name"].as_str().unwrap_or("?"),
                    value["source"]["declaration_line"],
                    value["value"]["generation"],
                ));
                if let Some(passes) = value["passes"].as_array() {
                    let path = passes
                        .iter()
                        .filter_map(|p| p["pass"].as_str())
                        .collect::<Vec<_>>()
                        .join(" -> ");
                    out.push(format!("      {path}"));
                }
            }
        }
        out.extend(skipped.iter().map(|s| format!("   skipped: {s}")));
        if let Some(e) = &evaluation {
            out.push(format!(
                "   unchanged control: {}",
                e.control["status"].as_str().unwrap_or("?")
            ));
            for (name, row) in &e.candidates {
                out.push(format!(
                    "   {name}: {}, first divergence {}, {} changed words",
                    row["decision"]["status"]
                        .as_str()
                        .unwrap_or_else(|| row["status"].as_str().unwrap_or("?")),
                    row["first_divergence"]["pass"]
                        .as_str()
                        .or_else(|| row["first_divergence"]["candidate_pass"].as_str())
                        .unwrap_or("unreported"),
                    row["emission"]["instruction_words_changed"]
                ));
            }
        }
        out
    });
    Ok(RealizeResult {
        function: allocation.before.function.clone(),
        class,
        file,
        vregs,
        candidates,
        changes,
        skipped,
        found,
        evaluation,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reused_register_on_the_same_source_line_does_not_merge_definitions() {
        let instruction = |pointer: &str, effect| {
            let mut raw = [0; 12];
            raw[1] = 4;
            raw[2] = effect;
            raw[4] = 40;
            Instruction {
                pointer: pointer.into(),
                opcode: 0,
                flags: 0,
                operands: vec![trace::Operand { raw }],
                line: Some(12),
            }
        };
        let block = |index: i32, successors: &[i32], instructions| Block {
            pointer: index.to_string(),
            index,
            weight: 1,
            successors: successors.iter().map(i32::to_string).collect(),
            instructions,
        };
        let blocks = [
            block(0, &[1, 2], vec![]),
            block(1, &[3], vec![instruction("10", 2), instruction("11", 1)]),
            block(2, &[3], vec![instruction("20", 2), instruction("21", 1)]),
            block(3, &[], vec![instruction("30", 1)]),
        ];
        let reached = |definition| {
            reaching_uses(&blocks, 4, 40, definition)
                .into_iter()
                .map(|site| site.instruction)
                .collect::<Vec<_>>()
        };
        assert_eq!(reached("10"), ["11"]);
        assert_eq!(reached("20"), ["21"]);
    }
}
