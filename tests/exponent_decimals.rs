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
