use mwcc_methods::{Session, call};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, sync::Mutex};

fn one(session: &Session, method: &str, params: Value) -> Value {
    let rows = Mutex::new(Vec::new());
    call(session, method, params, &|| false, &|r| {
        rows.lock().unwrap().push(r)
    })
    .unwrap();
    let mut rows = rows.into_inner().unwrap();
    assert_eq!(rows.len(), 1);
    rows.remove(0)
}

#[test]
#[ignore = "requires an installed GC/2.7 stock and instrumented WASM module"]
fn generated_edit_exercises_order_and_anonymous_load_does_not_edit_its_neighbor() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let compiler =
        mwcc_project::compilers::stock_executable(&root, mwcc_oracle_core::version::Version::Gc27);
    fs::copy(compiler, dir.path().join("mwcceppc.exe")).unwrap();
    fs::write(
        dir.path().join("build.ninja"),
        concat!(
            "rule mwcc\n  command = mwcceppc.exe $cflags -c $in -o $out\n",
            "build realize.o: mwcc realize.cpp\n  mw_version = GC/2.7\n",
            "  cflags = -nodefaults -proc gekko -O4,p -lang=c++\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.path().join("objdiff.json"),
        r#"{"units":[{"name":"realize","base_path":"realize.o"}]}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("realize.cpp"),
        include_str!("../../../tests/fixtures/colouring/realize.cpp"),
    )
    .unwrap();
    let session = Session::new(root, Some(dir.path().into()));
    let unit = one(&session, "unit.load", json!({"unit": "realize"}));
    let handle = unit["handle"].as_str().unwrap();
    let compiled = one(
        &session,
        "unit.compile",
        json!({"handle": handle, "object_path": dir.path().join("realize.o")}),
    );
    assert_eq!(compiled["status"], "ok", "{compiled}");
    let run = |function: &str, edit: Value, evaluate: Value| {
        let trace = one(
            &session,
            "trace.load",
            json!({"handle": handle, "function": function, "evidence": true}),
        );
        one(
            &session,
            "trace.realize",
            json!({
                "trace": trace["trace"], "function": function, "edits": [edit], "evaluate": evaluate,
            }),
        )
    };
    let positive = run(
        "realizeOrder",
        json!(["move", 32, "after", 33]),
        json!({"handle": handle}),
    );
    assert_eq!(
        positive["evaluation"]["control"]["status"], "verified",
        "{positive}"
    );
    let candidates = positive["evaluation"]["candidates"].as_object().unwrap();
    let (name, row) = candidates
        .iter()
        .find(|(_, r)| r["decision"]["status"] == "exercised")
        .unwrap_or_else(|| {
            panic!("no generated source variant reproduced the decision: {positive}")
        });
    assert!(
        positive["changes"][name]["what"]
            .as_str()
            .unwrap()
            .contains("`third`")
    );
    assert!(
        row["emission"]["instruction_words_changed"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(row["decision"]["replayed_colour_disagreements"], json!([]));
    assert!(row["first_divergence"]["pass"].is_string());

    let negative = run(
        "realizeDuration",
        json!(["move", 35, "before", 34]),
        Value::Null,
    );
    let value = negative["vregs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["vreg"] == 35)
        .unwrap();
    assert_eq!(value["status"], "indeterminate", "{negative}");
    assert!(
        value["missing"]
            .as_str()
            .unwrap()
            .contains("no named source operand"),
        "{negative}"
    );
    assert_eq!(value["emission"]["data_word"], "3f800000", "{negative}");
    assert_eq!(negative["candidates"], json!([]), "{negative}");
}
