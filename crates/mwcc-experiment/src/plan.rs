//! A plan: the candidates to try (a space), how each is evaluated (stages), in what order (a strategy), and how far
//! (a budget). Its candidates are rendered from the baseline's files before any is evaluated.
use crate::{
    sweep::{self, OneOrMore, Sweep},
    variants,
};
use anyhow::{Context, Result, bail, ensure};
use mwcc_project::inject::{self, Edit, Inject, Instruction};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

/// The files of a candidate (a path relative to the project, and its text or `None`: absent).
pub type Files = BTreeMap<String, Option<String>>;

/// Exact replacements by file: each `[old, new]`, applied as the variants format applies them.
pub type Edits = BTreeMap<String, Vec<(String, String)>>;

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// A new directory for the run (or one to resume).
    pub output: PathBuf,
    /// The files candidates may change (default: the unit's source).
    #[serde(default)]
    pub files: Vec<String>,
    /// The baseline's files in place of the disk's.
    #[serde(default)]
    pub baseline: Files,
    pub space: Space,
    #[serde(default = "default_stages")]
    pub stages: Vec<Stage>,
    #[serde(default)]
    pub strategy: Strategy,
    #[serde(default)]
    pub budget: Budget,
    /// The functions whose scores each row gives (decomp_experiment's `score_symbols`).
    #[serde(default)]
    pub symbols: Vec<String>,
    /// Candidates evaluated at once (default: the processors, at most 8).
    pub jobs: Option<usize>,
    /// Keep each candidate's object, and its diff (`diff.json`), in its directory.
    #[serde(default)]
    pub keep_objects: bool,
    #[serde(default)]
    pub diff: bool,
    /// Each row (and the control) with every target function's match (`functions`).
    #[serde(default)]
    pub functions: bool,
    /// A compile's limit.
    pub timeout_ms: Option<u64>,
}

fn default_stages() -> Vec<Stage> {
    vec![Stage::Compile, Stage::Score(ScoreStage::default())]
}

/// Where the candidates come from.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Space {
    /// Explicit candidates.
    List(Vec<Candidate>),
    /// The variants format, applied to FILE (default: the unit's source): its text, or a file of it.
    Variants {
        file: Option<String>,
        text: Option<String>,
        path: Option<PathBuf>,
    },
    /// One choice from each axis (the Cartesian product); a choice's edits are merged with the others'.
    Axes(Vec<Vec<EditSet>>),
    /// Every combination of K of the edit sets (with `up_to`, of 1 to K).
    Combinations {
        k: usize,
        #[serde(default)]
        up_to: bool,
        sets: Vec<EditSet>,
    },
    /// The baseline with each what-if PCode edit (docs/oracle/inject.md) of FUNCTION at STAGE: each of EDITS, and
    /// each SWEEP makes of the baseline's instructions.
    Inject {
        function: String,
        #[schemars(with = "String")]
        stage: inject::Stage,
        #[serde(default)]
        #[schemars(with = "Vec<serde_json::Value>")]
        edits: Vec<OneOrMore>,
        #[serde(default)]
        sweep: Vec<Sweep>,
    },
    /// Generated source edits in the unit's source, with an optional second pass of disjoint pairs.
    Mutations(mwcc_mutation::Spec),
    /// The baseline with each `inline_max_size`.
    InlineMaxSize(Vec<u32>),
}

impl Default for Space {
    fn default() -> Self {
        Self::List(vec![])
    }
}

/// A named set of edits (an axis's choice, or one of a combination).
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditSet {
    pub name: String,
    #[serde(default)]
    pub edits: Edits,
}

/// A candidate as a plan gives it: complete files, edits of the baseline's, or both, and a flag.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub name: String,
    #[serde(default)]
    pub files: Files,
    #[serde(default)]
    pub edits: Edits,
    pub inline_max_size: Option<u32>,
    /// What-if PCode edits (docs/oracle/inject.md).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<serde_json::Value>")]
    pub inject: Option<Inject>,
    /// A variant `trace.realize` suggested: the model edit it realizes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested: Option<String>,
    /// Information about the generated edits in a mutation candidate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mutation: Vec<mwcc_mutation::Tag>,
}

/// A stage of the evaluator, cheapest first; any can stop a candidate.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Stage {
    Compile,
    Score(ScoreStage),
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScoreStage {
    /// Stop the candidate (`pruned`) when its unit's fuzzy match is below this, or the first symbol's.
    pub prune_if_fuzzy_below: Option<f64>,
    pub prune_if_symbol_below: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Strategy {
    /// Every candidate, in the space's order.
    #[default]
    Enumerate,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub candidates: Option<usize>,
    pub compiles: Option<usize>,
    pub seconds: Option<f64>,
    /// The run stops when this file exists.
    pub cancel_file: Option<PathBuf>,
}

/// A candidate rendered: its complete files (each declared file's text, or absent), its flag, or why it cannot be.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Rendered {
    pub name: String,
    pub files: Files,
    pub inline_max_size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inject: Option<Inject>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested: Option<String>,
    /// Information about the generated edits in a mutation candidate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mutation: Vec<mwcc_mutation::Tag>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn merge(into: &mut Edits, edits: &Edits) {
    for (file, list) in edits {
        into.entry(file.clone())
            .or_default()
            .extend(list.iter().cloned());
    }
}

/// The k-element combinations of 0..N, in lexicographic order.
fn combinations(n: usize, k: usize) -> Vec<Vec<usize>> {
    let mut out = vec![];
    let mut chosen: Vec<usize> = (0..k).collect();
    if k > n {
        return out;
    }
    loop {
        out.push(chosen.clone());
        let Some(i) = (0..k).rev().find(|&i| chosen[i] != i + n - k) else {
            return out;
        };
        chosen[i] += 1;
        for j in i + 1..k {
            chosen[j] = chosen[j - 1] + 1;
        }
    }
}

/// The instructions of FUNCTION at STAGE in the baseline's compile (what `list` prints).
pub type Lister<'a> = dyn Fn(&str, inject::Stage) -> Result<Vec<Instruction>> + 'a;

impl Space {
    /// The candidates of the space, as names, complete files, edits and flags (SOURCE: the unit's source). LIST gives
    /// the instructions a sweep of edits is made of; it is called only for one.
    pub fn candidates(&self, source: &str, list: &Lister<'_>) -> Result<Vec<Candidate>> {
        Ok(match self {
            Space::List(list) => {
                for candidate in list {
                    if let Some(inject) = &candidate.inject {
                        inject
                            .check()
                            .with_context(|| format!("candidate {:?}", candidate.name))?;
                    }
                }
                list.clone()
            }
            Space::Variants { file, text, path } => {
                let text = match (text, path) {
                    (Some(text), None) => text.clone(),
                    (None, Some(path)) => std::fs::read_to_string(path)
                        .with_context(|| format!("read {}", path.display()))?,
                    _ => bail!("variants: give `text` or `path`"),
                };
                let file = file.clone().unwrap_or_else(|| source.to_owned());
                let (list, _) = variants::parse(&text)?;
                list.into_iter()
                    .map(|v| Candidate {
                        name: v.name,
                        edits: BTreeMap::from([(file.clone(), v.edits)]),
                        ..Candidate::default()
                    })
                    .collect()
            }
            Space::Axes(axes) => {
                let mut out = vec![Candidate::default()];
                for axis in axes {
                    let mut next = vec![];
                    for partial in &out {
                        for choice in axis {
                            let mut c = partial.clone();
                            c.name = if c.name.is_empty() {
                                choice.name.clone()
                            } else {
                                format!("{} + {}", c.name, choice.name)
                            };
                            merge(&mut c.edits, &choice.edits);
                            next.push(c);
                        }
                    }
                    out = next;
                }
                out
            }
            Space::Combinations { k, up_to, sets } => {
                let sizes: Vec<usize> = if *up_to { (1..=*k).collect() } else { vec![*k] };
                let mut out = vec![];
                for size in sizes {
                    for chosen in combinations(sets.len(), size) {
                        let mut c = Candidate {
                            name: chosen
                                .iter()
                                .map(|&i| sets[i].name.as_str())
                                .collect::<Vec<_>>()
                                .join(" + "),
                            ..Candidate::default()
                        };
                        for &i in &chosen {
                            merge(&mut c.edits, &sets[i].edits);
                        }
                        out.push(c);
                    }
                }
                out
            }
            Space::Inject {
                function,
                stage,
                edits,
                sweep,
            } => {
                inject::check_function(function).context("inject")?;
                ensure!(
                    !edits.is_empty() || !sweep.is_empty(),
                    "inject: give `edits`, `sweep`, or both"
                );
                let mut all: Vec<Vec<Edit>> = edits.iter().map(OneOrMore::edits).collect();
                if !sweep.is_empty() {
                    let swept = sweep::sweep(&list(function, *stage)?, sweep);
                    all.extend(swept.into_iter().map(|edit| vec![edit]));
                }
                let mut seen = BTreeSet::new();
                all.retain(|edits| seen.insert(edits.clone()));
                all.into_iter()
                    .map(|edits| {
                        let name = inject::join(&edits);
                        let inject = Inject {
                            function: function.clone(),
                            stage: *stage,
                            edits,
                        };
                        inject.check().context("inject")?;
                        Ok(Candidate {
                            name,
                            inject: Some(inject),
                            ..Candidate::default()
                        })
                    })
                    .collect::<Result<_>>()?
            }
            Space::Mutations(_) => bail!("a mutation space needs the baseline source"),
            Space::InlineMaxSize(sizes) => sizes
                .iter()
                .map(|&size| Candidate {
                    name: format!("inline_max_size({size})"),
                    inline_max_size: Some(size),
                    ..Candidate::default()
                })
                .collect(),
        })
    }
}

impl Candidate {
    /// The candidate's complete files over BASELINE (every declared file): its files, then its edits of them.
    pub fn render(&self, baseline: &Files) -> Rendered {
        let mut files = baseline.clone();
        let mut error = None;
        for (path, text) in &self.files {
            if !files.contains_key(path) {
                error.get_or_insert(format!("{path} is not one of the plan's files"));
            }
            files.insert(path.clone(), text.clone());
        }
        for (path, edits) in &self.edits {
            match files.get(path) {
                None => {
                    error.get_or_insert(format!("{path} is not one of the plan's files"));
                }
                Some(None) => {
                    error.get_or_insert(format!("{path} is absent: it has nothing to edit"));
                }
                Some(Some(text)) => match variants::apply(text, edits) {
                    Ok(edited) => {
                        files.insert(path.clone(), Some(edited));
                    }
                    Err(e) => {
                        error.get_or_insert(format!("{path}: {e}"));
                    }
                },
            }
        }
        Rendered {
            name: self.name.clone(),
            files,
            inline_max_size: self.inline_max_size,
            inject: self.inject.clone(),
            suggested: self.suggested.clone(),
            mutation: self.mutation.clone(),
            error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_listing(_: &str, _: inject::Stage) -> Result<Vec<Instruction>> {
        bail!("no listing")
    }

    fn set(name: &str, old: &str, new: &str) -> EditSet {
        EditSet {
            name: name.into(),
            edits: BTreeMap::from([("a.c".to_owned(), vec![(old.to_owned(), new.to_owned())])]),
        }
    }

    #[test]
    fn spaces_give_their_candidates() {
        let axes = Space::Axes(vec![
            vec![set("a1", "1", "2"), set("a2", "1", "3")],
            vec![set("b1", "x", "y")],
        ]);
        let names: Vec<String> = axes
            .candidates("a.c", &no_listing)
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["a1 + b1", "a2 + b1"]);
        let sets = vec![set("p", "1", "2"), set("q", "x", "y"), set("r", "z", "w")];
        let pairs = Space::Combinations {
            k: 2,
            up_to: false,
            sets: sets.clone(),
        };
        let names: Vec<String> = pairs
            .candidates("a.c", &no_listing)
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["p + q", "p + r", "q + r"]);
        let all = Space::Combinations {
            k: 2,
            up_to: true,
            sets,
        };
        assert_eq!(all.candidates("a.c", &no_listing).unwrap().len(), 6);
        let variants = Space::Variants {
            file: None,
            text: Some("### v\n@@@ old\n1\n@@@ new\n2\n".into()),
            path: None,
        };
        let found = variants.candidates("a.c", &no_listing).unwrap();
        assert_eq!(found[0].edits["a.c"], [("1".to_owned(), "2".to_owned())]);
    }

    #[test]
    fn candidates_render_over_the_baseline() {
        let baseline: Files = BTreeMap::from([
            ("a.c".into(), Some("int x = 1;\n".into())),
            ("b.h".into(), None),
        ]);
        let c = Candidate {
            name: "c".into(),
            edits: set("c", "1", "2").edits,
            files: BTreeMap::from([("b.h".into(), Some("#define B\n".into()))]),
            ..Candidate::default()
        };
        let rendered = c.render(&baseline);
        assert_eq!(rendered.files["a.c"].as_deref(), Some("int x = 2;\n"));
        assert_eq!(rendered.files["b.h"].as_deref(), Some("#define B\n"));
        assert!(rendered.error.is_none());
        let bad = Candidate {
            name: "bad".into(),
            edits: set("bad", "9", "2").edits,
            ..Candidate::default()
        };
        assert!(bad.render(&baseline).error.unwrap().contains("0 times"));
        let stray = Candidate {
            name: "s".into(),
            files: BTreeMap::from([("c.c".into(), None)]),
            ..Candidate::default()
        };
        assert!(
            stray
                .render(&baseline)
                .error
                .unwrap()
                .contains("not one of the plan's files")
        );
    }

    #[test]
    fn edits_are_candidates_named_by_the_edit() {
        let space: Space = serde_json::from_str(
            r#"{"inject": {"function": "f", "stage": "raw", "edits": ["copy 12 r33", ["move 4 before 2", "copy 1 r3"], " copy 12 r33", ["copy 12 r33"]]}}"#,
        )
        .unwrap();
        let found = space.candidates("a.c", &no_listing).unwrap();
        let named: Vec<(&str, String)> = found
            .iter()
            .map(|c| (c.name.as_str(), c.inject.as_ref().unwrap().to_string()))
            .collect();
        assert_eq!(
            named,
            [
                ("copy 12 r33", "f raw copy 12 r33".to_owned()),
                (
                    "move 4 before 2; copy 1 r3",
                    "f raw move 4 before 2; copy 1 r3".to_owned()
                ),
            ]
        );
        assert_eq!(found[0].render(&Files::new()).inject, found[0].inject);
        // (the plan as written is the plan as serialized)
        let json = serde_json::to_value(&space).unwrap();
        assert_eq!(json["inject"]["stage"], "raw");
        assert_eq!(json["inject"]["sweep"], serde_json::json!([]));
        assert_eq!(
            json["inject"]["edits"][1],
            serde_json::json!(["move 4 before 2", "copy 1 r3"])
        );
        // (as a candidate of a list)
        let candidate: Candidate = serde_json::from_str(
            r#"{"name": "c", "inject": {"function": "f", "stage": "raw", "edits": ["copy 12 r33"]}}"#,
        )
        .unwrap();
        assert_eq!(candidate.inject, found[0].inject);
    }

    #[test]
    fn a_sweep_is_made_of_the_baselines_listing() {
        let listing = |function: &str, stage: inject::Stage| {
            assert_eq!((function, stage), ("f", inject::Stage::Precolor));
            inject::parse_list(
                "inject.i 0 block=0 op=ADD args=r33W,r3R,r4R flags=0
inject.i 1 block=0 op=BLR args= flags=0
",
            )
        };
        let space: Space = serde_json::from_str(
            r#"{"inject": {"function": "f", "stage": "precolor", "edits": ["copy 0 r3"], "sweep": ["copy", "dest"]}}"#,
        )
        .unwrap();
        let names: Vec<String> = space
            .candidates("a.c", &listing)
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        // (an edit given and swept is one candidate)
        assert_eq!(names, ["copy 0 r3", "copy 0 r4", "dest 0"]);
        let failing = space.candidates("a.c", &no_listing);
        assert!(failing.unwrap_err().to_string().contains("no listing"));
    }

    #[test]
    fn an_edit_space_that_is_not_one_is_refused() {
        for (json, reason) in [
            (r#"{"function": "f", "stage": "raw"}"#, "give `edits`"),
            (
                r#"{"function": "f g", "stage": "raw", "edits": ["list"]}"#,
                "without spaces",
            ),
            (
                r#"{"function": "", "stage": "raw", "edits": ["list"]}"#,
                "without spaces",
            ),
            (
                r#"{"function": "f", "stage": "raw", "edits": [[]]}"#,
                "no edits",
            ),
        ] {
            let space: Space = serde_json::from_str(&format!(r#"{{"inject": {json}}}"#)).unwrap();
            let error = space.candidates("a.c", &no_listing).unwrap_err();
            assert!(format!("{error:#}").contains(reason), "{json}: {error:#}");
        }
        for (json, reason) in [
            (
                r#"{"function": "f", "stage": "raw", "sweep": ["all"]}"#,
                "unknown variant `all`",
            ),
            (
                r#"{"function": "f", "stage": "late", "edits": ["list"]}"#,
                "unknown variant `late`",
            ),
            (
                r#"{"function": "f", "stage": "raw", "edits": ["lists"]}"#,
                "not an edit: lists",
            ),
            (
                r#"{"function": "f", "stage": "raw", "edits": [["list", "lists"]]}"#,
                "not an edit: lists",
            ),
            (
                r#"{"function": "f", "stage": "raw", "edits": ["list; list"]}"#,
                "not an edit: list; list",
            ),
        ] {
            let error =
                serde_json::from_str::<Space>(&format!(r#"{{"inject": {json}}}"#)).unwrap_err();
            assert!(error.to_string().contains(reason), "{json}: {error}");
        }
        let bad = Space::List(vec![Candidate {
            name: "c".into(),
            inject: Some(Inject {
                function: "f".into(),
                stage: inject::Stage::Raw,
                edits: vec![],
            }),
            ..Candidate::default()
        }]);
        assert!(bad.candidates("a.c", &no_listing).is_err());
    }
}
