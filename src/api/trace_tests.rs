use super::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use serde_json::{Value, json};

// Each person reads the amount of their own household. A member output
// requested at h evaluates everyone, including the people who belong to k.
fn request(incomes: &[i64], outputs: &[&[&str]]) -> ExecutionRequest {
    let interval = json!({"start": "2026-01-01", "end": "2026-01-31"});
    let input = |name: &str, kind: &str, id: &str, value: i64| {
        json!({"name": name, "entity": kind, "entity_id": id, "interval": interval,
               "value": {"kind": "integer", "value": value}})
    };
    let mut inputs = vec![
        input("base", "Household", "h", 10),
        input("base", "Household", "k", 20),
    ];
    let mut relations = Vec::new();
    for (i, income) in incomes.iter().enumerate() {
        let id = format!("p{i}");
        inputs.push(input("pay", "Person", &id, *income));
        let household = if i % 2 == 0 { "h" } else { "k" };
        relations.push(json!({"name": "member", "tuple": [id, household], "interval": interval}));
    }
    let sum = |current: usize, related: usize, name: &str| {
        json!({"kind": "sum_related", "relation": "member", "current_slot": current,
               "related_slot": related, "value": {"kind": "derived", "name": name}})
    };
    let queries = outputs
        .iter()
        .map(|names| {
            json!({
                "entity_id": "h", "outputs": names,
                "period": {"period_kind": "month", "start": "2026-01-01", "end": "2026-01-31"}
            })
        })
        .collect::<Vec<_>>();
    serde_json::from_value(json!({
        "mode": "explain", "dataset": {"inputs": inputs, "relations": relations},
        "queries": queries,
        "program": {
            "relations": [{"name": "member", "arity": 2, "slot_entities": ["Person", "Household"]}],
            "derived": [
                {"name": "amount", "entity": "Household", "dtype": "integer", "unit": null,
                 "semantics": "scalar", "expr": {"kind": "input", "name": "base"}},
                {"name": "income", "entity": "Person", "dtype": "integer", "unit": null,
                 "semantics": "scalar", "expr": {"kind": "input", "name": "pay"}},
                {"name": "member_amount", "entity": "Person", "dtype": "decimal", "unit": null,
                 "semantics": "scalar", "expr": sum(0, 1, "amount")},
                {"name": "positive", "entity": "Person", "dtype": "judgment", "unit": null,
                 "semantics": "judgment", "expr": {"kind": "comparison", "op": "gt",
                    "left": {"kind": "derived", "name": "income"},
                    "right": {"kind": "literal", "value": {"kind": "integer", "value": 0}}}},
                {"name": "total", "entity": "Household", "dtype": "decimal", "unit": null,
                 "semantics": "scalar", "expr": sum(1, 0, "income")}
            ]
        }
    }))
    .unwrap()
}

#[test]
fn a_member_output_reaches_the_query_household_even_without_an_ordinary_output() {
    let batch = request(&[3, 4], &[&["total"], &["member_amount"]]);
    let alone = execute_request(request(&[3, 4], &[&["member_amount"]])).unwrap();
    let result = &alone.results[0];
    assert!(result.outputs.is_empty());
    assert_eq!(result.trace.keys().collect::<Vec<_>>(), ["amount"]);
    let members = &result.instance_trace["member_amount"];
    assert_eq!(members.len(), 2);
    assert_eq!(json!(members["p0"])["dependencies"], json!(["amount"]));
    assert_eq!(
        json!(members["p1"])["dependencies"],
        json!(["amount@entity:6b"])
    );
    assert_eq!(
        json!(execute_request(batch).unwrap().results[1]),
        json!(result)
    );
}

// Main's single-query projection for this fixture. Start a fresh engine,
// take every cached node at h and its dependencies, then look up each
// requested member at its own id. Do not use the API's query root selection.
fn fresh_result(request: &ExecutionRequest, query: &ExecutionQuery) -> Value {
    let program = request.program.to_program().unwrap();
    let data = request.dataset.to_dataset().unwrap();
    let mut engine = Engine::new(&program, &data);
    let period = query.period.to_model().unwrap();
    let mut outputs = BTreeMap::new();
    let mut members = Vec::new();
    for name in &query.outputs {
        if name == "total" {
            let value = engine.evaluate_scalar(name, "h", &period).unwrap();
            outputs.insert(
                name.clone(),
                OutputValue::Scalar {
                    name: name.clone(),
                    id: None,
                    dtype: DTypeSpec::Decimal,
                    unit: None,
                    value: ScalarValueSpec::from_model(value),
                },
            );
            continue;
        }
        for record in &request.dataset.relations {
            let id = &record.tuple[0];
            if name == "positive" {
                engine.evaluate_judgment(name, id, &period).unwrap();
            } else {
                engine.evaluate_scalar(name, id, &period).unwrap();
            }
            members.push((name, id));
        }
    }
    let mut trace = BTreeMap::new();
    let mut instance_trace = InstanceTrace::new();
    for instance in engine.evaluated_trace_instances(&period, "h") {
        let node = trace_node(&program, &engine, &instance, "h", &period).unwrap();
        if instance.key.entity_id != "h" {
            instance_trace
                .entry(instance.key.derived.clone())
                .or_default()
                .insert(instance.key.entity_id.clone(), node.clone());
        }
        trace.insert(trace_instance_key(&program, &instance.key, "h"), node);
    }
    for (name, id) in members {
        let instance = engine
            .evaluated_trace_instances(&period, id)
            .into_iter()
            .find(|instance| instance.key.derived == *name && instance.key.entity_id == *id)
            .unwrap();
        instance_trace.entry(name.clone()).or_default().insert(
            id.clone(),
            trace_node(&program, &engine, &instance, "h", &period).unwrap(),
        );
    }
    json!(QueryResult {
        entity_id: "h".into(),
        period: query.period.clone(),
        assessment_date: None,
        outputs,
        trace,
        instance_trace,
        undetermined_instances: BTreeMap::new(),
    })
}

#[test]
fn member_results_match_fresh_entity_traces_alone_and_in_either_order() {
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 128,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[94; 32]),
    );
    let case = (
        prop::collection::vec(-10_i64..20, 2..9),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    );
    runner
        .run(&case, |(incomes, aggregate, also_income, repeat_member)| {
            let mut first = vec!["member_amount"];
            if aggregate {
                first.push("total");
            }
            let mut second = vec!["positive"];
            if also_income {
                second.push("income");
            }
            if repeat_member {
                second.push("member_amount");
            }
            let mut batch = request(&incomes, &[&first, &second]);
            let mut expected = Vec::new();
            for query in &batch.queries {
                let mut alone = batch.clone();
                alone.queries = vec![query.clone()];
                let result = execute_request(alone).unwrap();
                prop_assert_eq!(json!(result.results[0]), fresh_result(&batch, query));
                expected.push(json!(result.results[0]));
            }
            for _ in 0..2 {
                prop_assert_eq!(
                    json!(execute_request(batch.clone()).unwrap().results),
                    json!(expected)
                );
                batch.queries.reverse();
                expected.reverse();
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn a_missing_member_keeps_only_completed_household_nodes_even_when_deferred() {
    // Household h lacks the input, or the child that gives it.
    let input = json!({"kind": "input", "name": "extra"});
    missing_member_trace(input.clone());
    missing_member_trace(json!({"kind": "single_related", "relation": "child_of",
        "current_slot": 1, "related_slot": 0, "value": input}));
}

fn missing_member_trace(lacking: Value) {
    let mut batch = request(&[3, 4], &[&["total"], &["eligible_count"]]);
    // Only k has the extra input. The predicate for p0 finishes amount(h)
    // before checked(h) fails. The predicate for p1 succeeds at k.
    let mut extra = batch.dataset.inputs[1].clone();
    extra.name = "extra".into();
    batch.dataset.inputs.push(extra.clone());
    extra.entity = "Child".into();
    extra.entity_id = "c".into();
    batch.dataset.inputs.push(extra);
    let mut child = batch.dataset.relations[1].clone();
    child.name = "child_of".into();
    child.tuple = vec!["c".into(), "k".into()];
    batch.dataset.relations.push(child);
    let kinds = json!({"name": "child_of", "arity": 2, "slot_entities": ["Child", "Household"]});
    let child_of = serde_json::from_value(kinds).unwrap();
    batch.program.relations.push(child_of);
    batch.program.relations.push(serde_json::from_value(json!({
        "name": "eligible", "arity": 2, "slot_entities": ["Person", "Household"],
        "derivation": {"source_relation": "member", "current_slot": 0, "related_slot": 1,
            "slot_entities": ["Person", "Household"], "predicate": {
                "kind": "comparison", "op": "gt", "left": {"kind": "derived", "name": "checked"},
                "right": {"kind": "literal", "value": {"kind": "integer", "value": 0}}
            }}
    })).unwrap());
    for rule in [
        json!({"name": "checked", "entity": "Household", "dtype": "decimal", "unit": null,
            "semantics": "scalar", "expr": {"kind": "add", "items": [
                {"kind": "derived", "name": "amount"}, lacking]}}),
        json!({"name": "eligible_count", "entity": "Person", "dtype": "integer", "unit": null,
            "semantics": "scalar", "expr": {"kind": "count_related", "relation": "eligible",
                "current_slot": 0, "related_slot": 1}}),
    ] {
        batch
            .program
            .derived
            .push(serde_json::from_value(rule).unwrap());
    }
    for depth in [usize::MAX, 1] {
        crate::depth::with_suspend_depth(depth, || {
            let mut alone = batch.clone();
            alone.queries.remove(0);
            let response = execute_request(alone).unwrap();
            let result = &response.results[0];
            assert!(result.outputs.is_empty());
            assert_eq!(result.trace.keys().collect::<Vec<_>>(), ["amount"]);
            assert_eq!(result.instance_trace.len(), 1);
            let answers = &result.instance_trace["eligible_count"];
            assert_eq!(answers.keys().collect::<Vec<_>>(), ["p1"]);
            assert_eq!(
                json!(execute_request(batch.clone()).unwrap().results[1]),
                json!(result)
            );
        });
    }
}

#[test]
fn household_members_cite_only_the_admitting_provision() {
    // Even-numbered people live in h. p0 qualifies under both provisions,
    // p2 only under the second, and p4 under neither.
    let mut batch = request(&[2, 0, 1, 0, 0], &[&["size"], &["has_members"]]);
    for (name, threshold, section) in [("first", 1, "a"), ("second", 0, "b"), ("third", 2, "c")] {
        batch.program.derived.push(
            serde_json::from_value(json!({
                "name": name, "entity": "Person", "dtype": "judgment", "unit": null,
                "source": format!("Section {section}"),
                "source_url": format!("https://example.org/{section}"),
                "corpus_citation_path": format!("us/statute/{section}"),
                "semantics": "judgment", "expr": {"kind": "comparison", "op": "gt",
                    "left": {"kind": "input", "name": "pay"},
                    "right": {"kind": "literal", "value": {"kind": "integer", "value": threshold}}}
            }))
            .unwrap(),
        );
    }
    batch.program.relations.push(
        serde_json::from_value(json!({
            "name": "eligible", "arity": 2, "slot_entities": ["Person", "Household"],
            "derivation": {"source_relation": "member", "current_slot": 1, "related_slot": 0,
                "slot_entities": ["Person", "Household"], "predicate": {"kind": "or", "items": [
                    {"kind": "derived", "name": "first"},
                    {"kind": "role_derived", "term": "candidate", "name": "second"}
                ]}}
        }))
        .unwrap(),
    );
    let count = json!({"kind": "count_related", "relation": "eligible",
        "current_slot": 1, "related_slot": 0});
    for rule in [
        json!({"name": "size", "entity": "Household", "dtype": "integer", "unit": null,
            "semantics": "scalar", "expr": count}),
        json!({"name": "has_members", "entity": "Household", "dtype": "judgment", "unit": null,
            "semantics": "judgment", "expr": {"kind": "comparison", "op": "gt", "left": count,
                "right": {"kind": "literal", "value": {"kind": "integer", "value": 0}}}}),
    ] {
        batch
            .program
            .derived
            .push(serde_json::from_value(rule).unwrap());
    }
    let mut fast = batch.clone();
    fast.mode = ExecutionMode::Fast;
    let fast = execute_request(fast).unwrap();
    for result in &fast.results {
        assert!(result.trace.is_empty());
    }
    for depth in [usize::MAX, 1] {
        let response =
            crate::depth::with_suspend_depth(depth, || execute_request(batch.clone())).unwrap();
        let results = json!(response.results);
        assert_eq!(results[0]["outputs"]["size"]["value"]["value"], 2);
        for (index, name) in ["size", "has_members"].iter().enumerate() {
            assert_eq!(
                results[index]["outputs"],
                json!(fast.results[index].outputs)
            );
            let node = &results[index]["trace"][name];
            let expected =
                [("p0", "first", "a"), ("p2", "second", "b")].map(|(member, rule, section)| {
                    json!({"relation": "eligible", "anchor_id": "h", "member_id": member,
                    "rules": [{"rule": rule, "entity_id": member,
                        "source": format!("Section {section}"),
                        "source_url": format!("https://example.org/{section}"),
                        "corpus_citation_path": format!("us/statute/{section}")}]})
                });
            assert_eq!(node["relation_members"], json!(expected), "{node}");
        }
    }

    // Each predicate filters the same people. An atom and a membership test
    // over `eligible` take over the rules that admitted the member there. A
    // rule under `not` and a failed alternative of `exactly_one` admit nobody.
    let named = |name: &str| json!({"kind": "derived", "name": name});
    let not = |item: Value| json!({"kind": "not", "item": item});
    let through_eligible = json!({"p0": ["first"], "p2": ["second"]});
    let second_only = json!({"p2": ["second"]});
    for (predicate, expected) in [
        (
            json!({"kind": "relation_atom", "relation": "eligible",
                "terms": ["candidate", "anchor"]}),
            &through_eligible,
        ),
        (
            json!({"kind": "relation_member", "relation": "eligible",
                "current_slot": 1, "related_slot": 0}),
            &through_eligible,
        ),
        (
            json!({"kind": "and", "items": [named("second"), not(named("first"))]}),
            &second_only,
        ),
        (
            json!({"kind": "and", "items": [named("second"),
                not(json!({"kind": "or", "items": [named("first"), named("third")]}))]}),
            &second_only,
        ),
        (
            json!({"kind": "exactly_one", "items": [named("first"), named("second")]}),
            &second_only,
        ),
    ] {
        let mut filtered = batch.clone();
        filtered.program.relations.push(
            serde_json::from_value(json!({
                "name": "filtered", "arity": 2, "slot_entities": ["Person", "Household"],
                "derivation": {"source_relation": "member", "current_slot": 1, "related_slot": 0,
                    "slot_entities": ["Person", "Household"], "predicate": predicate}
            }))
            .unwrap(),
        );
        let size = filtered
            .program
            .derived
            .iter_mut()
            .find(|rule| rule.name == "size")
            .unwrap();
        *size = serde_json::from_value(json!({
            "name": "size", "entity": "Household", "dtype": "integer", "unit": null,
            "semantics": "scalar", "expr": {"kind": "count_related", "relation": "filtered",
                "current_slot": 1, "related_slot": 0}
        }))
        .unwrap();
        for depth in [usize::MAX, 1] {
            let response =
                crate::depth::with_suspend_depth(depth, || execute_request(filtered.clone()))
                    .unwrap();
            let trace = json!(response.results[0].trace);
            let mut admitted = BTreeMap::new();
            for row in trace["size"]["relation_members"].as_array().unwrap() {
                assert_eq!(row["relation"], "filtered");
                let rules = row["rules"].as_array().unwrap();
                admitted.insert(
                    row["member_id"].as_str().unwrap(),
                    rules.iter().map(|rule| &rule["rule"]).collect::<Vec<_>>(),
                );
            }
            assert_eq!(&json!(admitted), expected, "{predicate} at depth {depth}");
        }
    }

    // Only p2 witnesses the first provision after p0 and p2 swap pay.
    // The second conjunct can defer after the witness is already cached.
    batch.dataset = request(&[1, 0, 2, 0, 0], &[]).dataset;
    batch
        .program
        .relations
        .last_mut()
        .unwrap()
        .derivation
        .as_mut()
        .unwrap()
        .predicate = serde_json::from_value(json!({"kind": "and", "items": [
        {"kind": "exists", "relation": "member", "terms": [{"var": 0}, "anchor"],
         "variable_slot": 0, "body": {"kind": "role_derived", "term": {"var": 0}, "name": "first"}},
        {"kind": "derived", "name": "second"}
    ]}))
    .unwrap();
    for depth in [usize::MAX, 1] {
        let response =
            crate::depth::with_suspend_depth(depth, || execute_request(batch.clone())).unwrap();
        let trace = json!(response.results[0].trace);
        let rules = &trace["size"]["relation_members"][0]["rules"];
        assert_eq!(rules.as_array().unwrap().len(), 2);
        assert_eq!(rules[0]["entity_id"], "p2");
        assert_eq!(rules[0]["rule"], "first");
        assert_eq!(rules[1]["entity_id"], "p0");
        assert_eq!(rules[1]["rule"], "second");
    }
}
