//! The linkers' modules link one object and write their output and map. Uses this checkout's modules; one that is not
//! built is skipped, unless `MWCC_TEST_LINKER` names it (CI's `wasm` job, which has just built it).
use mwcc_wasm::Request;
use std::{fs, path::PathBuf, time::Duration};

const REQUIRED: &str = "MWCC_TEST_LINKER";
const LINKERS: [&str; 3] = ["LD_1_3_2", "LD_2_6", "LD_2_7"];
const OBJECT: &[u8] = include_bytes!("../../../tests/fixtures/linker/start.o");

#[test]
fn a_link_writes_its_output_and_map() {
    let required = std::env::var(REQUIRED).ok();
    if let Some(name) = &required {
        assert!(
            LINKERS.contains(&name.as_str()),
            "{REQUIRED}={name}: not one of {LINKERS:?}"
        );
    }
    for linker in LINKERS {
        let module = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../build/{linker}/wasm/mwldeppc.wasm"));
        if !module.is_file() {
            assert!(
                required.as_deref() != Some(linker),
                "the {linker} module is not built"
            );
            eprintln!("(skipped: the {linker} module is not built)");
            continue;
        }
        let loaded = mwcc_wasm::load(&module).unwrap();
        let work = tempfile::tempdir().unwrap();
        fs::write(work.path().join("start.o"), OBJECT).unwrap();
        fs::create_dir(work.path().join("out")).unwrap();
        let program = work.path().join("mwldeppc.exe").display().to_string();
        // (a full and a partial link, to relative and to absolute paths)
        for (kind, flags) in [("full", &[][..]), ("partial", &["-r"][..])] {
            for directory in [PathBuf::from("out"), work.path().join("out")] {
                let output = directory.join(format!("{kind}.elf"));
                let map = directory.join(format!("{kind}.MAP"));
                let mut args: Vec<String> = ["-fp", "hardware", "-nodefaults"]
                    .iter()
                    .chain(flags)
                    .map(|a| a.to_string())
                    .collect();
                args.extend([
                    "-map".into(),
                    map.display().to_string(),
                    "-o".into(),
                    output.display().to_string(),
                    "start.o".into(),
                ]);
                let outcome = loaded
                    .compiler
                    .run(&Request {
                        args: &args,
                        directory: work.path(),
                        environment: &[],
                        program: &program,
                        version_info: &loaded.version_info,
                        timeout: Some(Duration::from_secs(300)),
                        cancel: None,
                    })
                    .unwrap();
                let what = format!("{linker} {args:?}");
                assert_eq!(
                    outcome.exit_code,
                    0,
                    "{what}\n{}",
                    String::from_utf8_lossy(&outcome.console)
                );
                let linked = fs::read(work.path().join(&output)).expect(&what);
                assert!(linked.starts_with(b"\x7fELF"), "{what}");
                let map = fs::read(work.path().join(&map)).expect(&what);
                assert!(!map.is_empty(), "{what}");
                // (the next link must write them itself)
                fs::remove_file(work.path().join(&output)).unwrap();
                fs::remove_file(work.path().join(format!("out/{kind}.MAP"))).unwrap();
            }
        }
    }
}
