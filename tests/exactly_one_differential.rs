//! `exactly_one` evaluates as one node (#244), and must give what the
//! or-of-ands it stands for gives: the same outcome, the same error, and in
//! explain the same evaluated and skipped rules. Every list of up to four
//! arguments is tried, each argument true, false or missing, in every
//! evaluator. The tests after that pin what those small lists do not reach.

use std::collections::{HashMap, HashSet};

use axiom_rules_engine::api::{ExecutionRequest, execute_request};
use axiom_rules_engine::compile::CompiledProgramArtifact;
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseOutputValue, DenseRelationBatchSpec,
    DenseRelationKey,
};
use axiom_rules_engine::depth::with_suspend_depth;
use axiom_rules_engine::model::{Period, PeriodKind};
use serde_json::{Value, json};

const MEMBERS: usize = 2;

fn is_true(input: &str) -> Value {
    json!({"kind": "comparison", "op": "eq", "left": {"kind": "input", "name": input},
        "right": {"kind": "literal", "value": {"kind": "bool", "value": true}}})
}

/// The gate as one node, or written out as `to_model` wrote it before.
fn gate(items: &[Value], one_node: bool) -> Value {
    if one_node {
        return json!({"kind": "exactly_one", "items": items});
    }
    let branch = |holds: usize| {
        let term = |(position, item): (usize, &Value)| {
            if position == holds {
                item.clone()
            } else {
                json!({"kind": "not", "item": item})
            }
        };
        json!({"kind": "and", "items": items.iter().enumerate().map(term).collect::<Vec<_>>()})
    };
    json!({"kind": "or", "items": (0..items.len()).map(branch).collect::<Vec<_>>()})
}

/// `gate` over rules and inputs, `nested` over the first half of them and a
/// gate over the rest, `count` over related people, and `history` in a
/// lifetime formula. The inner gate of `nested` reads other inputs than its
/// outer arguments. If it read the same ones, `nested` could not hold with
/// every input given.
fn program(n: usize, one_node: bool) -> Value {
    let rule = |name: String, dtype: &str, expr: Value| {
        json!({"name": name, "entity": "Household", "dtype": dtype, "unit": null,
            "semantics": if dtype == "judgment" { "judgment" } else { "scalar" }, "expr": expr})
    };
    let inputs = (0..n)
        .map(|i| is_true(&format!("a{i}")))
        .collect::<Vec<_>>();
    let mixed = (0..n)
        .map(|i| {
            if i % 2 == 0 {
                json!({"kind": "derived", "name": format!("r{i}")})
            } else {
                inputs[i].clone()
            }
        })
        .collect::<Vec<_>>();
    let (outer, inner) = mixed.split_at(n / 2);
    let mut nested = outer.to_vec();
    nested.push(gate(inner, one_node));
    let number =
        |value: i64| json!({"kind": "literal", "value": {"kind": "integer", "value": value}});
    let mut derived = (0..n)
        .map(|i| rule(format!("r{i}"), "judgment", inputs[i].clone()))
        .collect::<Vec<_>>();
    derived.extend([
        rule("gate".into(), "judgment", gate(&mixed, one_node)),
        rule("nested".into(), "judgment", gate(&nested, one_node)),
        rule("count".into(), "integer", json!({"kind": "count_related", "relation": "member",
            "current_slot": 1, "related_slot": 0, "where": gate(&inputs, one_node)})),
        rule("history".into(), "decimal", json!({"kind": "if", "condition": gate(&inputs, one_node),
            "then_expr": {"kind": "over_periods", "over": "sum", "value": {"kind": "input", "name": "pay"}},
            "else_expr": number(-1)})),
    ]);
    json!({"relations": [{"name": "member", "arity": 2, "slot_entities": ["Person", "Household"]}], "derived": derived})
}

fn without_expressions(mut value: Value) -> Value {
    match &mut value {
        Value::Object(fields) => {
            fields.remove("executed_expression");
            // The expansion also lists as skipped the arguments it had read
            // in an earlier branch. One node lists each argument once.
            let read = fields.get("dependencies").cloned().unwrap_or_default();
            if let Some(Value::Array(skipped)) = fields.get_mut("not_evaluated_dependencies") {
                skipped.retain(|skip| !read.as_array().unwrap().contains(&skip["dependency"]));
                if skipped.is_empty() {
                    fields.remove("not_evaluated_dependencies");
                }
            }
            fields
                .values_mut()
                .for_each(|field| *field = without_expressions(field.take()));
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| *item = without_expressions(item.take())),
        _ => {}
    }
    value
}

/// The whole response except the text of each formula, or the error.
fn sparse(
    program: &Value,
    mode: &str,
    output: &str,
    given: &[Option<bool>],
) -> Result<Value, String> {
    let period = json!({"start": "2026-01-01", "end": "2026-12-31"});
    let mut inputs = Vec::new();
    for (entity, id) in [("Household", "h"), ("Person", "p0"), ("Person", "p1")] {
        for (i, value) in given.iter().enumerate() {
            // The second person has the first argument turned round.
            let flip = id == "p1" && i == 0;
            if let Some(value) = value {
                inputs.push(json!({"name": format!("a{i}"), "entity": entity, "entity_id": id, "interval": period,
                    "value": {"kind": "bool", "value": value ^ flip}}));
            }
        }
    }
    let relations = (0..MEMBERS)
        .map(|i| json!({"name": "member", "tuple": [format!("p{i}"), "h"], "interval": period}))
        .collect::<Vec<_>>();
    let request: ExecutionRequest = serde_json::from_value(json!({
        "mode": mode, "program": program, "dataset": {"inputs": inputs, "relations": relations},
        "queries": [{"entity_id": "h", "outputs": [output],
            "period": {"period_kind": "tax_year", "start": "2026-01-01", "end": "2026-12-31"}}],
    }))
    .unwrap();
    execute_request(request)
        .map(|response| without_expressions(serde_json::to_value(response).unwrap()))
        .map_err(|error| error.to_string())
}

fn dense(
    program: &DenseCompiledProgram,
    output: &str,
    given: &[Option<bool>],
) -> Result<String, String> {
    let column = |flips: &[bool]| {
        given
            .iter()
            .enumerate()
            .filter_map(|(i, value)| {
                let value = (*value)?;
                let rows = flips.iter().map(|flip| value ^ (*flip && i == 0)).collect();
                Some((format!("a{i}"), DenseColumn::Bool(rows)))
            })
            .collect::<HashMap<_, _>>()
    };
    let mut inputs = column(&[false, true]);
    inputs.insert("pay".into(), DenseColumn::Integer(vec![7, 9]));
    let batch = DenseBatchSpec {
        row_count: 2,
        inputs,
        relations: HashMap::from([(
            DenseRelationKey {
                name: "member".into(),
                current_slot: 1,
                related_slot: 0,
            },
            DenseRelationBatchSpec {
                offsets: vec![0, 2, 3],
                inputs: column(&[false, true, true]),
                related_row_count: Some(3),
                input_lengths: HashMap::new(),
            },
        )]),
    };
    let year = Period {
        kind: PeriodKind::TaxYear,
        start: "2026-01-01".parse().unwrap(),
        end: "2026-12-31".parse().unwrap(),
    };
    let outputs = [output.to_string()];
    if output == "history" {
        let result = program.execute_lifetime(&[year], vec![batch], &outputs);
        return result
            .map(|r| format!("{:?}", r.outputs[output]))
            .map_err(|e| e.to_string());
    }
    let result = program.execute(&year, batch, &outputs);
    result
        .map(|r| format!("{:?}", r.outputs[output]))
        .map_err(|e| e.to_string())
}

#[test]
fn one_node_gives_what_the_expansion_gives() {
    for n in 0..=4 {
        let programs = [true, false].map(|one_node| program(n, one_node));
        let compiled = programs.clone().map(|program| {
            let artifact =
                CompiledProgramArtifact::compile(serde_json::from_value(program).unwrap()).unwrap();
            DenseCompiledProgram::from_artifact(&artifact, Some("Household")).unwrap()
        });
        let (mut answered, mut failed) = (0, 0);
        let mut held = HashSet::new();
        for case in 0..3usize.pow(n as u32) {
            let given = (0..n)
                .map(|i| [Some(true), Some(false), None][case / 3usize.pow(i as u32) % 3])
                .collect::<Vec<_>>();
            for output in ["gate", "nested", "count"] {
                for mode in ["explain", "fast"] {
                    let [node, expansion] =
                        [0, 1].map(|i| sparse(&programs[i], mode, output, &given));
                    assert_eq!(node, expansion, "{mode} {output} {given:?}");
                    *(if node.is_ok() {
                        &mut answered
                    } else {
                        &mut failed
                    }) += 1;
                }
            }
            for output in ["gate", "nested", "count", "history"] {
                let [node, expansion] = [0, 1].map(|i| dense(&compiled[i], output, &given));
                assert_eq!(node, expansion, "dense {output} {given:?}");
                if matches!(&node, Ok(rows) if rows.starts_with("Judgment([Holds")) {
                    held.insert(output);
                }
                *(if node.is_ok() {
                    &mut answered
                } else {
                    &mut failed
                }) += 1;
            }
        }
        assert!(
            answered > 0 && (failed > 0) == (n > 0),
            "{n}: {answered} {failed}"
        );
        // If no list let a judgment hold, one that wrongly never held would pass.
        assert_eq!(held.len(), if n == 0 { 0 } else { 2 }, "{n}: {held:?}");
    }
}

/// The documented exception. Two rows give an argument's `if` a number and a
/// text. The expansion evaluated them in separate branches, because the first
/// argument holds for one row only. One node evaluates them together, which
/// dense refuses for any `if`. Explain, a row at a time, answers.
#[test]
fn dense_refuses_a_mixed_if_that_the_expansion_split() {
    let text = json!({"kind": "literal", "value": {"kind": "text", "value": "x"}});
    let number = json!({"kind": "literal", "value": {"kind": "integer", "value": 1}});
    let mixed =
        json!({"kind": "if", "condition": is_true("a1"), "then_expr": number, "else_expr": text});
    let same = json!({"kind": "comparison", "op": "eq", "left": mixed, "right": mixed});
    let [node, expansion] = [true, false].map(|one_node| {
        let mut program = program(2, one_node);
        let mut rule = program["derived"][2].take();
        rule["expr"] = gate(&[is_true("a0"), same.clone()], one_node);
        program["derived"] = json!([rule]);
        let artifact =
            CompiledProgramArtifact::compile(serde_json::from_value(program).unwrap()).unwrap();
        let program = DenseCompiledProgram::from_artifact(&artifact, Some("Household")).unwrap();
        let year = Period {
            kind: PeriodKind::TaxYear,
            start: "2026-01-01".parse().unwrap(),
            end: "2026-12-31".parse().unwrap(),
        };
        let rows = || DenseColumn::Bool(vec![true, false]);
        let batch = DenseBatchSpec {
            row_count: 2,
            inputs: HashMap::from([("a0".into(), rows()), ("a1".into(), rows())]),
            relations: HashMap::new(),
        };
        let result = program.execute(&year, batch, &["gate".to_string()]);
        result
            .map(|r| format!("{:?}", r.outputs["gate"]))
            .map_err(|e| e.to_string())
    });
    assert!(expansion.unwrap().contains("[NotHolds, Holds]"));
    let error = node.unwrap_err();
    assert!(
        error.contains("branches must have the same dtype"),
        "{error}"
    );
}

fn judgment_rule(name: &str, expr: Value) -> Value {
    json!({"name": name, "entity": "Household", "dtype": "judgment", "unit": null,
        "semantics": "judgment", "expr": expr})
}

fn literal(kind: &str, value: Value) -> Value {
    json!({"kind": "literal", "value": {"kind": kind, "value": value}})
}

fn compile(program: Value) -> CompiledProgramArtifact {
    CompiledProgramArtifact::compile(serde_json::from_value(program).expect("a program"))
        .expect("compiles")
}

fn compile_dense(program: Value) -> DenseCompiledProgram {
    DenseCompiledProgram::from_artifact(&compile(program), Some("Household"))
        .expect("dense compiles")
}

fn tax_year(year: i32) -> Period {
    Period {
        kind: PeriodKind::TaxYear,
        start: format!("{year}-01-01").parse().expect("a date"),
        end: format!("{year}-12-31").parse().expect("a date"),
    }
}

fn household_batch(row_count: usize, inputs: Vec<(String, DenseColumn)>) -> DenseBatchSpec {
    DenseBatchSpec {
        row_count,
        inputs: inputs.into_iter().collect(),
        relations: HashMap::new(),
    }
}

/// `output` for each household, whose inputs are `(name, value)` pairs.
fn answer_households(
    program: &Value,
    mode: &str,
    output: &str,
    households: &[Vec<(&str, Value)>],
) -> Result<Value, String> {
    let interval = json!({"start": "2026-01-01", "end": "2026-12-31"});
    let mut inputs = Vec::new();
    let mut queries = Vec::new();
    for (row, given) in households.iter().enumerate() {
        let id = format!("h{row}");
        for (name, value) in given {
            inputs.push(json!({"name": name, "entity": "Household", "entity_id": id,
                "interval": interval, "value": value}));
        }
        queries.push(json!({"entity_id": id, "outputs": [output],
            "period": {"period_kind": "tax_year", "start": "2026-01-01", "end": "2026-12-31"}}));
    }
    let request: ExecutionRequest = serde_json::from_value(json!({
        "mode": mode, "program": program,
        "dataset": {"inputs": inputs, "relations": []}, "queries": queries,
    }))
    .expect("a request");
    execute_request(request)
        .map(|response| serde_json::to_value(response).expect("a response"))
        .map_err(|error| error.to_string())
}

/// Every assignment of twelve arguments, one row each, in one batch, against a
/// count of the true ones. `split` has a gate over the last six as its last
/// argument.
#[test]
fn a_dense_batch_of_every_assignment_counts_the_true_arguments() {
    const N: usize = 12;
    let items = (0..N)
        .map(|i| is_true(&format!("a{i}")))
        .collect::<Vec<_>>();
    let mut split = items[..6].to_vec();
    split.push(gate(&items[6..], true));
    let program = compile_dense(json!({"derived": [
        judgment_rule("flat", gate(&items, true)),
        judgment_rule("split", gate(&split, true)),
    ]}));
    let rows = 1_usize << N;
    let batch = household_batch(
        rows,
        (0..N)
            .map(|i| {
                let column = (0..rows).map(|row| (row >> i) & 1 == 1).collect();
                (format!("a{i}"), DenseColumn::Bool(column))
            })
            .collect(),
    );
    let outputs = ["flat".to_string(), "split".to_string()];
    let year = tax_year(2026);
    let exact = program.execute(&year, batch.clone(), &outputs);
    let float = program.execute_f64(&year, batch, &outputs);
    for result in [exact, float] {
        let result = result.expect("answers");
        for output in &outputs {
            let DenseOutputValue::Judgment(values) = &result.outputs[output] else {
                panic!("{output} is a judgment");
            };
            assert_eq!(values.len(), rows);
            for (row, value) in values.iter().enumerate() {
                let expected = if output == "flat" {
                    row.count_ones() == 1
                } else {
                    let inner = u32::from((row >> 6).count_ones() == 1);
                    (row & 0x3f).count_ones() + inner == 1
                };
                assert_eq!(value.is_holds(), expected, "{output} row {row:012b}");
            }
        }
    }
}

/// Explain writes the gate as one call, lists an argument it read only as
/// read, and names the rules of a nested gate it never reached.
#[test]
fn trace_lists_a_read_argument_once_and_names_a_skipped_gates_rules() {
    let read = |i: usize| json!({"kind": "derived", "name": format!("r{i}")});
    let mut derived = (0..4)
        .map(|i| judgment_rule(&format!("r{i}"), is_true(&format!("a{i}"))))
        .collect::<Vec<_>>();
    let inner = gate(&[read(2), read(3)], true);
    derived.push(judgment_rule("top", gate(&[read(0), read(1), inner], true)));
    let program = json!({"derived": derived});
    let top = |given: [bool; 4]| {
        let names = ["a0", "a1", "a2", "a3"];
        let household = names
            .into_iter()
            .zip(given)
            .map(|(name, value)| (name, json!({"kind": "bool", "value": value})))
            .collect::<Vec<_>>();
        let response =
            answer_households(&program, "explain", "top", &[household]).expect("answers");
        let trace = response["results"][0]["trace"].as_object().unwrap().clone();
        let node = trace.values().find(|node| node["name"] == "top").cloned();
        node.expect("a trace node")
    };
    let skipped = |name: &str| json!({"dependency": name, "reason": "short_circuit"});

    let node = top([true, true, false, false]);
    assert_eq!(node["outcome"], "not_holds");
    assert_eq!(
        node["executed_expression"],
        "exactly_one(r0, r1, exactly_one(r2, r3))"
    );
    assert_eq!(node["dependencies"], json!(["r0", "r1"]));
    assert_eq!(
        node["not_evaluated_dependencies"],
        json!([skipped("r2"), skipped("r3")])
    );

    let node = top([true, false, false, false]);
    assert_eq!(node["outcome"], "holds");
    assert_eq!(node["dependencies"], json!(["r0", "r1", "r2", "r3"]));
    assert!(node.get("not_evaluated_dependencies").is_none(), "{node}");
}

/// A gate over an over-periods reduction is a lifetime output, and a gate
/// over plain inputs is not. Pay sums to 7 and 17 by turns.
#[test]
fn a_lifetime_gate_over_a_reduction_answers_like_the_expansion() {
    let over_ten = json!({"kind": "comparison", "op": "gt",
        "left": {"kind": "over_periods", "over": "sum", "value": {"kind": "input", "name": "pay"}},
        "right": literal("integer", json!(10))});
    for one_node in [true, false] {
        let program = compile_dense(json!({"derived": [
            judgment_rule("earned", gate(&[over_ten.clone(), is_true("flag")], one_node)),
            judgment_rule("plain", gate(&[is_true("flag"), is_true("other")], one_node)),
        ]}));
        let batch = |pay: [i64; 4]| {
            household_batch(
                4,
                vec![
                    ("pay".to_string(), DenseColumn::Integer(pay.to_vec())),
                    (
                        "flag".to_string(),
                        DenseColumn::Bool(vec![true, true, false, false]),
                    ),
                    ("other".to_string(), DenseColumn::Bool(vec![false; 4])),
                ],
            )
        };
        let years = [tax_year(2024), tax_year(2025)];
        let run = |output: &str| {
            let batches = vec![batch([3, 9, 3, 9]), batch([4, 8, 4, 8])];
            program
                .execute_lifetime(&years, batches, &[output.to_string()])
                .map(|result| format!("{:?}", result.outputs[output]))
                .map_err(|error| error.to_string())
        };
        assert_eq!(
            run("earned"),
            Ok("Judgment([Holds, NotHolds, NotHolds, Holds])".to_string()),
            "one node: {one_node}"
        );
        let error = run("plain").expect_err("a plain gate has no lifetime meaning");
        assert!(error.contains("over-periods reduction"), "{error}");
    }
}

/// The compiled interface lists the inputs that only a gate reads, with the
/// types the expansion gave them.
#[test]
fn the_interface_describes_inputs_that_only_a_gate_reads() {
    let above = json!({"kind": "comparison", "op": "gt", "left": {"kind": "input", "name": "size"},
        "right": literal("integer", json!(3))});
    let rule = json!({"kind": "derived", "name": "r"});
    let [node, expansion] = [true, false].map(|one_node| {
        let items = [is_true("flag"), above.clone(), rule.clone()];
        let artifact = compile(json!({"derived": [
            judgment_rule("r", is_true("other")),
            judgment_rule("gate", gate(&items, one_node)),
        ]}));
        serde_json::to_value(artifact.interface.expect("an interface")).unwrap()
    });
    assert_eq!(node, expansion);
    let names = node["inputs"].as_array().unwrap().iter();
    let names = names.map(|input| input["name"].clone()).collect::<Vec<_>>();
    assert_eq!(names, ["flag", "other", "size"]);
}

/// Rows that fail at different arguments. Row 0 is settled by its second
/// argument and never reads the third, which would fail. Row 1 fails at the
/// third argument, row 2 at the second. The error is row 1's, the first failing
/// row's, although row 2 fails at an earlier argument.
#[test]
fn the_error_is_the_first_failing_rows() {
    let arm = |input: &str, value: &str| {
        let subject = json!({"kind": "input", "name": input});
        let pattern = literal("text", json!(value));
        json!({"kind": "comparison", "op": "eq", "right": literal("integer", json!(1)),
            "left": {"kind": "if",
                "condition": {"kind": "comparison", "op": "eq", "left": subject, "right": pattern},
                "then_expr": literal("integer", json!(1)),
                "else_expr": {"kind": "no_match", "subject": subject, "patterns": [pattern]}}})
    };
    let items = [is_true("flag"), arm("k", "a"), arm("m", "b")];
    let rows = [(true, "a", "m0"), (false, "a", "m1"), (false, "k2", "m2")];
    for one_node in [true, false] {
        let program = json!({"derived": [judgment_rule("gate", gate(&items, one_node))]});
        let compiled = compile_dense(program.clone());
        // The rows to run, and the value the error quotes.
        for (chosen, quoted) in [
            (vec![0, 1, 2], Some("m1")),
            (vec![2, 1], Some("k2")),
            (vec![0], None),
        ] {
            let text = |value: &dyn Fn(usize) -> &'static str| {
                DenseColumn::Text(chosen.iter().map(|&row| value(row).into()).collect())
            };
            let batch = household_batch(
                chosen.len(),
                vec![
                    (
                        "flag".to_string(),
                        DenseColumn::Bool(chosen.iter().map(|&row| rows[row].0).collect()),
                    ),
                    ("k".to_string(), text(&|row| rows[row].1)),
                    ("m".to_string(), text(&|row| rows[row].2)),
                ],
            );
            let dense = compiled
                .execute(&tax_year(2026), batch, &["gate".to_string()])
                .map(|result| format!("{:?}", result.outputs["gate"]))
                .map_err(|error| error.to_string());
            let households = chosen
                .iter()
                .map(|&row| {
                    vec![
                        ("flag", json!({"kind": "bool", "value": rows[row].0})),
                        ("k", json!({"kind": "text", "value": rows[row].1})),
                        ("m", json!({"kind": "text", "value": rows[row].2})),
                    ]
                })
                .collect::<Vec<_>>();
            let [explain, fast] = ["explain", "fast"]
                .map(|mode| answer_households(&program, mode, "gate", &households));
            let Some(quoted) = quoted else {
                assert_eq!(dense, Ok("Judgment([NotHolds])".to_string()));
                for response in [explain, fast] {
                    let outcome =
                        response.unwrap()["results"][0]["outputs"]["gate"]["outcome"].clone();
                    assert_eq!(outcome, "not_holds");
                }
                continue;
            };
            for error in [dense.unwrap_err(), explain.unwrap_err(), fast.unwrap_err()] {
                assert!(
                    error.contains(quoted),
                    "one node: {one_node}, rows {chosen:?}: {error}"
                );
            }
        }
    }
}

/// A derived relation whose predicate is the gate keeps the same members in
/// explain, fast and dense, missing inputs included. `count` puts the gate in a
/// `where` clause only.
#[test]
fn a_derived_relation_filtered_by_the_gate_keeps_the_same_members() {
    const N: usize = 3;
    let programs = [true, false].map(|one_node| {
        let items = (0..N)
            .map(|i| is_true(&format!("a{i}")))
            .collect::<Vec<_>>();
        let mut program = program(N, one_node);
        program["relations"].as_array_mut().unwrap().push(json!({
            "name": "chosen", "arity": 2, "slot_entities": ["Person", "Household"],
            "derivation": {"source_relation": "member", "slot_entities": ["Person", "Household"],
                "current_slot": 1, "related_slot": 0, "predicate": gate(&items, one_node)}}));
        program["derived"].as_array_mut().unwrap().push(json!({
            "name": "chosen_count", "entity": "Household", "dtype": "integer", "unit": null,
            "semantics": "scalar", "expr": {"kind": "count_related", "relation": "chosen",
                "current_slot": 1, "related_slot": 0}}));
        program
    });
    let compiled = programs.clone().map(compile_dense);
    for case in 0..3_usize.pow(N as u32) {
        let given = (0..N)
            .map(|i| [Some(true), Some(false), None][case / 3_usize.pow(i as u32) % 3])
            .collect::<Vec<_>>();
        let [node, expansion] = [0, 1].map(|i| dense(&compiled[i], "chosen_count", &given));
        assert_eq!(node, expansion, "dense {given:?}");
        // One if exactly one input holds, with the first turned round or not.
        let held = |flip: bool| {
            let held = given.iter().enumerate();
            let held = held.filter(|(i, value)| value.unwrap() ^ (flip && *i == 0));
            i64::from(held.count() == 1)
        };
        let complete = given.iter().all(Option::is_some);
        if complete {
            let expected = [held(false) + held(true), held(true)];
            assert_eq!(node, Ok(format!("Scalar(Integer({expected:?}))")));
        }
        for mode in ["explain", "fast"] {
            let [node, expansion] =
                [0, 1].map(|i| sparse(&programs[i], mode, "chosen_count", &given));
            assert_eq!(node, expansion, "{mode} {given:?}");
            assert_eq!(
                node.is_ok(),
                complete_or_settled(&given),
                "{mode} {given:?}"
            );
            if complete {
                let value = node.unwrap()["results"][0]["outputs"]["chosen_count"]["value"].clone();
                assert_eq!(
                    value["value"],
                    json!(held(false) + held(true)),
                    "{mode} {given:?}"
                );
            }
        }
    }
}

/// Whether neither person of `sparse` reads a missing input: every input is
/// given, or two that hold for that person come before the missing one.
fn complete_or_settled(given: &[Option<bool>]) -> bool {
    [false, true].into_iter().all(|flip| {
        let mut held = 0;
        for (i, value) in given.iter().enumerate() {
            let Some(value) = value else {
                return false;
            };
            held += usize::from(value ^ (flip && i == 0));
            if held == 2 {
                return true;
            }
        }
        true
    })
}

/// A gate that is interrupted at each rule it reads, and one that never is,
/// give the same whole response, trace included. A repeated argument counts
/// twice.
#[test]
fn deferral_inside_a_gate_and_a_repeated_argument_change_nothing() {
    let read = |i: usize| json!({"kind": "derived", "name": format!("r{i}")});
    let mut program = program(3, true);
    let repeated = gate(&[read(0), read(0), read(1)], true);
    let rules = program["derived"].as_array_mut().unwrap();
    rules.push(judgment_rule("repeated", repeated));
    let compiled = compile_dense(program.clone());
    for case in 0..27_usize {
        let given = (0..3)
            .map(|i| [Some(true), Some(false), None][case / 3_usize.pow(i) % 3])
            .collect::<Vec<_>>();
        for output in ["gate", "nested", "count", "repeated"] {
            let [often, never] = [1, usize::MAX].map(|levels| {
                with_suspend_depth(levels, || {
                    (
                        sparse(&program, "explain", output, &given),
                        sparse(&program, "fast", output, &given),
                        dense(&compiled, output, &given),
                    )
                })
            });
            assert_eq!(often, never, "{output} {given:?}");
        }
        // `a0` true settles it at the repeat. `a0` false leaves `a1` alone.
        let expected = match (given[0], given[1]) {
            (Some(true), _) => Some("not_holds"),
            (Some(false), Some(second)) => Some(if second { "holds" } else { "not_holds" }),
            _ => None,
        };
        let answer = sparse(&program, "explain", "repeated", &given)
            .ok()
            .map(|response| response["results"][0]["outputs"]["repeated"]["outcome"].clone());
        assert_eq!(answer, expected.map(|outcome| json!(outcome)), "{given:?}");
    }
}

/// The documented exception and its edge. Explain and fast answer the two
/// households that dense refuses as one batch, and dense answers when the two
/// branches are both numbers, an integer and a decimal, in both number modes.
#[test]
fn only_types_that_cannot_combine_are_refused_in_dense() {
    let same = |then_expr: Value, else_expr: Value| {
        let mixed = json!({"kind": "if", "condition": is_true("a1"),
            "then_expr": then_expr, "else_expr": else_expr});
        json!({"kind": "comparison", "op": "eq", "left": mixed, "right": mixed})
    };
    let one = literal("integer", json!(1));
    let text = same(one.clone(), literal("text", json!("x")));
    let numbers = same(one, literal("decimal", json!("0.5")));
    for one_node in [true, false] {
        let rule = |item: &Value| {
            let items = [is_true("a0"), item.clone()];
            json!({"derived": [judgment_rule("gate", gate(&items, one_node))]})
        };
        let household = |value: bool| {
            let value = json!({"kind": "bool", "value": value});
            vec![("a0", value.clone()), ("a1", value)]
        };
        for mode in ["explain", "fast"] {
            for item in [&text, &numbers] {
                let households = [household(true), household(false)];
                let response = answer_households(&rule(item), mode, "gate", &households).unwrap();
                let outcome =
                    |row: usize| response["results"][row]["outputs"]["gate"]["outcome"].clone();
                assert_eq!([outcome(0), outcome(1)], ["not_holds", "holds"], "{mode}");
            }
        }
        let program = compile_dense(rule(&numbers));
        let batch = || {
            let rows = || DenseColumn::Bool(vec![true, false]);
            household_batch(
                2,
                vec![("a0".to_string(), rows()), ("a1".to_string(), rows())],
            )
        };
        let outputs = ["gate".to_string()];
        let exact = program.execute(&tax_year(2026), batch(), &outputs);
        let float = program.execute_f64(&tax_year(2026), batch(), &outputs);
        for result in [exact, float] {
            assert_eq!(
                format!("{:?}", result.expect("numbers combine").outputs["gate"]),
                "Judgment([NotHolds, Holds])",
                "one node: {one_node}"
            );
        }
    }
}
