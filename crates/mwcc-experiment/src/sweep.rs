//! The what-if PCode edits (docs/oracle/inject.md) a plan's space gives, and those a sweep makes.
use mwcc_project::inject::{Edit, Instruction};
use serde::{Deserialize, Serialize};

/// A candidate's edits, as a plan gives them: one, or a list.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "Texts", untagged)]
pub enum OneOrMore {
    One(Edit),
    More(Vec<Edit>),
}

/// (read as texts first, so that what is not an edit is an error that says so)
#[derive(Deserialize)]
#[serde(untagged)]
enum Texts {
    One(String),
    More(Vec<String>),
}

impl TryFrom<Texts> for OneOrMore {
    type Error = anyhow::Error;

    fn try_from(texts: Texts) -> anyhow::Result<Self> {
        Ok(match texts {
            Texts::One(text) => Self::One(text.parse()?),
            Texts::More(texts) => Self::More(
                texts
                    .iter()
                    .map(|text| text.parse())
                    .collect::<anyhow::Result<_>>()?,
            ),
        })
    }
}

impl OneOrMore {
    pub fn edits(&self) -> Vec<Edit> {
        match self {
            Self::One(edit) => vec![*edit],
            Self::More(edits) => edits.clone(),
        }
    }
}

/// The GPRs a sweep does not copy: the stack pointer and the small data areas' bases, which no source copies.
const DEDICATED: [u32; 3] = [1, 2, 13];

/// The edits a sweep makes of the baseline's instructions.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Sweep {
    /// `copy N rR`: each instruction (not a branch or a call) reads each GPR it does not also write through a copy
    /// (but r1, r2 and r13).
    Copy,
    /// `dest N`: each instruction (not a call) whose first operand is a GPR it only writes, writing it through a copy.
    Dest,
}

/// The edits SWEEPS make of LIST, without repeats.
pub fn sweep(list: &[Instruction], sweeps: &[Sweep]) -> Vec<Edit> {
    let mut out: Vec<Edit> = vec![];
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
                            out.push(Edit::Copy {
                                instruction: instruction.index,
                                register: r.number,
                                before: None,
                            });
                        }
                    }
                }
                Sweep::Dest => {
                    if let Some(Some(first)) = instruction.operands.first()
                        && first.gpr
                        && first.write
                        && !first.read
                    {
                        out.push(Edit::Dest {
                            instruction: instruction.index,
                            before: None,
                        });
                    }
                }
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|&edit| seen.insert(edit));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use mwcc_project::inject::{join, parse_list};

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
    fn a_copy_sweep_copies_each_register_read_and_not_written() {
        let list = parse_list(LIST).unwrap();
        // (the load's base, the sum's one source once, not the increment's own register, the store's value and
        // base, the move's source; not the branch, the call, the FPR or the
        // stack pointer)
        assert_eq!(
            join(&sweep(&list, &[Sweep::Copy])),
            "copy 0 r3; copy 1 r33; copy 3 r34; copy 3 r4; copy 4 r35"
        );
    }

    #[test]
    fn a_dest_sweep_writes_through_each_register_only_written() {
        let list = parse_list(LIST).unwrap();
        // (not the increment, which reads its register, the store, the call, or the FPR's move)
        assert_eq!(
            join(&sweep(&list, &[Sweep::Dest])),
            "dest 0; dest 1; dest 4; dest 8"
        );
        let both = sweep(&list, &[Sweep::Dest, Sweep::Copy, Sweep::Dest]);
        assert_eq!(both.len(), 9);
        assert_eq!(both[0].to_string(), "dest 0");
    }
}
