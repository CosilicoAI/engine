//! Decimal text with an exponent (#42): serializers write a float near zero as
//! `-7.628695852107681e-13`, and the engine reads it as the plain digits.

use axiom_rules_engine::api::{CompiledExecutionRequest, execute_compiled_request};
use axiom_rules_engine::compile::CompiledProgramArtifact;
use serde_json::{Value, json};

/// `tax = wages * rate`, where `rate` is a literal in the program.
fn run(mode: &str, rate: &str, wages: &str) -> Result<Value, String> {
    let program = json!({
        "derived": [{
            "name": "tax", "entity": "Person", "dtype": "decimal", "unit": null, "semantics": "scalar",
            "expr": {"kind": "mul",
                "left": {"kind": "input", "name": "wages"},
                "right": {"kind": "literal", "value": {"kind": "decimal", "value": rate}}},
        }],
    });
    let artifact = CompiledProgramArtifact::compile(
        serde_json::from_value(program).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let interval = json!({"start": "2026-01-01", "end": "2026-12-31"});
    let request: CompiledExecutionRequest = serde_json::from_value(json!({
        "mode": mode,
        "dataset": {"inputs": [{
            "name": "wages", "entity": "Person", "entity_id": "p", "interval": interval,
            "value": {"kind": "decimal", "value": wages},
        }]},
        "queries": [{"entity_id": "p", "outputs": ["tax"],
            "period": {"period_kind": "tax_year", "start": "2026-01-01", "end": "2026-12-31"}}],
    }))
    .map_err(|error| error.to_string())?;
    let response =
        execute_compiled_request(artifact, request).map_err(|error| error.to_string())?;
    Ok(serde_json::to_value(&response.results[0].outputs["tax"]).unwrap()["value"].clone())
}

#[test]
fn a_program_and_a_dataset_take_an_exponent() {
    for mode in ["explain", "fast"] {
        for (rate, wages, tax) in [
            (
                "1e-1",
                "-7.628695852107681e-13",
                "-0.0000000000000762869585210768",
            ),
            ("2.5E-1", "1e+3", "250"),
            ("5e-1", "1e-40", "0"),
        ] {
            let value = run(mode, rate, wages).unwrap_or_else(|error| panic!("{mode}: {error}"));
            let read = |text: &str| text.parse::<rust_decimal::Decimal>().unwrap();
            assert_eq!(
                read(value["value"].as_str().unwrap()),
                read(tax),
                "{mode} {rate} {wages}"
            );
        }
    }
}

#[test]
fn a_number_out_of_range_or_misspelt_is_still_refused() {
    for mode in ["explain", "fast"] {
        for bad in ["1e99", "1e", "e5", "1e1.5", "NaN", "inf"] {
            for result in [run(mode, bad, "1"), run(mode, "1", bad)] {
                let error = result.expect_err(bad);
                assert!(
                    error.contains(&format!("invalid decimal literal `{bad}`")),
                    "{error}"
                );
            }
        }
    }
}

/// A module that writes `small` and `two` as bare and as quoted numbers: a
/// parameter's cells, a formula that is one number, and a table's bounds and
/// cells. Run with a pin of `small`.
fn run_module(small: &str, two: &str) -> Value {
    let output = |name: &str, formula: &str| {
        format!(
            "  - name: {name}\n    kind: derived\n    entity: Person\n    dtype: Decimal\n    period: Year\n    versions:\n      - effective_from: 2020-01-01\n        formula: {formula}\n"
        )
    };
    let module = format!(
        "format: rulespec/v1\nrules:\n  - name: rates\n    kind: parameter\n    dtype: Rate\n    indexed_by: n\n    versions:\n      - effective_from: 2020-01-01\n        values: {{ 1: {small}, 2: '{small}' }}\n  - name: tiny\n    kind: parameter\n    dtype: Rate\n    versions:\n      - effective_from: 2020-01-01\n        formula: {small}\n  - name: bands\n    kind: interval_table\n    input: x\n    boundary_dtype: Decimal\n    columns:\n      rate: {{ dtype: Rate }}\n    versions:\n      - effective_from: 2020-01-01\n        values:\n          - {{ key: 1, lower: 0, upper: '{two}', values: {{ rate: '{small}' }} }}\n          - {{ key: 2, lower: {two}, upper: null, values: {{ rate: {small} }} }}\n{}{}{}{}{}{}",
        output("bare", "x * rates[1]"),
        output("quoted", "x * rates[2]"),
        output("formula", "x * tiny"),
        output("below", "bands.value(x - 1, 'rate')"),
        output("above", "bands.value(x, 'rate')"),
        output("pinned", "x"),
    );
    let artifact = CompiledProgramArtifact::from_rulespec_str(&module)
        .unwrap_or_else(|error| panic!("{small} {two}: {error}"));
    let interval = json!({"start": "2026-01-01", "end": "2026-12-31"});
    let request: CompiledExecutionRequest = serde_json::from_value(json!({
        "mode": "explain",
        "pins": [{"rule": "pinned", "value": {"kind": "decimal", "value": small}}],
        "dataset": {"inputs": [{"name": "x", "entity": "Person", "entity_id": "p",
            "interval": interval, "value": {"kind": "decimal", "value": two}}]},
        "queries": [{"entity_id": "p",
            "outputs": ["bare", "quoted", "formula", "below", "above", "pinned"],
            "period": {"period_kind": "tax_year", "start": "2026-01-01", "end": "2026-12-31"}}],
    }))
    .unwrap();
    let response = execute_compiled_request(artifact, request).unwrap();
    let outputs = serde_json::to_value(&response.results[0].outputs).unwrap();
    let number = |output: &Value| {
        assert_eq!(output["value"]["kind"], "decimal", "{output}");
        let text = output["value"]["value"].as_str().unwrap();
        json!(text.parse::<rust_decimal::Decimal>().unwrap().normalize())
    };
    outputs
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, output)| (name.clone(), number(output)))
        .collect()
}

#[test]
fn a_module_and_a_pin_take_an_exponent() {
    let plain = run_module("0.0000001", "200");
    assert_eq!(plain["quoted"], json!("0.00002"));
    assert_eq!(run_module("1e-7", "2e2"), plain);
    assert_eq!(run_module("1.0E-7", "2.0E+2"), plain);
}
