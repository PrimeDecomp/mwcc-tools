use mwcc_mutation::{Code, Family, Generation, SkipReason, Spec, generate};

fn generate_for(
    source: &str,
    function: &str,
    families: Vec<Family>,
    depth: u8,
    alternate_spellings: bool,
) -> Generation {
    generate(
        &Code::new(source),
        &Spec {
            function: function.into(),
            families,
            depth,
            alternate_spellings,
        },
        None,
    )
    .unwrap()
}

fn texts(source: &str, generated: &Generation) -> Vec<String> {
    let source = Code::new(source);
    generated
        .candidates
        .iter()
        .map(|candidate| candidate.variant.apply(&source.text))
        .collect()
}

#[test]
fn rereads_of_members_dereferences_accesses_and_arguments() {
    let source = concat!(
        "void A::f() {\n",
        "    Object& light = *mLight;\n",
        "    light.Fire();\n",
        "    use(light);\n",
        "    x = &light.Get(1);\n",
        "    y = &light.member;\n",
        "    Object* const pointer = &this->light;\n",
        "    pointer->Fire();\n",
        "    int cached = values[index];\n",
        "    int fresh = source.member;\n",
        "    store(fresh);\n",
        "    use(cached);\n",
        "}\n",
    );
    let generated = generate_for(source, "A::f", vec![Family::Reread], 1, false);
    let output = texts(source, &generated);
    for expected in [
        "mLight->Fire();",
        "use(*mLight);",
        "&mLight->Get(1);",
        "this->light.Fire();",
        "use(values[index]);",
        "store(source.member);",
    ] {
        assert_eq!(
            output.iter().filter(|text| text.contains(expected)).count(),
            1,
            "{expected}\n{output:#?}"
        );
    }
    assert_eq!(generated.generated, 6);
    assert!(generated.skipped.iter().any(|skip| {
        skip.local.as_deref() == Some("light") && skip.reason == SkipReason::AddressTaken
    }));
    let all = generate_for(source, "f", vec![Family::Reread], 1, true);
    assert!(
        texts(source, &all)
            .iter()
            .any(|text| text.contains("(*mLight).Fire();"))
    );
    let between = generated
        .candidates
        .iter()
        .find(|c| c.name.contains(":light:expression-"))
        .unwrap();
    assert!(between.tags[0].may_change_meaning);
}

#[test]
fn reuse_and_the_four_declaration_families() {
    let source = concat!(
        "int f() {\n",
        "    int number = obj.value;\n",
        "    int other = obj.second;\n",
        "    consume(number);\n",
        "    int once = obj.third;\n",
        "    consume(once);\n",
        "    return obj.value + obj.second;\n",
        "}\n",
    );
    let families = vec![
        Family::Reuse,
        Family::DeclarationVariants,
        Family::SplitInitializer,
        Family::InlineLocal,
        Family::DeclarationOrder,
    ];
    let generated = generate_for(source, "f", families.clone(), 1, false);
    for family in families {
        assert!(
            generated
                .candidates
                .iter()
                .any(|c| c.tags[0].family == family),
            "{family:?}"
        );
    }
    let output = texts(source, &generated);
    for expected in [
        "return number + obj.second;",
        "unsigned int number = obj.value;",
        "int number;\n    number = obj.value;",
        "consume(obj.third);",
        "int other = obj.second;\n    int number = obj.value;",
    ] {
        assert!(
            output.iter().any(|text| text.contains(expected)),
            "{expected}"
        );
    }
}

#[test]
fn overloads_and_nested_templates() {
    let source = concat!(
        "namespace example {\n",
        "void A::f(int param) { int value = obj.some(); use(value); }\n",
        "void A::f(const Vec<Vec<int>>& param) { int value = obj.some<Vec<Vec<int>>>(); use(value); }\n",
        "void B::f() { int value = obj.other; use(value); }\n",
        "}\n",
    );
    let spec = |function: &str| Spec {
        function: function.into(),
        families: vec![Family::Reread],
        depth: 1,
        alternate_spellings: false,
    };
    for query in ["f", "A::f", "example::A::f"] {
        assert!(
            format!(
                "{:#}",
                generate(&Code::new(source), &spec(query), None)
                    .err()
                    .unwrap()
            )
            .contains("ambiguous")
        );
    }
    let chosen = generate_for(
        source,
        "example::A::f(const Vec<Vec<int> >&)",
        vec![Family::Reread],
        1,
        false,
    );
    assert_eq!(chosen.generated, 1);
    assert!(texts(source, &chosen)[0].contains("use(obj.some<Vec<Vec<int>>>());"));
    let chosen = generate_for(source, "B::f", vec![Family::Reread], 1, false);
    assert!(texts(source, &chosen)[0].contains("use(obj.other);"));
}

#[test]
fn unsafe_or_ambiguous_source_is_reported() {
    let source = concat!(
        "#define touch(n) \\\n",
        "    consume(n)\n",
        "void f() {\n",
        "    int step = *p++;\n",
        "    int assignment = (p = q)->v;\n",
        "    Object* alloc = new Object();\n",
        "    int arithmetic = p->x + 1;\n",
        "    int copy = p->x;\n",
        "    copy = 0;\n",
        "    ++copy;\n",
        "    g(&(copy));\n",
        "    touch(copy);\n",
        "    UNKNOWN(copy);\n",
        "    int shadow = p->x;\n",
        "    { int shadow = q->x; use(shadow); }\n",
        "    use(shadow);\n",
        "    use(copy);\n",
        "}\n",
    );
    let generated = generate_for(source, "f", vec![Family::Reread], 1, false);
    for reason in [
        SkipReason::Macro,
        SkipReason::ShadowedOrRedeclared,
        SkipReason::IncrementOrDecrementInitializer,
        SkipReason::AssignmentInitializer,
        SkipReason::NewInitializer,
        SkipReason::UnsupportedInitializer,
        SkipReason::Write,
        SkipReason::AddressTaken,
    ] {
        assert!(
            generated.skipped.iter().any(|skip| skip.reason == reason),
            "{reason:?}: {:?}",
            generated.skipped
        );
    }
    assert_eq!(generated.generated, 1, "{:?}", generated.candidates);
    assert!(texts(source, &generated)[0].contains("use(p->x);"));
    let conditional = generate_for(
        "void f() {\n#if SOME\n int x = p->v;\n#endif\n use(x);\n}\n",
        "f",
        vec![Family::Reread],
        1,
        false,
    );
    assert_eq!(conditional.generated, 0);
    assert!(
        conditional
            .skipped
            .iter()
            .all(|skip| skip.reason == SkipReason::ConditionalCompilation)
    );
    assert_eq!(conditional.skipped.len(), 2);
    let split_braces = generate_for(
        "void f() {\n#if A\n if (a) {\n#else\n if (b) {\n#endif\n int x = *p; use(x);\n }\n}\n",
        "f",
        vec![Family::Reread],
        1,
        false,
    );
    assert_eq!(split_braces.generated, 0);
    assert_eq!(split_braces.skipped.len(), 3);
    assert!(
        split_braces
            .skipped
            .iter()
            .all(|skip| skip.reason == SkipReason::ConditionalCompilation)
    );
}

#[test]
fn disjoint_pairs_follow_singles_and_prioritize_rereads() {
    let source = "int f() {\n    int x = src.member;\n    int y = src.other;\n    consume(x);\n    consume(y);\n}\n";
    let families = vec![
        Family::Reread,
        Family::DeclarationVariants,
        Family::InlineLocal,
    ];
    let first = generate_for(source, "f", families.clone(), 1, false);
    let second = generate_for(source, "f", families, 2, false);
    let count = first.candidates.len();
    let names = |r: &Generation| {
        r.candidates
            .iter()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&first), names(&second)[..count]);
    assert!(second.overlapping_pairs > 0);
    let pairs = &second.candidates[count..];
    let first_ordinary = pairs
        .iter()
        .position(|c| c.tags.iter().all(|t| t.family != Family::Reread))
        .unwrap();
    assert!(first_ordinary > 0);
    assert!(
        pairs[first_ordinary..]
            .iter()
            .all(|c| c.tags.iter().all(|t| t.family != Family::Reread))
    );
    let spec = Spec {
        function: "f".into(),
        families: vec![
            Family::Reread,
            Family::DeclarationVariants,
            Family::InlineLocal,
        ],
        depth: 2,
        alternate_spellings: false,
    };
    let limited = generate(&Code::new(source), &spec, Some(count + 1)).unwrap();
    assert_eq!(limited.generated, second.generated);
    assert_eq!(names(&limited), names(&second)[..count + 1]);
}

#[test]
fn directives_shadowing_and_expression_precedence() {
    let source = concat!(
        "void f() {\n",
        "    /*\n#if COMMENT\n    */\n",
        "    int cached = *ptr;\n",
        "    Object* item = *objects;\n",
        "    { int a = 0, cached = 0; use(cached); }\n",
        "    use(cached);\n",
        "    use(item[0]);\n",
        "}\n",
    );
    let r = generate_for(source, "f", vec![Family::Reread], 1, false);
    assert_eq!(r.generated, 1, "{:?}", r.candidates);
    assert!(r.skipped.iter().any(|skip| {
        skip.local.as_deref() == Some("cached") && skip.reason == SkipReason::ShadowedOrRedeclared
    }));
    assert!(texts(source, &r)[0].contains("use((*objects)[0]);"));
    let conditional = generate_for(
        "void f() {\n /* leading comment */ #if A || \\\n B\n int item = *ptr;\n #endif\n use(item);\n}\n",
        "f",
        vec![Family::Reread],
        1,
        false,
    );
    assert_eq!(conditional.generated, 0);
    assert_eq!(
        conditional.skipped[0].reason,
        SkipReason::ConditionalCompilation
    );
    let modern = generate_for(
        "void f() { int x = *p; use(x); call([&x]() { use(x); }); }\n",
        "f",
        vec![Family::Reread],
        1,
        false,
    );
    assert_eq!(modern.generated, 0);
    assert_eq!(modern.skipped[0].reason, SkipReason::UnsupportedSyntax);
}
