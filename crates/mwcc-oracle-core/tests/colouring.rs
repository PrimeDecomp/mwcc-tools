use mwcc_oracle_core::{
    colouring::{
        Edit, edited, final_colours,
        search::{self, Options, Problem},
        select,
    },
    python_random::Random,
    trace::{Node, Round},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};
fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/colouring")
        .join(name);
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn mixed_random_operations_match_cpython_across_twists() {
    for case in fixture("random.json").as_array().unwrap() {
        let seed = case["seed"].as_str().unwrap();
        let mut random = Random::new(seed).unwrap();
        for operation in case["operations"].as_array().unwrap() {
            assert_eq!(
                random.random().to_bits(),
                operation["random_bits"].as_u64().unwrap(),
                "seed {seed}"
            );
            for (n, expected) in [1, 2, 3, 16, 29, 65537]
                .into_iter()
                .zip(operation["below"].as_array().unwrap())
            {
                assert_eq!(random.below(n).unwrap() as u64, expected.as_u64().unwrap());
            }
            for (n, key) in [(21, "sample_small"), (23, "sample_large")] {
                assert_eq!(
                    serde_json::to_value(random.sample_two(n).unwrap()).unwrap(),
                    operation[key]
                );
            }
            for (width, expected) in [0, 1, 31, 32, 33, 64]
                .into_iter()
                .zip(operation["bits"].as_array().unwrap())
            {
                assert_eq!(random.bits(width).unwrap(), expected.as_u64().unwrap());
            }
        }
    }
}

fn force_case(case: &Value) -> (Round, BTreeMap<u32, i32>, String, u32) {
    (
        serde_json::from_value(case["round"].clone()).unwrap(),
        serde_json::from_value(case["targets"].clone()).unwrap(),
        case["class"].as_str().unwrap().into(),
        case["count"].as_u64().unwrap() as u32,
    )
}

/// A colouring traced from GC 1.3.2 (The Wind Waker), with the compiler's own colours as the targets, so its order is
/// already right. Ordering every node with a non-volatile target by target moves sharers of a claimed register
/// earlier, where fewer neighbours are coloured, and some take a volatile register. Ordering only the claimers
/// changes nothing on a right order, as select claims from the highest register down.
#[test]
fn force_is_exact_on_the_compilers_own_colours() {
    for case in fixture("force.json").as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let (round, targets, class, count) = force_case(case);
        let problem = Problem::new(&round, &class, Some(count), targets).unwrap();
        assert!(problem.base.wrong.is_empty(), "replay {name}");
        assert!(!coloured(&problem, &search::by_target(&problem)), "{name}");
        assert_eq!(
            search::by_claimer(&problem),
            problem.base.replay.order,
            "{name}"
        );
        let forced = search::force(&problem).unwrap();
        assert!(forced.exact, "force {name}: still wrong {:?}", forced.wrong);
    }
}

/// Renumbered copies of the fixture: each colourable node numbered just after each other one, keeping the original
/// colours as the targets. The targets are reachable (by the original numbering) and the order is wrong. Force is
/// exact on few of them, as it reorders only the nodes with non-volatile targets; ordering them by target alone, on
/// none.
#[test]
fn force_on_renumbered_copies_of_the_compilers_own_colours() {
    for case in fixture("force.json").as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let (round, targets, class, count) = force_case(case);
        let nodes: Vec<_> = round.order.iter().map(|(v, _)| *v).collect();
        let (mut cases, mut by_target, mut exact) = (0, 0, 0);
        let mut seen = BTreeSet::new();
        for node in &nodes {
            for anchor in &nodes {
                if node == anchor {
                    continue;
                }
                let edit = Edit::Move {
                    node: *node,
                    after: true,
                    anchor: *anchor,
                };
                let (graph, rename) = edited(&round, &[edit]).unwrap();
                if rename.is_empty() || !seen.insert(rename.clone().into_iter().collect::<Vec<_>>())
                {
                    continue;
                }
                let name = |v: u32| rename.get(&v).copied().unwrap_or(v);
                let targets = targets.iter().map(|(v, c)| (name(*v), *c)).collect();
                let problem = Problem::new(&graph, &class, Some(count), targets).unwrap();
                if problem.base.wrong.is_empty() {
                    continue;
                }
                cases += 1;
                let forced = search::force(&problem).unwrap();
                exact += usize::from(forced.exact);
                by_target += usize::from(coloured(&problem, &search::by_target(&problem)));
            }
        }
        assert_eq!((cases, by_target, exact), (1311, 0, 29), "{name}");
    }
}

/// Whether ORDER gives PROBLEM's targets.
fn coloured(problem: &Problem<'_>, order: &[u32]) -> bool {
    let mut result = select(problem.round, order, &problem.used, problem.class).unwrap();
    final_colours(problem.round, &mut result.colour);
    result.spilled.is_empty()
        && problem
            .targets
            .iter()
            .all(|(v, t)| result.colour.get(v) == Some(t))
}

/// A graph of nodes 32 to LAST, all interfering with r0 and r3 (the volatile registers, so none is free) and with
/// each other but for the pairs APART. Every degree is below k, so the colouring order is from LAST down to 32.
fn small_graph(last: u32, apart: &[(u32, u32)]) -> Round {
    let mut round = Round {
        class: 4,
        k: 8,
        start: 32,
        count: last + 1,
        mask: Some(9),
        ..Default::default()
    };
    for v in 32..=last {
        let neighbors: Vec<u32> = [0, 3]
            .into_iter()
            .chain(32..=last)
            .filter(|n| *n != v && !apart.contains(&(v, *n)) && !apart.contains(&(*n, v)))
            .collect();
        round.nodes.insert(
            v,
            Node {
                pointer: format!("{v:x}"),
                degree: neighbors.len() as i32,
                flags: 0,
                color: -1,
                neighbors,
            },
        );
    }
    round
}

/// A claimer moved to a later place passes the sharers of its register in between, which must then follow it. In
/// the order `[35, 34, 33, 32]`, 35 and 34 target r29 (they don't interfere), 33 r30 and 32 r31. With only the
/// claimers ordered and 34 left in place, 34 comes before 35 and claims r30.
#[test]
fn force_colours_a_sharer_after_its_claimer() {
    let round = small_graph(35, &[(34, 35)]);
    let targets = BTreeMap::from([(32, 31), (33, 30), (34, 29), (35, 29)]);
    let problem = Problem::new(&round, "GPR", None, targets).unwrap();
    assert_eq!(problem.base.replay.order, [35, 34, 33, 32]);
    assert!(!problem.base.wrong.is_empty());
    let order = search::by_claimer(&problem);
    assert_eq!(order, [32, 33, 35, 34]);
    assert!(coloured(&problem, &order));
    assert!(search::force(&problem).unwrap().exact);
}

/// A sharer left after the next claim can take that lower register, if no neighbour holds it. In the order
/// `[34, 33, 32]`, 34 and 32 target r31 and 33 r30; 32 interferes with neither. Ordering only the claimers changes
/// nothing, and 32 takes r30; ordering every node with a non-volatile target puts 32 before 33's claim.
#[test]
fn force_colours_a_sharer_before_the_next_claim() {
    let round = small_graph(34, &[(32, 33), (32, 34)]);
    let targets = BTreeMap::from([(32, 31), (33, 30), (34, 31)]);
    let problem = Problem::new(&round, "GPR", None, targets).unwrap();
    assert_eq!(problem.base.replay.order, [34, 33, 32]);
    assert!(!problem.base.wrong.is_empty());
    assert!(!coloured(&problem, &search::by_claimer(&problem)));
    let order = search::by_target(&problem);
    assert_eq!(order, [34, 32, 33]);
    assert!(coloured(&problem, &order));
    assert!(search::force(&problem).unwrap().exact);
}

#[test]
fn seeded_search_force_and_tightening_match_python() {
    for case in fixture("search.json").as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let round: Round = serde_json::from_value(case["round"].clone()).unwrap();
        let targets: BTreeMap<u32, i32> = serde_json::from_value(case["targets"].clone()).unwrap();
        let problem = Problem::new(&round, "GPR", None, targets).unwrap();
        assert_eq!(
            serde_json::to_value(search::force(&problem).unwrap()).unwrap(),
            case["force"],
            "force {name}"
        );
        let o = &case["options"];
        let options = Options {
            kinds: serde_json::from_value(o["kinds"].clone()).unwrap(),
            iterations: o["iterations"].as_u64().unwrap() as usize,
            seed: o["seed"].as_str().unwrap().into(),
            restarts: o["restarts"].as_u64().unwrap() as usize,
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(search::search(&problem, &options).unwrap()).unwrap(),
            case["search"],
            "search {name}"
        );
    }
}

#[test]
fn decoder_and_instruction_masks_match_python() {
    use mwcc_oracle_core::{colouring::target, ppc};
    for case in fixture("decoder.json").as_array().unwrap() {
        let word = case["word"].as_u64().unwrap() as u32;
        assert_eq!(
            serde_json::to_value(target::register_fields(word)).unwrap(),
            case["fields"],
            "fields {word:08x}"
        );
        assert_eq!(
            target::shape(word) as u64,
            case["shape"].as_u64().unwrap(),
            "shape {word:08x}"
        );
        assert_eq!(
            ppc::instruction_token(word) as u64,
            case["token"].as_u64().unwrap(),
            "token {word:08x}"
        );
        assert_eq!(
            serde_json::to_value(ppc::r1_offset(word)).unwrap(),
            case["r1_offset"],
            "offset {word:08x}"
        );
    }
}

fn saved(id: &str) -> (mwcc_oracle_core::trace::Trace, Vec<u8>) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/oracle");
    (
        mwcc_oracle_core::trace::parse(
            &fs::read_to_string(root.join(format!("{id}.trace"))).unwrap(),
        )
        .unwrap(),
        fs::read(root.join(format!("{id}.o"))).unwrap(),
    )
}

#[test]
fn target_pairing_and_conflicts_match_python() {
    use mwcc_oracle_core::{colouring::target, ppc};
    let mut cache = BTreeMap::new();
    for case in fixture("targets.json").as_array().unwrap() {
        let id = case["case"].as_str().unwrap();
        let (trace, object) = cache.entry(id.to_owned()).or_insert_with(|| saved(id));
        let index = case["allocation"].as_u64().unwrap() as usize;
        let allocation = &trace.allocations[index];
        let words = ppc::function_words(object, &allocation.before.link)
            .unwrap()
            .unwrap();
        let wants = serde_json::from_value(case["wants"].clone()).unwrap();
        let theirs: Vec<u32> = serde_json::from_value(case["words"].clone()).unwrap();
        let actual = target::derive(
            allocation,
            &words,
            &theirs,
            case["class"].as_str().unwrap(),
            &wants,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            case["expected"],
            "{id} index {index} {} {}",
            case["class"],
            case["variant"]
        );
    }
}

#[test]
fn remapping_and_graph_changes_match_python() {
    use mwcc_oracle_core::{colouring::target, version::Version};
    let mut cache = BTreeMap::new();
    for case in fixture("remaps.json").as_array().unwrap() {
        let first = case["first"].as_str().unwrap();
        let second = case["second"].as_str().unwrap();
        let index = case["allocation"].as_u64().unwrap() as usize;
        cache
            .entry(first.to_owned())
            .or_insert_with(|| saved(first));
        cache
            .entry(second.to_owned())
            .or_insert_with(|| saved(second));
        let a = &cache[first].0.allocations[index];
        let b = &cache[second].0.allocations[index];
        let actual = target::remap(a, b, Version::Gc27)
            .json(a, b, case["class"].as_str().unwrap())
            .unwrap();
        assert_eq!(actual, case["expected"], "{first}/{second}/{index}");
    }
}
