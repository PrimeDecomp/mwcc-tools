//! What-if PCode edits (docs/oracle/inject.md), compiling with this checkout's GC modules (each skipped when it is not
//! built).
use mwcc_wasm::Run;
use std::{fs, path::PathBuf, time::Duration};

const SOURCE: &str = "int g(int, int);\n\
int h[8];\n\
int f(int a, int b) {\n\
    int i;\n\
    for (i = 0; i < a; i++) {\n\
        h[i] = g(b, i) + h[b];\n\
    }\n\
    return g(a, b);\n\
}\n\
float k(float);\n\
float m(float x, float y) { return k(x) + y; }\n\
int p(int* a, int b) { a[0] = b + 1; a[1] = b + 2; return b; }\n";

struct Compiler {
    version: &'static str,
    loaded: std::sync::Arc<mwcc_wasm::Loaded>,
    work: tempfile::TempDir,
}

impl Compiler {
    /// Each GC version's module that is built.
    fn all() -> Vec<Self> {
        ["GC_2_7", "GC_2_6", "GC_1_3_2"]
            .into_iter()
            .filter_map(|version| {
                let module = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join(format!("../../build/{version}/wasm/mwcc.wasm"));
                if !module.is_file() {
                    eprintln!("(skipped: the {version} module is not built)");
                    return None;
                }
                let work = tempfile::tempdir().unwrap();
                fs::write(work.path().join("a.c"), SOURCE).unwrap();
                Some(Self {
                    version,
                    loaded: mwcc_wasm::load(&module).unwrap(),
                    work,
                })
            })
            .collect()
    }

    /// The output and the object with EDIT (MWCC_ORACLE_INJECT).
    fn compile(&self, edit: Option<&str>) -> (String, Vec<u8>) {
        let args: Vec<String> = [
            "-nodefaults",
            "-proc",
            "gekko",
            "-fp",
            "hard",
            "-O4,p",
            "-c",
            "a.c",
            "-o",
            "a.o",
        ]
        .map(String::from)
        .into();
        let environment: Vec<(String, String)> = edit
            .map(|e| ("MWCC_ORACLE_INJECT".into(), e.into()))
            .into_iter()
            .collect();
        let program = self.work.path().join("mwcceppc.exe").display().to_string();
        let object = self.work.path().join("a.o");
        let _ = fs::remove_file(&object);
        let request = Run {
            args: &args,
            directory: self.work.path(),
            environment: &environment,
            program: &program,
            version_info: &self.loaded.version_info,
            timeout: Some(Duration::from_secs(60)),
            cancel: None,
            trace: false,
            overlay: None,
            transcode_sjis: false,
            record_reads: false,
            command_line: None,
            shared_files: None,
        };
        let outcome = self.loaded.run(&request, &|| false).unwrap();
        let output = String::from_utf8_lossy(&outcome.stdout).into_owned();
        assert_eq!(outcome.exit_code, 0, "{}: {edit:?}: {output}", self.version);
        (output, fs::read(object).unwrap())
    }

    /// The instructions `list` prints of FUNCTION at STAGE: their opcodes and operands.
    fn list(&self, function: &str, stage: &str) -> Vec<(String, String)> {
        let (output, _) = self.compile(Some(&format!("{function} {stage} list")));
        output
            .lines()
            .filter_map(|l| l.strip_prefix("inject.i "))
            .enumerate()
            .map(|(i, line)| {
                assert!(line.starts_with(&format!("{i} ")), "{line}");
                let field = |name: &str| {
                    line.split_whitespace()
                        .find_map(|f| f.strip_prefix(name))
                        .unwrap()
                        .to_owned()
                };
                (field("op="), field("args="))
            })
            .collect()
    }

    /// EDIT applies: the object.
    fn applies(&self, edit: &str) -> Vec<u8> {
        let (output, object) = self.compile(Some(edit));
        assert!(
            output.contains("inject.applied ") && !output.contains("inject.error"),
            "{}: {edit}: {output}",
            self.version
        );
        object
    }

    /// EDIT is an error, and changes nothing.
    fn refuses(&self, edit: &str, reason: &str) {
        let (_, baseline) = self.compile(None);
        let (output, object) = self.compile(Some(edit));
        assert!(
            output.contains("inject.error ")
                && output.contains(reason)
                && !output.contains("inject.applied"),
            "{}: {edit}: expected {reason:?}: {output}",
            self.version
        );
        assert!(
            object == baseline,
            "{}: {edit} changed the object",
            self.version
        );
    }
}

/// The index of the Nth (from 0) instruction OP.
fn find(list: &[(String, String)], op: &str, n: usize) -> usize {
    list.iter()
        .enumerate()
        .filter(|(_, i)| i.0 == op)
        .nth(n)
        .unwrap_or_else(|| panic!("no {op} {n}: {list:?}"))
        .0
}

/// The register OPERAND (from 0) of an instruction names, without its letter and effects.
fn register(instruction: &(String, String), operand: usize) -> u32 {
    let text = instruction.1.split(',').nth(operand).unwrap();
    text.trim_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .unwrap()
}

#[test]
fn listing_changes_nothing_at_any_stage() {
    for compiler in Compiler::all() {
        let (_, baseline) = compiler.compile(None);
        for stage in ["raw", "presched", "precolor"] {
            let (output, object) = compiler.compile(Some(&format!("f {stage} list")));
            assert!(output.contains("inject.i 0 "), "{output}");
            assert!(
                object == baseline,
                "{}: list changed the object at {stage}",
                compiler.version
            );
        }
    }
}

#[test]
fn each_edit_applies() {
    for compiler in Compiler::all() {
        let (_, baseline) = compiler.compile(None);
        // (the store of the sum, and the sum: the allocator may coalesce a copy again)
        let list = compiler.list("f", "precolor");
        let store = find(&list, "STW", 0);
        let sum = (0..store).rev().find(|&i| list[i].0 == "ADD").unwrap();
        compiler.applies(&format!(
            "f precolor copy {store} r{}",
            register(&list[store], 0)
        ));
        compiler.applies(&format!("f precolor dest {sum}; list ;"));
        // (a call that takes another register has its value computed: another object)
        let call = find(&list, "BL", 0);
        let value = register(&list[store], 1);
        let edit = format!("f precolor pass {call} r5 {value}");
        assert!(compiler.applies(&edit) != baseline, "{edit}");
        let list = compiler.list("m", "precolor");
        let call = find(&list, "BL", 0);
        let edit = format!("m precolor pass {call} f3 {}", register(&list[0], 0));
        assert!(compiler.applies(&edit) != baseline, "{edit}");
        compiler.applies(&format!("m precolor pass {call} f4 -1"));
        // (several edits, numbered before any)
        let list = compiler.list("p", "raw");
        let edit = format!(
            "p raw dest {}; copy {} r{}",
            find(&list, "ADDI", 0),
            find(&list, "STW", 1),
            register(&list[find(&list, "STW", 1)], 1)
        );
        compiler.applies(&edit);
    }
}

#[test]
fn an_instruction_moves_only_past_those_it_does_not_depend_on() {
    for compiler in Compiler::all() {
        let list = compiler.list("p", "raw");
        let first = find(&list, "ADDI", 0);
        let stores = (find(&list, "STW", 0), find(&list, "STW", 1));
        let second = find(&list, "ADDI", 1);
        // (the second sum does not depend on the first store, the stores may alias, and a store needs its sum)
        let (output, _) =
            compiler.compile(Some(&format!("p raw move {second} before {}", stores.0)));
        assert!(
            output.contains("inject.applied p raw: move"),
            "{}: {output}",
            compiler.version
        );
        compiler.refuses(
            &format!("p raw move {} before {first}", stores.0),
            "depends on",
        );
        compiler.refuses(
            &format!("p raw move {} before {}", stores.1, stores.0),
            "depends on",
        );
        compiler.refuses(
            &format!("p raw move {first} before {first}"),
            "there already",
        );
        compiler.refuses(
            &format!("p raw move {first} before {}", first + 1),
            "there already",
        );
        // (a branch stays where it is, and an instruction in its block)
        let list = compiler.list("f", "raw");
        let branch = find(&list, "B", 0);
        compiler.refuses(
            &format!("f raw move {branch} before {}", branch - 1),
            "branch or call",
        );
        compiler.refuses(&format!("f raw move 0 before {branch}"), "leave its block");
    }
}

#[test]
fn a_copy_is_where_its_value_is() {
    for compiler in Compiler::all() {
        let list = compiler.list("p", "raw");
        let (sum, store) = (find(&list, "ADDI", 0), find(&list, "STW", 0));
        let (value, base) = (register(&list[store], 0), register(&list[store], 1));
        // (after the instruction, before what writes the register, not of a register it reads)
        compiler.refuses(
            &format!(
                "p raw copy {sum} r{} before {store}",
                register(&list[sum], 1)
            ),
            "would not be before it",
        );
        compiler.refuses(
            &format!("p raw copy {store} r{value} before {sum}"),
            "is written between",
        );
        compiler.refuses(&format!("p raw copy {sum} r{base}"), "does not read");
        compiler.refuses("p raw copy 5000 r3", "no such instruction");
        compiler.refuses(
            &format!("p raw dest {sum} before {}", sum.saturating_sub(1)),
            "would not be after it",
        );
        compiler.refuses(
            &format!("p raw dest {sum} before {}", store + 1),
            "is used between",
        );
        compiler.refuses(&format!("p raw dest {store}"), "does not write a GPR");
    }
}

#[test]
fn a_call_passes_argument_registers_it_does_not_take() {
    for compiler in Compiler::all() {
        let list = compiler.list("f", "raw");
        let call = find(&list, "BL", 0);
        compiler.refuses(
            &format!("f raw pass {call} r3 33"),
            "takes the register already",
        );
        compiler.refuses(
            &format!("f raw pass {call} r11 33"),
            "not an argument register",
        );
        compiler.refuses(
            &format!("f raw pass {call} f9 33"),
            "not an argument register",
        );
        compiler.refuses(&format!("f raw pass {call} r5 9999"), "no such register");
        compiler.refuses(&format!("f raw pass {call} r5 -2"), "no such register");
        compiler.refuses("f raw pass 0 r5 -1", "not a call");
    }
}

#[test]
fn what_is_not_an_edit_is_an_error() {
    for compiler in Compiler::all() {
        for edit in [
            "copy 1 r33 befor 0",
            "copy 1 r33 before",
            "copy 1 r33 before -1",
            "copy 1 33",
            "dest 1 before x",
            "dest 1 2",
            "dest",
            "move 1",
            "pass 14 x5 33",
            "pass 14 r5",
            "pass 14 r5 33 34",
            "pass",
            "lists",
        ] {
            compiler.refuses(&format!("f raw {edit}"), "not an edit: ");
        }
        // (a long one is not cut short)
        compiler.refuses(
            &format!("f raw dest 1{}x", " ".repeat(300)),
            "not an edit: ",
        );
        compiler.refuses("f raww list", "not a stage: raww");
        compiler.refuses("f", "not a stage");
        compiler.refuses("nothing raw list", "did not reach");
    }
}
