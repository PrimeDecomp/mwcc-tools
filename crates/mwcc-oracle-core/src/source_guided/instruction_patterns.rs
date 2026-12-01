//! Local checks on the emitted instructions and their PowerPC ELF relocations.
use super::objective::{combine, false_result};
use crate::{
    bytes::{u16be, u32be},
    colouring::target::{field_shift, register_fields},
    elf::{Elf, Relocation},
    evidence::{Evaluation, EvidenceGap},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    /// Function-relative byte offset. Omit to search the whole function.
    pub offset: Option<u32>,
    /// Minimum number of confirmed matches. Omit to require one unique match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_least: Option<usize>,
    pub instructions: Vec<Instruction>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instruction {
    pub word: u32,
    #[serde(default = "full_mask")]
    pub mask: u32,
    /// Named bindings of decoded PowerPC fields D, A, B and C.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub registers: BTreeMap<String, String>,
    pub relocation: Option<ExpectedRelocation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedRelocation {
    pub kind: u8,
    pub data_word: Option<u32>,
}

fn full_mask() -> u32 {
    u32::MAX
}

pub(super) fn validate(checks: &BTreeMap<String, Vec<Window>>) -> Result<()> {
    ensure!(!checks.is_empty(), "instruction checks are empty");
    for (name, windows) in checks {
        ensure!(
            !name.trim().is_empty() && !windows.is_empty(),
            "an instruction check needs a name and at least one window"
        );
        for window in windows {
            ensure!(window.at_least != Some(0), "at_least must be positive");
            ensure!(
                window.offset.is_none_or(|offset| offset.is_multiple_of(4))
                    && window.instructions.iter().any(|row| row.mask != 0),
                "an instruction window needs an aligned offset and at least one masked word"
            );
            for row in &window.instructions {
                ensure!(row.word & !row.mask == 0, "word has bits outside its mask");
                for (field, register) in &row.registers {
                    ensure!(
                        matches!(field.as_str(), "D" | "A" | "B" | "C") && !register.is_empty(),
                        "invalid register field"
                    );
                    let bits = 31 << field_shift(field.as_bytes()[0] as char);
                    ensure!(bits & row.mask == 0, "register field overlaps the mask");
                }
            }
        }
    }
    Ok(())
}

struct Function<'a> {
    bytes: &'a [u8],
    relocations: BTreeMap<u32, Vec<Relocation>>,
}

impl<'a> Function<'a> {
    fn new(elf: &Elf<'a>, link: &str) -> Result<Self> {
        let symbols = elf.symbols()?;
        let mut functions = symbols.iter().filter(|s| s.kind == 2 && s.name == link);
        let symbol = functions.next().context("missing function symbol")?;
        ensure!(functions.next().is_none(), "ambiguous function symbol");
        let bytes = elf.function_bytes(symbol)?;
        ensure!(
            !bytes.is_empty() && bytes.len().is_multiple_of(4) && symbol.value.is_multiple_of(4),
            "missing or unaligned PowerPC function"
        );
        ensure!(
            !elf.sections
                .iter()
                .any(|s| s.kind == 9 && s.info == symbol.section),
            "SHT_REL instruction relocations are unsupported"
        );
        let mut relocations = BTreeMap::<_, Vec<_>>::new();
        for relocation in elf
            .relocations()?
            .into_iter()
            .filter(|r| r.section == symbol.section)
        {
            if let Some(offset) = relocation.offset.checked_sub(symbol.value)
                && offset < symbol.size
            {
                relocations.entry(offset & !3).or_default().push(relocation);
            }
        }
        Ok(Self { bytes, relocations })
    }
}

fn data_word(elf: &Elf<'_>, relocation: &Relocation) -> Option<u32> {
    let section_index = relocation.symbol.section;
    let section = elf.sections.get(section_index)?;
    if section.kind != 1 || section.flags & 4 != 0 {
        return None;
    }
    let offset = relocation
        .symbol
        .value
        .checked_add_signed(relocation.addend)?;
    // A data word with its own relocation does not have known final bits.
    if elf
        .sections
        .iter()
        .any(|s| matches!(s.kind, 4 | 9) && s.info == section_index && !s.data.is_empty())
    {
        return None;
    }
    u32be(section.data, offset as usize).ok()
}

#[derive(Debug, Serialize)]
pub(super) struct Check {
    pub evaluation: Evaluation,
    windows: Vec<WindowObservation>,
}

#[derive(Debug, Serialize)]
struct WindowObservation {
    evaluation: Evaluation,
    matching_offsets: Vec<u32>,
    unresolved_offsets: Vec<u32>,
}

fn match_at(elf: &Elf<'_>, function: &Function<'_>, window: &Window, start: u32) -> Option<bool> {
    let mut bindings = BTreeMap::new();
    let mut unresolved = false;
    for (index, row) in window.instructions.iter().enumerate() {
        let offset = start + (index * 4) as u32;
        let word = u32be(function.bytes, offset as usize).ok()?;
        if word & row.mask != row.word {
            return Some(false);
        }
        if !row.registers.is_empty() {
            if let Some(fields) = register_fields(word) {
                for (field, name) in &row.registers {
                    let Some(&(class, _, register, _)) =
                        fields.iter().find(|f| f.1 == field.as_bytes()[0] as char)
                    else {
                        return Some(false);
                    };
                    let binding = (class, register);
                    if let Some(previous) = bindings.get(name) {
                        if *previous != binding {
                            return Some(false);
                        }
                    } else {
                        if bindings.values().any(|&value| value == binding) {
                            return Some(false);
                        }
                        bindings.insert(name, binding);
                    }
                }
            } else {
                unresolved = true;
            }
        }
        let relocations = function
            .relocations
            .get(&offset)
            .map_or(&[][..], Vec::as_slice);
        if let Some(expected) = &row.relocation {
            let [relocation] = relocations else {
                return Some(false);
            };
            if relocation.kind != expected.kind {
                return Some(false);
            }
            if let Some(expected_word) = expected.data_word {
                match data_word(elf, relocation) {
                    Some(word) if word == expected_word => {}
                    Some(_) => return Some(false),
                    None => unresolved = true,
                }
            }
        } else if (row.mask != 0 || !row.registers.is_empty()) && !relocations.is_empty() {
            return Some(false);
        }
    }
    (!unresolved).then_some(true)
}

fn observe_window(elf: &Elf<'_>, function: &Function<'_>, window: &Window) -> WindowObservation {
    let mut matching_offsets = Vec::new();
    let mut unresolved_offsets = Vec::new();
    let width = window.instructions.len().saturating_mul(4);
    if let Some(last) = function.bytes.len().checked_sub(width) {
        let offsets = (0..=last as u32)
            .step_by(4)
            .filter(|at| window.offset.is_none_or(|want| *at == want));
        for offset in offsets {
            match match_at(elf, function, window, offset) {
                Some(true) => matching_offsets.push(offset),
                Some(false) => {}
                None => unresolved_offsets.push(offset),
            }
        }
    }
    let evaluation = match (
        window.at_least,
        matching_offsets.len(),
        unresolved_offsets.len(),
    ) {
        (Some(minimum), matched, _) if matched >= minimum => Evaluation::satisfied(),
        (Some(minimum), matched, unresolved) if matched + unresolved < minimum => false_result(
            &format!("instruction window requires at least {minimum} matches"),
        ),
        (None, 0, 0) => false_result("instruction window did not match"),
        (None, 1, 0) => Evaluation::satisfied(),
        (None, 2.., _) => Evaluation::indeterminate(
            EvidenceGap::AmbiguousCorrespondence,
            "instruction window has multiple matches",
        ),
        _ => Evaluation::indeterminate(
            EvidenceGap::CompilerStateCoverage,
            "a possible instruction window has unresolved operand or relocation evidence",
        ),
    };
    WindowObservation {
        evaluation,
        matching_offsets,
        unresolved_offsets,
    }
}

pub(super) fn observe(
    object: &[u8],
    link: &str,
    checks: &BTreeMap<String, Vec<Window>>,
) -> BTreeMap<String, Check> {
    let object = (|| {
        let elf = Elf::parse(object)?;
        ensure!(
            u16be(object, 16)? == 1,
            "expected a relocatable PowerPC object"
        );
        let function = Function::new(&elf, link)?;
        Ok::<_, anyhow::Error>((elf, function))
    })();
    checks
        .iter()
        .map(|(name, patterns)| {
            let check = match &object {
                Ok((elf, function)) => {
                    let windows: Vec<_> = patterns
                        .iter()
                        .map(|window| observe_window(elf, function, window))
                        .collect();
                    let evaluation = combine(windows.iter().map(|w| w.evaluation.clone()));
                    Check {
                        evaluation,
                        windows,
                    }
                }
                Err(error) => Check {
                    evaluation: Evaluation::indeterminate(
                        EvidenceGap::CompilationCoverage,
                        format!("{error:#}"),
                    ),
                    windows: Vec::new(),
                },
            };
            (name.clone(), check)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{elf::Section, evidence::EvaluationState};

    fn clamp_window() -> Window {
        serde_json::from_value(serde_json::json!({
            "instructions": [
                {"word": 0x4080000c_u32},
                {"word": 0x38000000_u32, "mask": 0xfc1fffff_u32, "registers": {"D": "address"},
                 "relocation": {"kind": 109, "data_word": 0x42f00000_u32}},
                {"word": 0x48000008_u32},
                {"word": 0x38010018_u32, "mask": 0xfc1fffff_u32, "registers": {"D": "address"}},
                {"word": 0xc0000000_u32, "mask": 0xfc00ffff_u32, "registers": {"A": "address"}}
            ]
        }))
        .unwrap()
    }

    fn check(
        window: &Window,
        words: &[u32],
        data: &[u8],
        relocation_offsets: &[u32],
    ) -> WindowObservation {
        let bytes: Vec<_> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let elf = Elf {
            sections: vec![Section {
                name: ".sdata".into(),
                kind: 1,
                data,
                size: data.len() as u32,
                link: 0,
                info: 0,
                alignment: 4,
                flags: 2,
                entry_size: 0,
            }],
        };
        let relocations = relocation_offsets
            .iter()
            .map(|&offset| {
                (
                    offset,
                    vec![Relocation {
                        section: 1,
                        offset,
                        kind: 109,
                        symbol: crate::elf::Symbol {
                            name: "generated_literal".into(),
                            section: 0,
                            value: 0,
                            size: 4,
                            kind: 1,
                            binding: 0,
                        },
                        addend: 0,
                    }],
                )
            })
            .collect();
        observe_window(
            &elf,
            &Function {
                bytes: &bytes,
                relocations,
            },
            window,
        )
    }

    #[test]
    fn clamp_window_binds_both_paths_to_the_load_and_retains_branch_displacements() {
        let window = clamp_window();
        let literal = 0x42f00000_u32.to_be_bytes();
        for r in [4, 17] {
            let words = [
                0x4080000c,
                0x38000000 | r << 21,
                0x48000008,
                0x38010018 | r << 21,
                0xc0000000 | r << 16,
            ];
            let matched = check(&window, &words, &literal, &[4]);
            assert_eq!(matched.evaluation.state, EvaluationState::Satisfied);
            assert_eq!(matched.matching_offsets, [0]);

            for (index, replacement) in [
                (0, 0x40800008),           // wrong branch target
                (3, 0x38010018 | 3 << 21), // different address destination
                (4, 0xc0000000 | 3 << 16), // wrong load base
            ] {
                let mut changed = words;
                changed[index] = replacement;
                assert_eq!(
                    check(&window, &changed, &literal, &[4]).evaluation.state,
                    EvaluationState::Unsatisfied
                );
            }
            assert_eq!(
                check(&window, &words, &literal, &[8]).evaluation.state,
                EvaluationState::Unsatisfied
            );
            assert_eq!(
                check(&window, &words, &[0; 4], &[4]).evaluation.state,
                EvaluationState::Unsatisfied
            );
            assert_eq!(
                check(&window, &words, &[], &[4]).evaluation.state,
                EvaluationState::Indeterminate
            );
        }
        let hoisted = [0x38a10018, 0x40800008, 0x38a00000, 0xc0050000];
        assert_eq!(
            check(&window, &hoisted, &literal, &[8]).evaluation.state,
            EvaluationState::Unsatisfied
        );
        let no_base = [0x4080000c, 0x38000000, 0x48000008, 0x38010018, 0xc0000000];
        assert_eq!(
            check(&window, &no_base, &literal, &[4]).evaluation.state,
            EvaluationState::Unsatisfied
        );
    }

    #[test]
    fn minimum_occurrences_handle_repeated_and_unresolved_matches() {
        let words = [0x4080000c, 0x38800000, 0x48000008, 0x38810018, 0xc0040000].repeat(2);
        let literal = 0x42f00000_u32.to_be_bytes();
        let mut window = clamp_window();
        let repeated = check(&window, &words, &literal, &[4, 24]);
        assert_eq!(repeated.evaluation.state, EvaluationState::Indeterminate);

        window.at_least = Some(2);
        let repeated = check(&window, &words, &literal, &[4, 24]);
        assert_eq!(repeated.evaluation.state, EvaluationState::Satisfied);
        assert_eq!(repeated.matching_offsets, [0, 20]);
        assert_eq!(
            check(&window, &words, &literal, &[4]).evaluation.state,
            EvaluationState::Unsatisfied
        );
        let unresolved = check(&window, &words, &[], &[4, 24]);
        assert_eq!(unresolved.evaluation.state, EvaluationState::Indeterminate);
        assert_eq!(unresolved.unresolved_offsets, [0, 20]);
        assert_eq!(
            check(&window, &words, &[], &[4]).evaluation.state,
            EvaluationState::Unsatisfied
        );

        window.at_least = Some(0);
        assert!(validate(&BTreeMap::from([("repeat".into(), vec![window])])).is_err());
    }
}
