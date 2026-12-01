//! An experiment over what-if PCode edits (docs/oracle/inject.md), compiled by this checkout's GC 2.7 module (skipped
//! when it is not built).
use mwcc_compare::ScoreOptions;
use mwcc_experiment::{
    plan::Plan,
    run::{Context, Row, Status, Summary, run},
};
use mwcc_project::{CompileCache, Unit};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, sync::Mutex};

const SOURCE: &str = "int g(int, int);\n\
int h[8];\n\
int f(int a, int b) {\n\
    int i;\n\
    for (i = 0; i < a; i++) {\n\
        h[i] = g(b, i) + h[b];\n\
    }\n\
    return g(a, b);\n\
}\n\
int p(int* a, int b) { a[0] = b + 1; a[1] = b + 2; return b; }\n";

fn oracle_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A project of one unit of `a.c`, compiled by the GC 2.7 module, if that is built.
fn project(directory: &std::path::Path) -> Option<Unit> {
    if !mwcc_project::compilers::enabled()
        || !oracle_root()
            .join(mwcc_project::compilers::module_output("GC_2_7"))
            .is_file()
    {
        eprintln!("(skipped: the GC 2.7 module is not built)");
        return None;
    }
    fs::write(directory.join("a.c"), SOURCE).unwrap();
    Some(Unit {
        name: "a".into(),
        source: "a.c".into(),
        flags: ["-nodefaults", "-proc", "gekko", "-fp", "hard", "-O4,p"]
            .map(String::from)
            .into(),
        mw_version: Some("GC/2.7".into()),
        version: None,
        compiler: oracle_root().join("build/GC_2_7/oracle/mwcceppc.exe"),
        sjiswrap: None,
        precompile: false,
        target_path: None,
        base_path: directory.join("a.o"),
        directory: directory.to_owned(),
        metadata: Value::Null,
    })
}

fn experiment(
    unit: &Unit,
    cache: &CompileCache,
    output: &str,
    space: Value,
) -> (Vec<Row>, Summary) {
    let plan: Plan = serde_json::from_value(json!({
        "output": output,
        "space": space,
        "stages": ["compile"],
        "jobs": 2,
    }))
    .unwrap();
    let rows = Mutex::new(vec![]);
    let summary = run(
        &plan,
        &Context {
            unit,
            target: None,
            score_options: ScoreOptions::default(),
            oracle_root: &oracle_root(),
            cancel: &|| false,
            cache: Some(cache),
            pool: None,
        },
        &|row| rows.lock().unwrap().push(row.clone()),
    )
    .unwrap();
    let mut rows = rows.into_inner().unwrap();
    rows.sort_by(|a, b| a.directory.cmp(&b.directory));
    (rows, summary)
}

#[test]
fn edits_are_candidates_with_their_own_verdicts() {
    let work = tempfile::tempdir().unwrap();
    let Some(unit) = project(work.path()) else {
        return;
    };
    let cache = CompileCache::default();
    let space = json!({"inject": {
        "function": "f",
        "stage": "precolor",
        "edits": ["list", "copy 5000 r3", "list; list", "bogus"],
        "sweep": ["copy", "dest"],
    }});
    let output = work.path().join("run-1");
    let (rows, summary) = experiment(&unit, &cache, output.to_str().unwrap(), space.clone());
    let by_name = |name: &str| rows.iter().find(|r| r.name == name).unwrap();
    // (a listing applies and changes nothing; an edit that does not apply says why)
    let list = by_name("list");
    assert_eq!(list.status, Status::Ok, "{:?}", list.error);
    assert_eq!(list.inject.as_deref(), Some("f precolor list"));
    assert!(list.unchanged);
    assert_eq!(by_name("list; list").status, Status::Ok);
    for name in ["copy 5000 r3", "bogus"] {
        let row = by_name(name);
        assert_eq!(row.status, Status::EvaluationError, "{name}");
        assert!(
            row.error.as_deref().unwrap().starts_with("inject.error "),
            "{:?}",
            row.error
        );
    }
    // (the sweep's edits: some change the object, and each row is for one edit)
    let swept: Vec<&Row> = rows
        .iter()
        .filter(|r| r.name.starts_with("copy ") || r.name.starts_with("dest "))
        .filter(|r| r.name != "copy 5000 r3")
        .collect();
    assert!(swept.len() >= 4, "{} swept", swept.len());
    assert!(
        swept.iter().any(|r| r.status == Status::Ok && !r.unchanged),
        "{:?}",
        swept
            .iter()
            .map(|r| (&r.name, r.status, r.unchanged, &r.error))
            .collect::<Vec<_>>()
    );
    assert_eq!(summary.control.status, Some(Status::Ok));
    assert_eq!(summary.control.deterministic, Some(true));
    // (the listing's compile is the `list` candidate's: the one hit)
    assert_eq!(summary.compile_hits, 1);
    let variant: Value =
        serde_json::from_str(&fs::read_to_string(list.directory.join("variant.json")).unwrap())
            .unwrap();
    assert_eq!(variant["inject"], "f precolor list");
    // (the manifest keeps the plan's space as given)
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(output.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["plan"]["space"], space);
    // (the cache answers each again, with the same verdicts: the console is kept with the object)
    let (again, summary) = experiment(
        &unit,
        &cache,
        work.path().join("run-2").to_str().unwrap(),
        space.clone(),
    );
    assert_eq!(again.len(), rows.len());
    assert_eq!(summary.compile_hits, rows.len());
    for (a, b) in again.iter().zip(&rows) {
        assert_eq!((&a.name, a.status, &a.error), (&b.name, b.status, &b.error));
        assert_eq!((a.unchanged, &a.object_sha1), (b.unchanged, &b.object_sha1));
        assert!(a.cached);
    }
    // (a resume of the first run finds every row, and the plan it was given is the plan of its manifest)
    let (none, summary) = experiment(&unit, &cache, output.to_str().unwrap(), space);
    assert!(none.is_empty());
    assert_eq!((summary.resumed, summary.evaluated), (rows.len(), 0));
}

#[test]
fn a_function_that_is_not_compiled_has_no_listing() {
    let work = tempfile::tempdir().unwrap();
    let Some(unit) = project(work.path()) else {
        return;
    };
    let plan: Plan = serde_json::from_value(json!({
        "output": work.path().join("run"),
        "space": {"inject": {"function": "absent", "stage": "raw", "sweep": ["copy"]}},
        "stages": ["compile"],
    }))
    .unwrap();
    let error = run(
        &plan,
        &Context {
            unit: &unit,
            target: None,
            score_options: ScoreOptions::default(),
            oracle_root: &oracle_root(),
            cancel: &|| false,
            cache: None,
            pool: None,
        },
        &|_| {},
    )
    .unwrap_err();
    assert!(
        format!("{error:#}").contains("did not reach the stage"),
        "{error:#}"
    );
}
