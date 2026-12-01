//! What-if PCode edits (docs/oracle/inject.md) of a compile: the edits, the variable that gives them to the compiler's
//! module, and what the module's console says of them.
use anyhow::{Context as _, Error, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

/// The variable the module reads the edits from. Only a compile that is given edits sets it: one of the caller's
/// environment is never passed on.
pub const ENV: &str = "MWCC_ORACLE_INJECT";

/// Where in the compiler a function's PCode is edited.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Before the global optimizer.
    Raw,
    /// Before the first scheduling.
    Presched,
    /// Before the register allocation.
    Precolor,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Raw => "raw",
            Self::Presched => "presched",
            Self::Precolor => "precolor",
        })
    }
}

impl FromStr for Stage {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        Ok(match text {
            "raw" => Self::Raw,
            "presched" => Self::Presched,
            "precolor" => Self::Precolor,
            _ => bail!("{text:?} is not a stage: raw, presched or precolor"),
        })
    }
}

/// One edit. Instructions are numbered as `list` prints them, before any edit. Written as the module reads it
/// (`copy 12 r33`), also in JSON.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(try_from = "String", into = "String")]
pub enum Edit {
    /// Prints the instructions.
    List,
    /// The instruction reads the GPR through a copy, made just before it, or before another.
    Copy {
        instruction: u32,
        register: u32,
        before: Option<u32>,
    },
    /// The instruction writes its GPR through a copy, made just after it, or before another.
    Dest {
        instruction: u32,
        before: Option<u32>,
    },
    /// The instruction moves before another.
    Move { instruction: u32, before: u32 },
    /// The call also takes an argument register, copied from another register, or as it is.
    Pass {
        call: u32,
        gpr: bool,
        register: u32,
        from: Option<u32>,
    },
}

impl fmt::Display for Edit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let before = |f: &mut fmt::Formatter<'_>, before: &Option<u32>| match before {
            Some(at) => write!(f, " before {at}"),
            None => Ok(()),
        };
        match self {
            Self::List => f.write_str("list"),
            Self::Copy {
                instruction,
                register,
                before: at,
            } => {
                write!(f, "copy {instruction} r{register}")?;
                before(f, at)
            }
            Self::Dest {
                instruction,
                before: at,
            } => {
                write!(f, "dest {instruction}")?;
                before(f, at)
            }
            Self::Move {
                instruction,
                before: at,
            } => write!(f, "move {instruction} before {at}"),
            Self::Pass {
                call,
                gpr,
                register,
                from,
            } => {
                let file = if *gpr { 'r' } else { 'f' };
                write!(f, "pass {call} {file}{register} ")?;
                match from {
                    Some(from) => write!(f, "{from}"),
                    None => f.write_str("-1"),
                }
            }
        }
    }
}

/// A number the module reads as an `int`.
fn number(text: &str) -> Option<u32> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&n| n <= i32::MAX as u32)
}

impl FromStr for Edit {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let parse = || -> Option<Self> {
            let gpr = |word: &str| number(word.strip_prefix('r')?);
            Some(match words[..] {
                ["list"] => Self::List,
                ["copy", n, r] => Self::Copy {
                    instruction: number(n)?,
                    register: gpr(r)?,
                    before: None,
                },
                ["copy", n, r, "before", at] => Self::Copy {
                    instruction: number(n)?,
                    register: gpr(r)?,
                    before: Some(number(at)?),
                },
                ["dest", n] => Self::Dest {
                    instruction: number(n)?,
                    before: None,
                },
                ["dest", n, "before", at] => Self::Dest {
                    instruction: number(n)?,
                    before: Some(number(at)?),
                },
                ["move", n, "before", at] => Self::Move {
                    instruction: number(n)?,
                    before: number(at)?,
                },
                ["pass", n, r, from] => Self::Pass {
                    call: number(n)?,
                    gpr: r.starts_with('r'),
                    register: number(r.strip_prefix(['r', 'f'])?)?,
                    from: match from {
                        "-1" => None,
                        from => Some(number(from)?),
                    },
                },
                _ => return None,
            })
        };
        parse().with_context(|| format!("not an edit: {text}"))
    }
}

impl TryFrom<String> for Edit {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<Edit> for String {
    fn from(edit: Edit) -> Self {
        edit.to_string()
    }
}

/// The edits of one function at one stage. Its text is [`ENV`]'s value, `FUNCTION STAGE EDIT; EDIT...`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct Inject {
    /// The function's link name.
    pub function: String,
    pub stage: Stage,
    pub edits: Vec<Edit>,
}

impl Inject {
    /// That the module would read it as it is: a link name is a word, and there is an edit.
    pub fn check(&self) -> Result<()> {
        check_function(&self.function)?;
        ensure!(!self.edits.is_empty(), "no edits of {}", self.function);
        Ok(())
    }

    /// Why a compile with these edits did not make them all, as its CONSOLE says, if it did not.
    pub fn verdict(&self, console: &str) -> Option<String> {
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
        let expected = self.edits.len();
        (applied < expected).then(|| format!("{applied} of {expected} edits were applied"))
    }
}

/// FUNCTION is a link name: a word.
pub fn check_function(function: &str) -> Result<()> {
    ensure!(
        !function.is_empty() && !function.contains(char::is_whitespace),
        "the function is a link name, without spaces: {function:?}"
    );
    Ok(())
}

/// EDITS as the module reads them, and as a candidate's name.
pub fn join(edits: &[Edit]) -> String {
    let edits: Vec<String> = edits.iter().map(Edit::to_string).collect();
    edits.join("; ")
}

impl fmt::Display for Inject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} {}", self.function, self.stage, join(&self.edits))
    }
}

impl FromStr for Inject {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let usage = || format!("the edits are `FUNCTION STAGE EDIT; EDIT...`, not {text:?}");
        let (function, rest) = text
            .trim()
            .split_once(char::is_whitespace)
            .with_context(usage)?;
        let (stage, edits) = rest
            .trim_start()
            .split_once(char::is_whitespace)
            .with_context(usage)?;
        let inject = Self {
            function: function.to_owned(),
            stage: stage.parse()?,
            edits: edits
                .split(';')
                .filter(|edit| !edit.trim().is_empty())
                .map(|edit| edit.trim().parse())
                .collect::<Result<_>>()?,
        };
        inject.check()?;
        Ok(inject)
    }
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
    pub index: u32,
    pub block: u32,
    pub op: String,
    /// Each operand: its register, or none for an immediate, a memory operand and the others.
    pub operands: Vec<Option<Register>>,
}

impl Instruction {
    /// Whether it is a branch or a call (every such opcode's name starts with `B`).
    pub fn branches(&self) -> bool {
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
    let parse = || -> Option<Instruction> {
        let (index, rest) = rest.split_once(" block=")?;
        let (block, rest) = rest.split_once(" op=")?;
        let (op, rest) = rest.split_once(" args=")?;
        let (args, _flags) = rest.rsplit_once(" flags=")?;
        Some(Instruction {
            index: index.parse().ok()?,
            block: block.parse().ok()?,
            op: op.to_owned(),
            operands: if args.is_empty() {
                vec![]
            } else {
                args.split(',').map(register).collect()
            },
        })
    };
    Some(parse().with_context(|| format!("not an instruction line: {line}")))
}

/// The first `inject.error` line of CONSOLE, if it has one.
fn error(console: &str) -> Option<&str> {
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
    for found in console.lines().filter_map(instruction) {
        let found = found?;
        ensure!(
            found.index as usize == list.len(),
            "the listing skips instruction {}",
            list.len()
        );
        list.push(found);
    }
    ensure!(
        !list.is_empty(),
        "the listing is empty: the module has no what-if edits, or the function was not compiled"
    );
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mwcc_trace::options::TRACE_ENV;

    #[test]
    fn an_edit_is_written_as_it_is_read() {
        for text in [
            "list",
            "copy 12 r33",
            "copy 12 r33 before 4",
            "dest 7",
            "dest 7 before 9",
            "move 4 before 2",
            "pass 14 r5 33",
            "pass 14 f3 -1",
        ] {
            let edit: Edit = text.parse().unwrap();
            assert_eq!(edit.to_string(), text);
            let json = serde_json::to_string(&edit).unwrap();
            assert_eq!(json, format!("{text:?}"));
            assert_eq!(serde_json::from_str::<Edit>(&json).unwrap(), edit);
        }
        let spaced: Edit = " copy  12 r33 ".parse().unwrap();
        assert_eq!(spaced.to_string(), "copy 12 r33");
    }

    /// (those of mwcc-wasm's `what_is_not_an_edit_is_an_error`, which the module refuses too)
    #[test]
    fn what_is_not_an_edit_is_refused() {
        for text in [
            "copy 1 r33 befor 0",
            "copy 1 r33 before",
            "copy 1 r33 before -1",
            "copy 1 33",
            "copy 1 r+33",
            "copy -1 r33",
            "copy 4294967296 r33",
            "dest 1 before x",
            "dest 1 2",
            "dest",
            "move 1",
            "pass 14 x5 33",
            "pass 14 r5",
            "pass 14 r5 33 34",
            "pass 14 r5 -2",
            "pass",
            "lists",
            "",
            "list; list",
        ] {
            let error = text.parse::<Edit>().unwrap_err().to_string();
            assert!(error.contains("not an edit: "), "{text}: {error}");
        }
    }

    #[test]
    fn the_edits_of_a_function_are_the_variables_value() {
        let inject: Inject = "f raw copy 1 r3;  move 4 before 2 ;".parse().unwrap();
        assert_eq!(inject.to_string(), "f raw copy 1 r3; move 4 before 2");
        assert_eq!(
            serde_json::to_value(&inject).unwrap(),
            serde_json::json!({"function": "f", "stage": "raw", "edits": ["copy 1 r3", "move 4 before 2"]})
        );
        for (text, reason) in [
            ("f", "FUNCTION STAGE EDIT"),
            ("f raw", "FUNCTION STAGE EDIT"),
            ("f raww list", "not a stage"),
            ("f raw ;", "no edits"),
            ("f raw lists", "not an edit"),
        ] {
            let error = text.parse::<Inject>().unwrap_err().to_string();
            assert!(error.contains(reason), "{text}: {error}");
        }
        let spaced = Inject {
            function: "f g".into(),
            ..inject
        };
        assert!(spaced.check().is_err());
        // (no compile has the caller's)
        assert!(TRACE_ENV.contains(&ENV));
    }

    #[test]
    fn a_listing_gives_its_instructions() {
        let list = parse_list(
            "inject.i 0 block=0 op=LWZ args=r33W,#4,r3R flags=0\n\
             inject.i 1 block=1 op=BLR args= flags=0\n\
             inject.i 2 block=1 op=FMR args=f1W,f2R flags=0\n",
        )
        .unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!((list[0].op.as_str(), list[1].block), ("LWZ", 1));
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
        assert!(list[1].operands.is_empty() && list[1].branches());
        assert!(!list[2].operands[0].unwrap().gpr);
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
        assert!(parse_list("inject.i 1 block=0 op=MR args= flags=0\n").is_err());
        assert!(parse_list("inject.i x block=0 op=MR args= flags=0\n").is_err());
    }

    #[test]
    fn a_console_says_whether_its_edits_applied() {
        let one: Inject = "f raw list".parse().unwrap();
        let two: Inject = "f raw copy 1 r3; list".parse().unwrap();
        let applied = "x\ninject.applied f raw: copy 1 r3\ninject.applied f raw: list\n";
        assert_eq!(two.verdict(applied), None);
        // (a function generated more than once applies them more than once)
        assert_eq!(two.verdict(&format!("{applied}{applied}")), None);
        assert_eq!(
            two.verdict("inject.applied f raw: list\n").as_deref(),
            Some("1 of 2 edits were applied")
        );
        assert!(one.verdict("done\n").unwrap().contains("no what-if edits"));
        let errored =
            "inject.applied f raw: list\ninject.error no such instruction (instruction 9)\r\n";
        assert_eq!(
            one.verdict(errored).as_deref(),
            Some("inject.error no such instruction (instruction 9)")
        );
    }
}
