use mwcc_methods::{Session, call};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, sync::Mutex};

const SOURCE: &str = concat!(
    "struct Object { int k; };\n",
    "struct Holder { Object* ptr; int run(int, int, int); };\n",
    "extern int one(int), two(int, int), barrier(int);\n",
    "int Holder::run(int x, int y, int z) {\n",
    "    Object& item = *ptr;\n",
    "    int a = one(item.k + x);\n",
    "    int b = two(item.k, y);\n",
    "    return barrier(a + b) + z;\n",
    "}\n",
);

fn one(session: &Session, method: &str, params: Value) -> Value {
    let mut rows = results(session, method, params).unwrap();
    assert_eq!(rows.len(), 1);
    rows.remove(0)
}

fn results(session: &Session, method: &str, params: Value) -> anyhow::Result<Vec<Value>> {
    let rows = Mutex::new(Vec::new());
    call(session, method, params, &|| false, &|r| {
        rows.lock().unwrap().push(r)
    })?;
    Ok(rows.into_inner().unwrap())
}

fn gpr_colours(result: &Value) -> Vec<Vec<u8>> {
    result["raw"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| {
            let line = line.as_str().unwrap();
            line.starts_with("ra.select cls=4 ")
                .then(|| line.split_once(" v=").unwrap().1)
        })
        .map(|nodes| {
            nodes
                .split_terminator(',')
                .map(|node| node.split(':').nth(1).unwrap().parse().unwrap())
                .collect()
        })
        .collect()
}

#[test]
fn a_reread_changes_colours_and_can_be_applied_by_name() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    use mwcc_project::compilers::{enabled, module_output, stock_executable};
    let compiler = stock_executable(&root, mwcc_oracle_core::version::Version::Gc132);
    if !enabled() || !compiler.is_file() || !root.join(module_output("GC_1_3_2")).is_file() {
        eprintln!("(skipped: requires GC/1.3.2 stock and instrumented WASM module)");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::copy(compiler, dir.join("mwcceppc.exe")).unwrap();
    fs::write(
        dir.join("build.ninja"),
        concat!(
            "rule mwcc\n  command = mwcceppc.exe $cflags -c $in -o $out\n",
            "build a.o: mwcc a.cpp\n  mw_version = GC/1.3.2\n",
            "  cflags = -nodefaults -proc gekko -O4,p -lang=c++\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.join("objdiff.json"),
        r#"{"units":[{"name":"a","base_path":"a.o","target_path":"target.o"}]}"#,
    )
    .unwrap();
    let original = SOURCE.replace('\n', "\r\n");
    let replacement = original.replace("two(item.k", "two(ptr->k");
    fs::write(dir.join("a.cpp"), &original).unwrap();
    let session = Session::new(root.clone(), Some(dir.into()));
    let unit = one(&session, "unit.load", json!({"unit": "a"}));
    let handle = unit["handle"].as_str().unwrap();
    for (object, files) in [
        ("a.o", json!({})),
        ("target.o", json!({"a.cpp": replacement})),
    ] {
        let compiled = one(
            &session,
            "unit.compile",
            json!({"handle": handle, "object_path": dir.join(object), "files": files, "cache": false}),
        );
        assert_eq!(compiled["status"], "ok", "{compiled}");
    }
    assert_ne!(
        fs::read(dir.join("a.o")).unwrap(),
        fs::read(dir.join("target.o")).unwrap()
    );
    let trace = |files: Value| {
        let result = one(
            &session,
            "oracle.trace",
            json!({"handle": handle, "files": files, "function": "run", "views": {"raw": true}}),
        );
        let colours = gpr_colours(&result);
        assert!(!colours.is_empty());
        colours
    };
    assert_ne!(trace(json!({})), trace(json!({"a.cpp": replacement})));
    let mut params = json!({
        "handle": handle,
        "mutations": {"function": "Holder::run(int,int,int)", "families": ["reread"]}
    });
    let sweep = one(&session, "source.variants", params.clone());
    let group = &sweep["mutations"];
    assert_eq!(sweep["variants"], json!([]));
    assert_eq!(group["coverage"]["generated"], 2, "{group}");
    assert_eq!(group["coverage"]["compiled"], 2, "{group}");
    let exact = group["exact"].as_array().unwrap();
    assert_eq!(exact.len(), 1, "{group}");
    assert_eq!(exact[0]["percent"], 100.0);
    assert_eq!(exact[0]["mutation"][0]["may_change_meaning"], true);
    assert_eq!(fs::read(dir.join("a.cpp")).unwrap(), original.as_bytes());
    let limited = one(
        &session,
        "source.variants",
        json!({
            "handle": handle, "mutation_limit": 1,
            "mutations": {"function": "run", "families": ["reread"], "depth": 2, "alternate_spellings": true},
            "candidates": [{"name": "manual control", "text": original}]
        }),
    );
    let coverage = &limited["mutations"]["coverage"];
    assert_eq!(coverage["generated"], 8);
    assert_eq!(coverage["tried"], 1);
    assert_eq!(coverage["untried"], 7);
    assert_eq!(coverage["skipped"], 2);
    assert_eq!(coverage["skips"].as_array().unwrap().len(), 2);
    assert_eq!(coverage["overlapping_pairs"], 2);
    assert_eq!(limited["variants"][0]["name"], "manual control");

    let more_reads = SOURCE.replace(
        "    return barrier",
        &format!("{}    return barrier", "    one(item.k);\n".repeat(22)),
    );
    let capped = one(
        &session,
        "source.variants",
        json!({
            "handle": handle, "baseline": {"a.cpp": more_reads}, "jobs": 8,
            "mutations": {"function": "run", "families": ["reread"], "depth": 2}
        }),
    );
    let coverage = &capped["mutations"]["coverage"];
    assert_eq!(coverage["generated"], 300);
    assert_eq!(coverage["tried"], 256);
    assert_eq!(coverage["untried"], 44);
    assert_eq!(coverage["by_family"]["reread"]["tried"], 24);
    assert_eq!(coverage["by_family"]["pairs"]["tried"], 232);

    let runner = Session::new(root, Some(dir.into()));
    let run = |budget: Value| {
        results(
            &runner,
            "experiment.run",
            json!({
                "unit": "a",
                "plan": {
                    "output": dir.join("sweep"),
                    "space": {"mutations": {"function": "run", "families": ["reread"], "depth": 2}},
                    "stages": ["compile"], "jobs": 3, "budget": budget
                }
            }),
        )
    };
    let first = run(json!({"candidates": 1})).unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0]["row"]["mutation"].as_array().unwrap().len(), 1);
    assert_eq!(
        first[1]["summary"]["stopped"],
        "the candidates budget is spent"
    );
    let coverage = &first[1]["summary"]["mutations"];
    assert_eq!(coverage["generated"], 3);
    assert_eq!(coverage["tried"], 1);
    assert_eq!(coverage["compiled"], 1);
    assert_eq!(coverage["untried"], 2);
    let second = run(json!({"compiles": 1})).unwrap();
    assert_eq!(second.len(), 2);
    assert_eq!(second[0]["row"]["mutation"].as_array().unwrap().len(), 1);
    assert_ne!(second[0]["row"]["name"], first[0]["row"]["name"]);
    assert_eq!(
        second[1]["summary"]["stopped"],
        "the compiles budget is spent"
    );
    let coverage = &second[1]["summary"]["mutations"];
    assert_eq!(coverage["compiled"], 2);
    assert_eq!(coverage["untried"], 1);
    let rest = run(json!({})).unwrap();
    assert_eq!(rest.len(), 2);
    assert_eq!(rest[0]["row"]["mutation"].as_array().unwrap().len(), 2);
    assert_eq!(rest[1]["summary"]["resumed"], 2);
    let coverage = &rest[1]["summary"]["mutations"];
    assert_eq!(coverage["generated"], 3);
    assert_eq!(coverage["tried"], 3);
    assert_eq!(coverage["compiled"], 3);
    assert_eq!(coverage["untried"], 0);
    assert_eq!(coverage["by_family"]["pairs"]["compiled"], 1);
    params["apply"] = exact[0]["name"].clone();
    params["candidates"] = json!([{"name":"manual control","text":original}]);
    let applied = one(&session, "source.variants", params);
    assert_eq!(applied["applied"], exact[0]["name"]);
    assert_eq!(applied["applied_files"], json!(["a.cpp"]));
    assert_eq!(applied["variants"][0]["name"], "manual control");
    assert_eq!(fs::read(dir.join("a.cpp")).unwrap(), replacement.as_bytes());
    assert!(
        format!("{:#}", run(json!({})).unwrap_err())
            .contains("the mutation baseline changed since this run started")
    );
}
