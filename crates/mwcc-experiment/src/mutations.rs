use crate::{Timing, plan::Candidate, run::Row};
use anyhow::Result;
use mwcc_mutation::{Code, Skip, Spec};
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct Counts {
    pub generated: usize,
    /// Candidates that obtained a row, including cached and duplicate results.
    pub tried: usize,
    /// Candidates that actually invoked a compiler, including compile errors.
    pub compiled: usize,
    pub untried: usize,
    /// The sum of the candidates' elapsed milliseconds.
    pub work_ms: f64,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Coverage {
    #[serde(flatten)]
    pub total: Counts,
    /// Rejected source occurrences, equal to the length of `skips`.
    pub skipped: usize,
    pub skips: Vec<Skip>,
    /// Pairs excluded because their edits overlap.
    pub overlapping_pairs: usize,
    pub by_family: BTreeMap<String, Counts>,
    pub generation_ms: f64,
}

impl Coverage {
    pub fn record(&mut self, row: &Row) {
        let family = match row.mutation.as_slice() {
            [] => return,
            [tag] => tag.family.name(),
            _ => "pairs",
        };
        let add = |counts: &mut Counts,
                   Timing {
                       compile,
                       score,
                       other,
                       ..
                   }| {
            counts.tried += 1;
            counts.compiled += usize::from(row.mutation_compiled == Some(true));
            counts.untried = counts.generated.saturating_sub(counts.tried);
            counts.work_ms += compile + score + other;
        };
        add(&mut self.total, row.timing);
        add(self.by_family.entry(family.into()).or_default(), row.timing);
    }
}

/// Generate from the same baseline text the experiment will pass to the compiler.
pub fn candidates(
    source: &str,
    text: &str,
    spec: &Spec,
    limit: Option<usize>,
) -> Result<(Vec<Candidate>, Coverage)> {
    let start = std::time::Instant::now();
    let code = Code::new(text);
    let generated = mwcc_mutation::generate(&code, spec, limit)?;
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let candidates = generated
        .candidates
        .into_iter()
        .map(|item| {
            let text = item.variant.apply(&code.text);
            Candidate {
                name: item.name,
                files: BTreeMap::from([(source.to_owned(), Some(text.replace('\n', newline)))]),
                mutation: item.tags,
                ..Candidate::default()
            }
        })
        .collect();
    let counts = |generated| Counts {
        generated,
        untried: generated,
        ..Counts::default()
    };
    let mut by_family: BTreeMap<_, _> = generated
        .by_family
        .into_iter()
        .map(|(family, n)| (family, counts(n)))
        .collect();
    for family in &spec.families {
        by_family.entry(family.name().to_owned()).or_default();
    }
    Ok((
        candidates,
        Coverage {
            total: counts(generated.generated),
            skipped: generated.skipped.len(),
            skips: generated.skipped,
            overlapping_pairs: generated.overlapping_pairs,
            by_family,
            generation_ms: crate::ms(start.elapsed()),
        },
    ))
}
