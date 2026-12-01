//! What-if PCode edits as candidates (docs/oracle/inject.md): the instructions an edit `list` prints, the edits a
//! sweep makes of them, and what a compile's console says of the edits it was given.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

/// The stages an edit may name.
pub const STAGES: [&str; 3] = ["raw", "presched", "precolor"];

/// The GPRs a sweep does not copy: the stack pointer and the small data areas' bases, which no source copies.
const DEDICATED: [u32; 3] = [1, 2, 13];

/// The edits a sweep makes of the baseline's instructions.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sweep {
    /// `copy N rR`: each instruction (not a branch or a call) reads each GPR it does not also write through a copy
    /// (but r1, r2 and r13).
    Copy,
    /// `dest N`: each instruction (not a call) whose first operand is a GPR it only writes, writing it through a copy.
    Dest,
}

/// An operand that is a GPR or an FPR, as `list` prints it: `r33RW`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Register {
    pub gpr: bool,
    pub number: u32,
    pub read: bool,
    pub write: bool,
}

/// One instruction `list` printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instruction {
    pub index: usize,
    pub block: usize,
    pub op: String,
    /// Each operand: its register, or none for an immediate, a memory operand and the others.
    pub operands: Vec<Option<Register>>,
}

impl Instruction {
    /// Whether it is a branch or a call (every such opcode's name starts with `B`).
    fn branches(&self) -> bool {
        self.op.starts_with('B')
    }
}

fn register(text: &str) -> Option<Register> {
    let (gpr, rest) = match text.as_bytes().first()? {
        b'r' => (true, &text[1..]),
        b'f' => (false, &text[1..]),
        _ => return None,
    };
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let (number, effects) = rest.split_at(digits);
    if number.is_empty() || !effects.chars().all(|c| c == 'R' || c == 'W') {
        return None;
    }
    Some(Register {
        gpr,
        number: number.parse().ok()?,
        read: effects.contains('R'),
        write: effects.contains('W'),
    })
}

/// The instruction a line `inject.i INDEX block=B op=OP args=A,B flags=F` prints, if it is one.
fn instruction(line: &str) -> Option<Result<Instruction>> {
    let rest = line.trim_end().strip_prefix("inject.i ")?;
    Some((|| {
        let (index, rest) = rest
            .split_once(" block=")
            .ok_or_else(|| anyhow::anyhow!("{line}"))?;
        let (block, rest) = rest
            .split_once(" op=")
            .ok_or_else(|| anyhow::anyhow!("{line}"))?;
        let (op, rest) = rest
            .split_once(" args=")
            .ok_or_else(|| anyhow::anyhow!("{line}"))?;
        let (args, _flags) = rest
            .rsplit_once(" flags=")
            .ok_or_else(|| anyhow::anyhow!("{line}"))?;
        Ok(Instruction {
            index: index.parse()?,
            block: block.parse()?,
            op: op.to_owned(),
            operands: if args.is_empty() {
                vec![]
            } else {
                args.split(',').map(register).collect()
            },
        })
    })())
}

/// The first `inject.error` line of CONSOLE, if it has one.
pub fn error(console: &str) -> Option<&str> {
    console
        .lines()
        .map(str::trim_end)
        .find(|l| l.starts_with("inject.error"))
}

/// The instructions a compile's CONSOLE lists (`FUNCTION STAGE list`), in index order. An `inject.error` line, a
/// listing that is not one, and no instruction at all are errors.
pub fn parse_list(console: &str) -> Result<Vec<Instruction>> {
    if let Some(line) = error(console) {
        bail!("{line}");
    }
    let mut list: Vec<Instruction> = vec![];
    for line in console.lines() {
        if let Some(found) = instruction(line) {
            let found = found.map_err(|e| anyhow::anyhow!("not an instruction line: {e}"))?;
            ensure!(
                found.index == list.len(),
                "the listing skips instruction {}",
                list.len()
            );
            list.push(found);
        }
    }
    ensure!(
        !list.is_empty(),
        "the listing is empty: the module has no what-if edits, or the function was not compiled"
    );
    Ok(list)
}

/// The edits SWEEPS make of LIST, one string each, without repeats.
pub fn sweep(list: &[Instruction], sweeps: &[Sweep]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for kind in sweeps {
        for instruction in list.iter().filter(|i| !i.branches()) {
            match kind {
                Sweep::Copy => {
                    let mut seen: Vec<u32> = vec![];
                    for r in instruction.operands.iter().flatten() {
                        // (a register it also writes is read through a copy at no other place)
                        let written = instruction
                            .operands
                            .iter()
                            .flatten()
                            .any(|w| w.gpr && w.number == r.number && w.write);
                        if r.gpr
                            && r.read
                            && !written
                            && !DEDICATED.contains(&r.number)
                            && !seen.contains(&r.number)
                        {
                            seen.push(r.number);
                            out.push(format!("copy {} r{}", instruction.index, r.number));
                        }
                    }
                }
                Sweep::Dest => {
                    if let Some(Some(first)) = instruction.operands.first()
                        && first.gpr
                        && first.write
                        && !first.read
                    {
                        out.push(format!("dest {}", instruction.index));
                    }
                }
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|edit| seen.insert(edit.clone()));
    out
}

/// How many edits SPEC (a whole value of `MWCC_ORACLE_INJECT`: `FUNCTION STAGE EDIT; EDIT...`) gives, and an error
/// if it is not one.
pub fn edit_count(spec: &str) -> Result<usize> {
    let mut words = spec.split_whitespace();
    let (Some(function), Some(stage)) = (words.next(), words.next()) else {
        bail!("an edit is `FUNCTION STAGE EDIT`, not {spec:?}");
    };
    check_stage(stage)?;
    let edits = spec
        .trim_start()
        .strip_prefix(function)
        .and_then(|rest| rest.trim_start().strip_prefix(stage))
        .unwrap_or("");
    Ok(edits.split(';').filter(|e| !e.trim().is_empty()).count())
}

/// STAGE is one of [`STAGES`].
pub fn check_stage(stage: &str) -> Result<()> {
    ensure!(
        STAGES.contains(&stage),
        "{stage:?} is not a stage: raw, presched or precolor"
    );
    Ok(())
}

/// What a compile's CONSOLE says of EXPECTED edits it was given: the reason it did not apply them, if it did not.
pub fn verdict(console: &str, expected: usize) -> Option<String> {
    if let Some(line) = error(console) {
        return Some(line.to_owned());
    }
    let applied = console
        .lines()
        .filter(|l| l.starts_with("inject.applied "))
        .count();
    if applied == 0 {
        return Some(
            "the module has no what-if edits, or the function was not compiled".to_owned(),
        );
    }
    (applied < expected).then(|| format!("{applied} of {expected} edits were applied"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "\
inject.i 0 block=0 op=LWZ args=r33W,#4,r3R flags=0
inject.i 1 block=0 op=ADD args=r34W,r33R,r33R flags=0
inject.i 2 block=0 op=ADDI args=r35RW,r35R,#1 flags=0
inject.i 3 block=0 op=STW args=r34R,h+8,r4R flags=20
inject.i 4 block=0 op=MR args=r5W,r35R flags=0
inject.i 5 block=1 op=BL args=g,r3R flags=1
inject.i 6 block=1 op=BLR args= flags=0
inject.i 7 block=1 op=FMR args=f1W,f2R flags=0
inject.i 8 block=1 op=ADDI args=r36W,r1R,#8 flags=0
";

    #[test]
    fn a_listing_gives_its_instructions() {
        let list = parse_list(LIST).unwrap();
        assert_eq!(list.len(), 9);
        assert_eq!(list[1].op, "ADD");
        assert_eq!(list[5].block, 1);
        assert_eq!(
            list[0].operands,
            [
                Some(Register {
                    gpr: true,
                    number: 33,
                    read: false,
                    write: true
                }),
                None,
                Some(Register {
                    gpr: true,
                    number: 3,
                    read: true,
                    write: false
                })
            ]
        );
        assert!(list[6].operands.is_empty());
        assert!(!list[7].operands[0].unwrap().gpr);
    }

    #[test]
    fn a_listing_that_is_not_one_is_an_error() {
        let wrong = parse_list("inject.error the function did not reach the stage: f raw list\n");
        assert!(
            wrong
                .unwrap_err()
                .to_string()
                .starts_with("inject.error the function")
        );
        let empty = parse_list("compiling\n").unwrap_err().to_string();
        assert!(empty.contains("no what-if edits"), "{empty}");
        let skipped = parse_list("inject.i 1 block=0 op=MR args= flags=0\n");
        assert!(skipped.is_err());
        assert!(parse_list("inject.i x block=0 op=MR args= flags=0\n").is_err());
    }

    #[test]
    fn a_copy_sweep_copies_each_register_read_and_not_written() {
        let list = parse_list(LIST).unwrap();
        // (the load's base, the sum's one source once, not the increment's own register, the store's value and
        // base, the move's source; not the branch, the call, the FPR or the
        // stack pointer)
        assert_eq!(
            sweep(&list, &[Sweep::Copy]),
            [
                "copy 0 r3",
                "copy 1 r33",
                "copy 3 r34",
                "copy 3 r4",
                "copy 4 r35"
            ]
        );
    }

    #[test]
    fn a_dest_sweep_writes_through_each_register_only_written() {
        let list = parse_list(LIST).unwrap();
        // (not the increment, which reads its register, the store, the call, or the FPR's move)
        assert_eq!(
            sweep(&list, &[Sweep::Dest]),
            ["dest 0", "dest 1", "dest 4", "dest 8"]
        );
        let both = sweep(&list, &[Sweep::Dest, Sweep::Copy, Sweep::Dest]);
        assert_eq!(both.len(), 9);
        assert_eq!(both[0], "dest 0");
    }

    #[test]
    fn edits_are_counted_and_checked() {
        assert_eq!(edit_count("f raw copy 1 r3").unwrap(), 1);
        assert_eq!(edit_count("f raw copy 1 r3; move 4 before 2 ;").unwrap(), 2);
        assert_eq!(edit_count("f raw ;").unwrap(), 0);
        assert!(edit_count("f").is_err());
        assert!(edit_count("f raww list").is_err());
    }

    #[test]
    fn a_console_says_whether_its_edits_applied() {
        let applied = "x\ninject.applied f raw: copy 1 r3\ninject.applied f raw: list\n";
        assert_eq!(verdict(applied, 2), None);
        // (a function generated more than once applies them more than once)
        assert_eq!(verdict(&format!("{applied}{applied}"), 2), None);
        assert_eq!(
            verdict("inject.applied f raw: list\n", 2).as_deref(),
            Some("1 of 2 edits were applied")
        );
        assert!(verdict("done\n", 1).unwrap().contains("no what-if edits"));
        let errored =
            "inject.applied f raw: list\ninject.error no such instruction (instruction 9)\r\n";
        assert_eq!(
            verdict(errored, 1).as_deref(),
            Some("inject.error no such instruction (instruction 9)")
        );
    }
}
