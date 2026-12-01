mod common;
use common::collect;
use mwcc_oracle_core::{
    birth_origin::{ResultPart, call_role},
    coff::Object,
    counter_probe, executable,
};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

#[allow(dead_code)]
#[path = "../../mwcc-oracle-hooks/src/counter_sites.rs"]
mod counter_sites;
#[path = "../../mwcc-oracle-hooks/src/wii_rc1_register_sites.rs"]
mod wii_rc1_register_sites;

#[test]
fn counter_sites_still_name_source_allocations() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gc2");
    let sources = counter_sites::UNITS.map(|unit| fs::read(root.join(unit)).unwrap());
    let sources = sources.map(|text| {
        let text = String::from_utf8_lossy(&text);
        text.lines().map(str::to_owned).collect::<Vec<_>>()
    });
    let code = |unit: u8, line: u16| sources[usize::from(unit)][usize::from(line) - 1].as_str();
    for &(unit, line, inlined, ..) in &counter_sites::SITES {
        let context = (counter_sites::UNITS[usize::from(unit)], line, inlined);
        assert!(code(unit, line).contains("ALLOC_"), "{context:?}");
        assert!(
            inlined == 0 || code(unit, inlined).contains(')'),
            "{context:?}"
        );
    }
    for &(unit, line) in &counter_sites::NONE {
        assert!(code(unit, line).contains("ALLOC_"), "{unit} {line}");
    }
}

#[test]
fn rc1_counter_sites_still_name_source_allocations_and_native_writes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let stock = root.join("build/compilers/Wii/1.0RC1/mwcceppc.exe");
    let original = stock
        .is_file()
        .then(|| executable::Original::read(&root, "Wii_1_0RC1").unwrap());
    let pe = original.as_ref().map(|original| original.pe().unwrap());
    let check_write = |address, class, context: &dyn std::fmt::Debug| {
        if let Some(pe) = &pe {
            let mut expected = vec![0x83];
            if class == u8::MAX {
                expected.extend([0x04, 0x8d]);
            } else {
                expected.push(0x05);
            }
            let counter = 0x758278u32
                + if class == u8::MAX {
                    0
                } else {
                    u32::from(class) * 4
                };
            expected.extend(counter.to_le_bytes());
            expected.push(1);
            assert_eq!(
                pe.read(address, expected.len()).unwrap(),
                expected,
                "{context:?}"
            );
        }
    };
    let mut previous = None;
    let mut addresses = std::collections::BTreeSet::new();
    for &(unit, line, inlined, address, class, _) in wii_rc1_register_sites::WRITES {
        let key = (unit, line, inlined);
        assert!(previous.is_none_or(|prior| prior < key), "{key:?}");
        assert!(
            addresses.insert(address),
            "duplicate native site {address:#x}"
        );
        previous = Some(key);
        let source = fs::read_to_string(root.join("gc2").join(unit)).unwrap();
        let source: Vec<_> = source.lines().collect();
        assert!(source[usize::from(line) - 1].contains("ALLOC_"), "{key:?}");
        if inlined != 0 {
            assert!(source[usize::from(inlined) - 1].contains(')'), "{key:?}");
        }
        check_write(address, class, &key);
    }
    let unit = wii_rc1_register_sites::CALL_RESULT_UNIT;
    let source = fs::read_to_string(root.join("gc2").join(unit)).unwrap();
    let source: Vec<_> = source.lines().collect();
    let mut shared_writes = Vec::new();
    for &(line, class, binding, address, aggregate) in wii_rc1_register_sites::CALL_RESULT_WRITES {
        let part = match binding {
            2 => ResultPart::Single,
            3 => ResultPart::FirstWord,
            4 => ResultPart::SecondWord,
            _ => panic!("invalid call result binding"),
        };
        assert!(source[usize::from(line) - 1].contains("ALLOC_"));
        for address in std::iter::once(address).chain(aggregate) {
            if !addresses.insert(address) {
                shared_writes.push((address, class, part));
            }
            assert_eq!(call_role(address), Some((class, part)));
            check_write(address, class, &(unit, line));
        }
    }
    // Scalar float and packed aggregate returns share this FPR allocation in stock RC1.
    assert_eq!(shared_writes, [(0x5fcd3e, 3, ResultPart::Single)]);
    if let Some(pe) = pe {
        let sites = wii_rc1_register_sites::STRUCTURAL;
        for &address in &sites[..4] {
            let write = pe.read(address, 7).unwrap();
            assert_eq!(write[0], 0x89);
            assert_eq!(&write[3..], &0x758278u32.to_le_bytes());
        }
        assert_eq!(pe.read(sites[4], 5).unwrap(), [0xa3, 0x74, 0x1d, 0x75, 0]);
        assert_eq!(
            pe.read(sites[5], 8).unwrap(),
            [0x83, 0xc4, 0x50, 0x5d, 0x5f, 0x5e, 0x5b, 0xc3]
        );
    }
}

#[test]
#[ignore = "requires split originals and a counter-instrumented producer in MWCC_ORACLE_TEST_ROOT"]
fn counter_islands_preserve_all_unpatched_bytes_symbols_sizes_and_guard_sites() {
    let root =
        PathBuf::from(env::var_os("MWCC_ORACLE_TEST_ROOT").expect("set MWCC_ORACLE_TEST_ROOT"));
    for version in ["GC_1_3", "GC_1_3_2", "GC_2_7"] {
        let mut inputs = vec![];
        collect(&root.join(format!("build/{version}/obj")), &mut inputs);
        let splits = executable::read_splits(
            &fs::read_to_string(root.join(format!("config/{version}/splits.txt"))).unwrap(),
        )
        .unwrap();
        let order: BTreeMap<_, _> = splits
            .units
            .iter()
            .enumerate()
            .map(|(i, u)| (u.name.as_str(), i))
            .collect();
        let objdir = root.join(format!("build/{version}/obj"));
        inputs.sort_by_key(|(path, _)| {
            let relative = Path::new(path)
                .strip_prefix(&objdir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            *order
                .get(relative.strip_suffix(".obj").unwrap())
                .unwrap_or(&usize::MAX)
        });
        let installed = counter_probe::install(&root, version, &inputs).unwrap();
        assert_eq!(
            installed.islands,
            fs::read(root.join(format!(
                "build/{version}/oracle/compiled/rust/counter-islands.obj"
            )))
            .unwrap(),
            "current islands differ from the retained runtime proof"
        );
        let expected = match version {
            "GC_1_3" => 574,
            "GC_1_3_2" => 575,
            _ => 582,
        };
        assert_eq!(installed.sites.len(), expected);
        let materializers = installed
            .sites
            .iter()
            .filter(|s| s.operand_binding != counter_probe::OperandBinding::None)
            .collect::<Vec<_>>();
        assert_eq!(materializers.len(), 2);
        let origins = installed
            .sites
            .iter()
            .filter(|s| s.origin_binding != counter_probe::OriginBinding::None)
            .collect::<Vec<_>>();
        assert_eq!(origins.len(), 8);
        let scalar = origins
            .iter()
            .filter(|s| s.origin_binding == counter_probe::OriginBinding::ScalarArrayElement)
            .collect::<Vec<_>>();
        assert_eq!(
            scalar
                .iter()
                .map(|s| (s.offset, s.counter_class))
                .collect::<Vec<_>>(),
            [(0x332, Some(3)), (0x345, Some(4))]
        );
        let calls = origins
            .iter()
            .filter(|s| s.container == "_FunctionCalls_GenerateCall")
            .collect::<Vec<_>>();
        assert_eq!(
            calls
                .iter()
                .map(|s| (s.offset, s.counter_class))
                .collect::<Vec<_>>(),
            [
                (0x4c7, Some(3)),
                (0x514, Some(2)),
                (0x55d, Some(3)),
                (0x602, Some(4)),
                (0x612, Some(4)),
                (0x66d, Some(4))
            ]
        );
        assert_eq!(
            calls[3].origin_binding,
            counter_probe::OriginBinding::CallResultFirst
        );
        assert_eq!(
            calls[4].origin_binding,
            counter_probe::OriginBinding::CallResultSecond
        );
        assert_eq!(
            materializers[0].operand_binding,
            counter_probe::OperandBinding::SymbolAddressHigh
        );
        assert_eq!(
            materializers[1].operand_binding,
            counter_probe::OperandBinding::SymbolAddressLow
        );
        assert!(
            installed
                .sites
                .iter()
                .all(|s| s.data_link_offset == if version == "GC_2_7" { 54 } else { 56 })
        );
        let mut coverage = 0;
        for (path, bytes) in &inputs {
            let Some(new) = installed.objects.get(path) else {
                continue;
            };
            let old = Object::parse(bytes).unwrap();
            let new = Object::parse(new).unwrap();
            assert_eq!(old.sections.len(), new.sections.len());
            let mut allowed: BTreeMap<usize, Vec<std::ops::Range<usize>>> = BTreeMap::new();
            for site in &installed.sites {
                if let Some(s) = old
                    .symbols
                    .values()
                    .find(|s| s.section > 0 && s.name == site.container)
                {
                    allowed.entry(s.section as usize - 1).or_default().push(
                        (s.value + site.offset) as usize
                            ..(s.value + site.offset) as usize + site.bytes.len(),
                    );
                    coverage += 1;
                }
            }
            for (index, (a, b)) in old.sections.iter().zip(&new.sections).enumerate() {
                assert_eq!(a.name, b.name);
                assert_eq!(a.size, b.size);
                assert_eq!(a.flags, b.flags);
                for (offset, (a, b)) in a.data.iter().zip(b.data.iter()).enumerate() {
                    if !allowed
                        .get(&index)
                        .is_some_and(|ranges| ranges.iter().any(|r| r.contains(&offset)))
                    {
                        assert_eq!(a, b);
                    }
                }
            }
            for s in old.symbols.values().filter(|s| s.storage == 2) {
                let changed = new.symbols.values().find(|n| n.name == s.name).unwrap();
                assert_eq!((s.section, s.value), (changed.section, changed.value));
            }
        }
        assert_eq!(coverage, expected);
        for site in [&installed.sites[0], scalar[0], calls[4]] {
            let mut locations = None;
            for (index, (_, bytes)) in inputs.iter().enumerate() {
                let old = Object::parse(bytes).unwrap();
                if let Some(s) = old
                    .symbols
                    .values()
                    .find(|s| s.section > 0 && s.name == site.container)
                {
                    let start =
                        old.sections[s.section as usize - 1].raw_offset as usize + s.value as usize;
                    locations = Some((index, start, start + site.offset as usize));
                    break;
                }
            }
            let (index, start, at) = locations.unwrap();
            for position in [at, start, at + site.field.unwrap()] {
                let mut damaged = inputs.clone();
                damaged[index].1[position] ^= 1;
                assert!(counter_probe::install(&root, version, &damaged).is_err());
            }
        }
        for (name, offset) in [
            ("_fn_00460780", 0x129),
            ("_fn_004601f0", 0x30f),
            ("_create_temp_object", 0x22),
        ] {
            let (index, position) = inputs
                .iter()
                .enumerate()
                .find_map(|(index, (_, bytes))| {
                    let object = Object::parse(bytes).unwrap();
                    let symbol = object
                        .symbols
                        .values()
                        .find(|s| s.section > 0 && s.name == name)?;
                    Some((
                        index,
                        object.sections[symbol.section as usize - 1].raw_offset as usize
                            + symbol.value as usize
                            + offset,
                    ))
                })
                .unwrap();
            let mut damaged = inputs.clone();
            damaged[index].1[position] ^= 1;
            assert!(
                counter_probe::install(&root, version, &damaged).is_err(),
                "modified scalarization helper admitted: {name}"
            );
            let object = Object::parse(&inputs[index].1).unwrap();
            let helper = object
                .symbols
                .values()
                .find(|s| s.section > 0 && s.name == name)
                .unwrap();
            let section = &object.sections[helper.section as usize - 1];
            let length = match name {
                "_fn_00460780" => 0x3a2,
                "_fn_004601f0" => 0x3fc,
                _ => 0x76,
            };
            let (relocation_index, relocation) = section
                .relocations
                .iter()
                .enumerate()
                .find(|(_, r)| {
                    r.kind == 20
                        && (helper.value..helper.value + length).contains(&r.offset)
                        && object.symbols[&r.symbol].section == 0
                })
                .unwrap();
            let target = &object.symbols[&relocation.symbol];
            let replacement = object
                .symbols
                .iter()
                .find(|(id, s)| {
                    **id != relocation.symbol
                        && s.storage == target.storage
                        && s.section == target.section
                        && s.name != target.name
                        && s.auxiliary.is_empty()
                })
                .unwrap()
                .0;
            let relocation_symbol = section.relocation_offset as usize + relocation_index * 10 + 4;
            let addend = section.raw_offset as usize + relocation.offset as usize;
            for (label, position, replacement) in [
                ("retarget", relocation_symbol, replacement.to_le_bytes()),
                ("addend", addend, 1u32.to_le_bytes()),
                ("symbol value", target.offset + 8, 1u32.to_le_bytes()),
            ] {
                let mut damaged = inputs.clone();
                damaged[index].1[position..position + 4].copy_from_slice(&replacement);
                let error = counter_probe::install(&root, version, &damaged).unwrap_err();
                assert!(
                    error.to_string().contains("relocation identity guard"),
                    "{version} {name} {label} did not fail its identity guard: {error:#}"
                );
            }
        }
    }
}
