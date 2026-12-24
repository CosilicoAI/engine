//! `exactly_one` evaluates as one node (#244), and must give what the
//! or-of-ands it stands for gives: the same outcome, the same error, and in
//! explain the same evaluated and skipped rules. Every list of up to four arguments is tried, each
//! argument true, false or missing, in every evaluator.

use std::collections::HashMap;

use axiom_rules_engine::api::{ExecutionRequest, execute_request};
use axiom_rules_engine::compile::CompiledProgramArtifact;
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseRelationBatchSpec, DenseRelationKey,
};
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

/// `gate` over rules and inputs, `nested` with a gate as its last argument,
/// `count` over related people, and `history` in a lifetime formula.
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
    let mut nested = mixed.clone();
    nested.push(gate(&inputs, one_node));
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
