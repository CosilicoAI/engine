//! A `match` that holds its subject once (#243) must give what the `if` chain
//! that repeats the subject gives: the same values, errors, interface and, in
//! explain, rules read. Programs are generated, and each runs in explain, fast,
//! dense and lifetime, beside the chain a `match` was lowered to before.

use std::collections::HashMap;

use axiom_rules_engine::api::{ExecutionRequest, execute_request};
use axiom_rules_engine::compile::CompiledProgramArtifact;
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseRelationBatchSpec, DenseRelationKey,
};
use axiom_rules_engine::model::{Period, PeriodKind};
use serde_json::{Value, json};

struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % bound
    }
}

fn number(value: u64) -> Value {
    json!({"kind": "literal", "value": {"kind": "integer", "value": value}})
}

fn read(rng: &mut Rng) -> Value {
    let name = NAMES[rng.below(3) as usize];
    json!({"kind": "input", "name": name})
}

/// `where` a scalar runs: a household's rule, one inside a reduction, or a
/// related person.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Root,
    Period,
    Person,
}

fn scalar(rng: &mut Rng, depth: usize, at: At) -> Value {
    if depth == 0 {
        return match rng.below(4) {
            0 => number(rng.below(3)),
            1 if at == At::Root => json!({"kind": "derived", "name": "rule"}),
            _ => read(rng),
        };
    }
    let next = |rng: &mut Rng| scalar(rng, depth - 1, at);
    match rng.below(9) {
        0 => json!({"kind": "add", "items": [next(rng), next(rng)]}),
        1 => json!({"kind": "max", "items": [next(rng), next(rng)]}),
        2 => {
            json!({"kind": "if", "condition": {"kind": "comparison", "op": "lt", "left": next(rng), "right": next(rng)},
            "then_expr": next(rng), "else_expr": next(rng)})
        }
        3 if at == At::Root => {
            json!({"kind": "count_related", "relation": "member", "current_slot": 1, "related_slot": 0,
            "where": {"kind": "comparison", "op": "eq", "left": scalar(rng, depth - 1, At::Person), "right": number(1)}})
        }
        4 if at == At::Root => {
            json!({"kind": "over_periods", "over": "max", "value": scalar(rng, depth - 1, At::Period)})
        }
        5 => json!({"kind": "sub", "left": next(rng), "right": number(1)}),
        _ => {
            let arms = (0..=rng.below(3))
                .map(|_| {
                    let pattern = if rng.below(5) == 0 {
                        read(rng)
                    } else {
                        number(rng.below(4))
                    };
                    json!({"pattern": pattern, "value": next(rng)})
                })
                .collect::<Vec<_>>();
            let mut node = json!({"kind": "match", "subject": next(rng), "arms": arms});
            if rng.below(3) > 0 {
                node["default"] = next(rng);
            }
            // Lowering repeats a one-node subject, and an error then names it.
            if ["literal", "input", "derived"].contains(&node["subject"]["kind"].as_str().unwrap())
            {
                return chain(&node);
            }
            node
        }
    }
}

/// Every `match` node written out as the chain of `if`s.
fn chain(value: &Value) -> Value {
    let mut value = match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, field)| (name.clone(), chain(field)))
                .collect(),
        ),
        Value::Array(items) => return items.iter().map(chain).collect(),
        other => return other.clone(),
    };
    if value["kind"] != "match" {
        return value;
    }
    let arms = value["arms"].take();
    let arms = arms.as_array().unwrap();
    let subject = &value["subject"];
    let fallback = value.get("default").cloned().unwrap_or_else(|| {
        let patterns = arms.iter().map(|arm| &arm["pattern"]).collect::<Vec<_>>();
        json!({"kind": "no_match", "subject": subject, "patterns": patterns})
    });
    arms.iter().rev().fold(fallback, |rest, arm| {
        json!({"kind": "if", "then_expr": arm["value"], "else_expr": rest,
            "condition": {"kind": "comparison", "op": "eq", "left": subject, "right": arm["pattern"]}})
    })
}

fn program(expr: Value) -> Value {
    let rule = |name: &str, expr: Value| json!({"name": name, "entity": "Household", "dtype": "decimal", "unit": null, "semantics": "scalar", "expr": expr});
    json!({"relations": [{"name": "member", "arity": 2, "slot_entities": ["Person", "Household"]}],
        "derived": [rule("rule", json!({"kind": "add", "items": [{"kind": "input", "name": "a"}, number(1)]})), rule("out", expr)]})
}

/// Drop each formula's text, and the skipped rules that the same rule also
/// read: a chain skips the later copies of a subject it has evaluated.
fn comparable(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.remove("executed_expression");
            let read = fields
                .get("dependencies")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if let Some(Value::Array(skipped)) = fields.get_mut("not_evaluated_dependencies") {
                skipped.retain(|skip| !read.contains(&skip["dependency"]));
                if skipped.is_empty() {
                    fields.remove("not_evaluated_dependencies");
                }
            }
            fields.values_mut().for_each(comparable);
        }
        Value::Array(items) => items.iter_mut().for_each(comparable),
        _ => {}
    }
}

type Row = [Option<i64>; 3];
const NAMES: [&str; 3] = ["a", "b", "c"];

fn sparse(program: &Value, mode: &str, row: Row) -> Result<Value, String> {
    let interval = json!({"start": "2026-01-01", "end": "2026-12-31"});
    let mut inputs = Vec::new();
    for (entity, id, add) in [
        ("Household", "h", 0),
        ("Person", "p0", 0),
        ("Person", "p1", 1),
    ] {
        for (name, value) in NAMES.iter().zip(row) {
            if let Some(value) = value {
                inputs.push(
                    json!({"name": name, "entity": entity, "entity_id": id, "interval": interval,
                    "value": {"kind": "integer", "value": value + add}}),
                );
            }
        }
    }
    let relations =
        ["p0", "p1"].map(|id| json!({"name": "member", "tuple": [id, "h"], "interval": interval}));
    let request: ExecutionRequest = serde_json::from_value(json!({
        "mode": mode, "program": program, "dataset": {"inputs": inputs, "relations": relations},
        "queries": [{"entity_id": "h", "outputs": ["out"],
            "period": {"period_kind": "tax_year", "start": "2026-01-01", "end": "2026-12-31"}}],
    }))
    .unwrap();
    let response = execute_request(request).map_err(|error| error.to_string())?;
    let mut response = serde_json::to_value(response).unwrap();
    comparable(&mut response);
    Ok(response)
}

/// Two households, the second with each value one higher. Their results, in one
/// period's batch or in the lifetime surface.
fn dense(program: &DenseCompiledProgram, lifetime: bool, row: Row) -> Result<String, String> {
    let column = |adds: &[i64]| {
        NAMES
            .iter()
            .zip(row)
            .filter_map(|(name, value)| {
                let values = adds
                    .iter()
                    .map(|add| Some(value? + add))
                    .collect::<Option<_>>()?;
                Some((name.to_string(), DenseColumn::Integer(values)))
            })
            .collect::<HashMap<_, _>>()
    };
    let batch = DenseBatchSpec {
        row_count: 2,
        inputs: column(&[0, 1]),
        relations: HashMap::from([(
            DenseRelationKey {
                name: "member".into(),
                current_slot: 1,
                related_slot: 0,
            },
            DenseRelationBatchSpec {
                offsets: vec![0, 2, 3],
                inputs: column(&[0, 1, 2]),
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
    let out = ["out".to_string()];
    let result = if lifetime {
        program
            .execute_lifetime(&[year], vec![batch], &out)
            .map_err(|error| error.to_string())
    } else {
        program
            .execute(&year, batch, &out)
            .map_err(|error| error.to_string())
    };
    result.map(|result| format!("{:?}", result.outputs["out"]))
}

#[test]
fn a_shared_subject_gives_what_its_copies_give() {
    let (mut answered, mut failed, mut matches) = ([0; 4], [0; 4], 0);
    for seed in 0..1_500 {
        let mut rng = Rng(seed * 7_919 + 1);
        let node = program(scalar(&mut rng, 1 + seed as usize % 4, At::Root));
        let copies = chain(&node);
        matches += usize::from(node != copies);
        let compile = |program: &Value| {
            let artifact =
                CompiledProgramArtifact::compile(serde_json::from_value(program.clone()).unwrap())
                    .map_err(|error| error.to_string())?;
            let mut stored = serde_json::to_value(&artifact).unwrap();
            // One entry for each node that stops fast mode, copies included.
            stored["metadata"]["fast_path"]["blockers"]
                .as_array_mut()
                .unwrap()
                .dedup();
            let dense = DenseCompiledProgram::from_artifact(&artifact, Some("Household"))
                .map_err(|error| error.to_string());
            Ok::<_, String>((
                stored["program"]["interface"].clone(),
                stored["metadata"].clone(),
                dense,
            ))
        };
        let (left, right) = match (compile(&node), compile(&copies)) {
            (Ok(left), Ok(right)) => (left, right),
            (left, right) => {
                assert_eq!(left.err(), right.err(), "{node}");
                continue;
            }
        };
        assert_eq!(left.0, right.0, "interface of {node}");
        assert_eq!(left.1, right.1, "metadata of {node}");
        for _ in 0..4 {
            let row = [0; 3].map(|_| (rng.below(6) > 0).then(|| rng.below(4) as i64));
            let mut check =
                |mode: usize, left: Result<String, String>, right: Result<String, String>| {
                    assert_eq!(left, right, "mode {mode}, {row:?}: {node}");
                    *(if left.is_ok() {
                        &mut answered[mode]
                    } else {
                        &mut failed[mode]
                    }) += 1;
                };
            for (index, mode) in ["explain", "fast"].into_iter().enumerate() {
                let run = |program| sparse(program, mode, row).map(|value| value.to_string());
                check(index, run(&node), run(&copies));
            }
            match (&left.2, &right.2) {
                (Ok(left), Ok(right)) => {
                    check(2, dense(left, false, row), dense(right, false, row));
                    check(3, dense(left, true, row), dense(right, true, row));
                }
                (left, right) => assert_eq!(left.as_ref().err(), right.as_ref().err(), "{node}"),
            }
        }
    }
    let least = answered.iter().chain(&failed).min().unwrap();
    assert!(
        matches > 500 && *least > 200,
        "{matches} {answered:?} {failed:?}"
    );
}
