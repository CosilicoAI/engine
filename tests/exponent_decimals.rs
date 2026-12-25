//! Decimal text with an exponent (#42): serializers write a float near zero as
//! `-7.628695852107681e-13`, and the engine reads it as the plain digits.

use std::collections::HashMap;

use axiom_rules_engine::api::{CompiledExecutionRequest, execute_compiled_request};
use axiom_rules_engine::compile::CompiledProgramArtifact;
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseOutputValue,
};
use axiom_rules_engine::model::{Period, PeriodKind};
use axiom_rules_engine::source::{ModuleSource, SourceError};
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

/// Runs `module` for one person and gives each output as JSON.
fn outputs(mode: &str, module: &str, inputs: Value, names: &[&str]) -> Result<Value, String> {
    let artifact =
        CompiledProgramArtifact::from_rulespec_str(module).map_err(|error| error.to_string())?;
    answer(artifact, mode, inputs, json!([]), names)
}

/// Runs a compiled program for one person, with `pins`.
fn answer(
    artifact: CompiledProgramArtifact,
    mode: &str,
    inputs: Value,
    pins: Value,
    names: &[&str],
) -> Result<Value, String> {
    let interval = json!({"start": "2026-01-01", "end": "2026-12-31"});
    let inputs = inputs
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, value)| {
            json!({"name": name, "entity": "Person", "entity_id": "p",
                "interval": interval, "value": value})
        })
        .collect::<Vec<_>>();
    let request: CompiledExecutionRequest = serde_json::from_value(json!({
        "mode": mode,
        "pins": pins,
        "dataset": {"inputs": inputs},
        "queries": [{"entity_id": "p", "outputs": names,
            "period": {"period_kind": "tax_year", "start": "2026-01-01", "end": "2026-12-31"}}],
    }))
    .map_err(|error| error.to_string())?;
    let response =
        execute_compiled_request(artifact, request).map_err(|error| error.to_string())?;
    Ok(serde_json::to_value(&response.results[0].outputs).unwrap())
}

const CODES: &str = "format: rulespec/v1
rules:
  - name: district_code
    kind: parameter
    dtype: Text
    indexed_by: n
    versions:
      - effective_from: 2020-01-01
        values: { 1: '1E2', 2: '10E1', 3: '1A2' }
  - name: in_first
    kind: derived
    entity: Person
    dtype: Judgment
    period: Year
    versions:
      - effective_from: 2020-01-01
        formula: district == district_code[1]
  - name: same_code
    kind: derived
    entity: Person
    dtype: Judgment
    period: Year
    versions:
      - effective_from: 2020-01-01
        formula: district_code[1] == district_code[2]
  - name: code
    kind: derived
    entity: Person
    dtype: Text
    period: Year
    versions:
      - effective_from: 2020-01-01
        formula: district_code[n]
";

/// `1E2` and `10E1` are one number and two codes.
#[test]
fn a_code_in_a_text_table_stays_text() {
    for mode in ["explain", "fast"] {
        let inputs = json!({
            "district": {"kind": "text", "value": "1E2"},
            "n": {"kind": "integer", "value": 1},
        });
        let run = |name: &str| {
            outputs(mode, CODES, inputs.clone(), &[name])
                .unwrap_or_else(|error| panic!("{mode} {name}: {error}"))[name]
                .clone()
        };
        assert_eq!(
            run("code")["value"],
            json!({"kind": "text", "value": "1E2"}),
            "{mode}"
        );
        assert_eq!(run("same_code")["outcome"], "not_holds", "{mode}");
        assert_eq!(run("in_first")["outcome"], "holds", "{mode}");
    }
}

/// `module`'s `output` for one row per key `n`, on the dense path.
fn dense(module: &str, output: &str, n: Vec<i64>) -> DenseColumn {
    let artifact = CompiledProgramArtifact::from_rulespec_str(module).unwrap();
    let program = DenseCompiledProgram::from_artifact(&artifact, Some("Person")).unwrap();
    let period = Period {
        kind: PeriodKind::TaxYear,
        start: "2026-01-01".parse().unwrap(),
        end: "2026-12-31".parse().unwrap(),
    };
    let batch = DenseBatchSpec {
        row_count: n.len(),
        inputs: HashMap::from([("n".to_string(), DenseColumn::Integer(n))]),
        relations: HashMap::new(),
    };
    let mut result = program
        .execute(&period, batch, &[output.to_string()])
        .unwrap_or_else(|error| panic!("{output}: {error}"));
    match result.outputs.remove(output) {
        Some(DenseOutputValue::Scalar(column)) => column,
        other => panic!("{output}: {other:?}"),
    }
}

/// Dense takes a table's column type from its cells, so one number among the
/// texts would make every row a number.
#[test]
fn the_dense_path_keeps_a_text_table_text_and_a_number_table_numeric() {
    match dense(CODES, "code", vec![3, 1]) {
        DenseColumn::Text(values) => assert_eq!(
            values.iter().map(|text| &**text).collect::<Vec<_>>(),
            ["1A2", "1E2"]
        ),
        other => panic!("{other:?}"),
    }
    let rates = format!(
        "{}  - name: rate\n    kind: derived\n    entity: Person\n    dtype: Rate\n    period: Year\n    versions:\n      - effective_from: 2020-01-01\n        formula: subject[n]\n",
        parameter("    dtype: Rate\n", "values: { 1: '1E-2', 2: 3 }")
    );
    match dense(&rates, "rate", vec![2, 1]) {
        DenseColumn::Decimal(values) => assert_eq!(
            values,
            ["3", "0.01"].map(|text| text.parse::<rust_decimal::Decimal>().unwrap())
        ),
        other => panic!("{other:?}"),
    }
}

/// A module with one parameter, `subject`: `dtype` is its line for the type,
/// or nothing, and `body` is what its one version holds.
fn parameter(dtype: &str, body: &str) -> String {
    format!(
        "format: rulespec/v1\nrules:\n  - name: subject\n    kind: parameter\n    indexed_by: n\n    versions:\n      - effective_from: 2020-01-01\n        {body}\n{dtype}"
    )
}

/// The cells of `subject` as the compiled artifact holds them.
fn cells(module: &str) -> Result<Value, String> {
    let artifact =
        CompiledProgramArtifact::from_rulespec_str(module).map_err(|error| error.to_string())?;
    let subject = &artifact.program.parameters[0];
    assert_eq!(subject.name, "subject");
    Ok(serde_json::to_value(&subject.versions[0].values).unwrap())
}

#[test]
fn a_quoted_cell_with_an_exponent_follows_the_dtype() {
    let quoted = "values: { 1: '1E2', 2: '1e-7', 3: '1e' }";
    let read = |kind: &str| {
        json!({
            "1": {"kind": kind, "value": "1E2"},
            "2": {"kind": kind, "value": "1e-7"},
            // Not a number in any table.
            "3": {"kind": "text", "value": "1e"},
        })
    };
    for name in ["Text", "text", "String", "string"] {
        let module = parameter(&format!("    dtype: {name}\n"), quoted);
        assert_eq!(cells(&module).unwrap(), read("text"), "{name}");
    }
    // A missing or a misspelt type is a decimal, as everywhere in a module.
    for dtype in ["Rate", "Money", "Decimal", "Integer", "Count", "TEXT"] {
        let module = parameter(&format!("    dtype: {dtype}\n"), quoted);
        assert_eq!(cells(&module).unwrap(), read("decimal"), "{dtype}");
    }
    assert_eq!(cells(&parameter("", quoted)).unwrap(), read("decimal"));
}

#[test]
fn text_cells_keep_the_yaml_string() {
    let values = "values: { 1: '100', 2: '007', 3: \"1.50\", 4: '2025-01-01', 5: A1, 6: 'true' }";
    for dtype in ["Text", "text", "String", "string"] {
        let map = cells(&parameter(&format!("    dtype: {dtype}\n"), values)).unwrap();
        for (key, value) in [
            ("1", "100"),
            ("2", "007"),
            ("3", "1.50"),
            ("4", "2025-01-01"),
            ("5", "A1"),
            ("6", "true"),
        ] {
            assert_eq!(map[key], json!({"kind": "text", "value": value}), "{dtype}");
        }
    }
}

#[test]
fn other_tables_and_standalone_versions_keep_their_inference() {
    let values = "values: { 1: '007', 2: '1.50', 3: '2025-01-01', 4: '1E2', 5: true }";
    let mut expected = json!({
        "1": {"kind": "integer", "value": 7},
        "2": {"kind": "decimal", "value": "1.50"},
        "3": {"kind": "date", "value": "2025-01-01"},
        "4": {"kind": "decimal", "value": "1E2"},
        "5": {"kind": "bool", "value": true},
    });
    for dtype in ["", "    dtype: Rate\n"] {
        assert_eq!(cells(&parameter(dtype, values)).unwrap(), expected);
    }
    // The enclosing rule resolves exponents, so a standalone version keeps them as text.
    let version: axiom_rules_engine::rulespec::RuleVersion = serde_yaml::from_str(values).unwrap();
    expected["4"]["kind"] = json!("text");
    assert_eq!(serde_json::to_value(version.values).unwrap(), expected);
}

#[test]
fn leading_zeroes_distinguish_codes() {
    let module = CODES.replace("'1E2', 2: '10E1'", "'007', 2: '7'");
    for mode in ["explain", "fast"] {
        let inputs = json!({"district": {"kind": "text", "value": "007"}});
        let result = outputs(mode, &module, inputs, &["same_code", "in_first"]).unwrap();
        assert_eq!(result["same_code"]["outcome"], "not_holds");
        assert_eq!(result["in_first"]["outcome"], "holds");
    }
}

#[test]
fn a_text_cell_must_be_a_yaml_string() {
    let text = |values: &str| cells(&parameter("    dtype: Text\n", values));
    for bare in ["100", "1.5", "1e3", "true", "null", "[]", "{}"] {
        let error = text(&format!("values: {{ 1: 'A1', 2: {bare} }}")).unwrap_err();
        assert!(
            error.contains("cell 2") && error.contains("quotes"),
            "{error}"
        );
    }
    for (bare, spelled) in [("1e-7", "1e-7"), ("0.0000001", "1e-7"), ("1E+20", "1e20")] {
        let values = format!("values: {{ 1: 'A1', 2: {bare} }}");
        let error = text(&values).unwrap_err();
        assert!(
            error.contains(&format!(
                "rule `subject` is `Text`, but YAML reads its cell 2 as the number {spelled}; put the cell in quotes"
            )),
            "{error}"
        );
        assert!(
            cells(&parameter("    dtype: Rate\n", &values)).is_ok(),
            "{bare}"
        );
    }
}

/// A formula spells text in quotes of its own (`"'1E2'"`). In a `Text` rule one
/// that is a number with an exponent is refused, as it was before the engine
/// read exponents, so a code without those quotes is not a number in silence.
#[test]
fn a_formula_that_is_one_number_follows_the_dtype() {
    for formula in ["1e-7", "'1e-7'", "\"1E-7\"", "0.0000001", "' 1.0e-7 '"] {
        let body = format!("formula: {formula}");
        assert_eq!(
            cells(&parameter("    dtype: Rate\n", &body)).unwrap(),
            json!({"0": {"kind": "decimal", "value": "0.0000001"}}),
            "{formula}"
        );
        let refused = cells(&parameter("    dtype: Text\n", &body));
        assert!(refused.is_err(), "{formula}: {refused:?}");
    }
    assert_eq!(
        cells(&parameter("    dtype: Text\n", "formula: \"'1E2'\"")).unwrap(),
        json!({"0": {"kind": "text", "value": "1E2"}})
    );
    // The rule's own `formula`, with no list of versions.
    let own = "format: rulespec/v1\nrules:\n  - { name: subject, kind: parameter, dtype: Rate, effective_from: 2020-01-01, formula: '1.5E3' }\n";
    assert_eq!(
        cells(own).unwrap(),
        json!({"0": {"kind": "integer", "value": 1500}})
    );
    for longer in ["1 + 1e3", "1e3 + 1"] {
        assert!(cells(&parameter("", &format!("formula: {longer}"))).is_err());
    }
}

/// A pin says its own kind, and nothing reads its text as another.
#[test]
fn a_pinned_text_stays_text() {
    for mode in ["explain", "fast"] {
        let artifact = CompiledProgramArtifact::from_rulespec_str(CODES).unwrap();
        let pinned = json!({"kind": "text", "value": "10E1"});
        let outputs = answer(
            artifact,
            mode,
            json!({"n": {"kind": "integer", "value": 1}}),
            json!([{"rule": "code", "value": pinned}]),
            &["code"],
        )
        .unwrap();
        assert_eq!(outputs["code"]["value"], pinned, "{mode}");
    }
}

struct Modules(HashMap<String, String>);

impl ModuleSource for Modules {
    fn load(&self, target: &str) -> Result<Option<String>, SourceError> {
        Ok(self.0.get(target).cloned())
    }
}

/// `sets` puts one module's table in the place of another's. The cells keep
/// the type their own rule gave them.
#[test]
fn a_table_that_sets_another_keeps_its_cells() {
    for (dtype, kind) in [("Text", "text"), ("Rate", "decimal")] {
        let table = |name: &str, values: &str| {
            format!(
                "  - name: {name}\n    kind: parameter\n    dtype: {dtype}\n    indexed_by: n\n    versions:\n      - effective_from: 2020-01-01\n        values: {values}\n"
            )
        };
        let modules = Modules(HashMap::from([
            (
                "us:regulations/1/slot".to_string(),
                format!(
                    "format: rulespec/v1\nrules:\n{}",
                    table("slot", "{ 1: '1E1' }")
                ),
            ),
            (
                "us-co:policies/own".to_string(),
                format!(
                    "format: rulespec/v1\nimports:\n  - us:regulations/1/slot\nrules:\n{}  - name: own_sets_slot\n    kind: source_relation\n    source_relation:\n      type: sets\n      target: us:regulations/1/slot#slot\n      authority: state\n      value: us-co:policies/own#own\n      basis:\n        delegation: us:regulations/1/slot#slot_delegation\n",
                    table("own", "{ 1: '1E2', 2: '10E1' }")
                ),
            ),
        ]));
        let artifact =
            CompiledProgramArtifact::from_rulespec_with_source("us-co:policies/own", &modules)
                .unwrap();
        let slot = artifact
            .program
            .parameters
            .iter()
            .find(|parameter| parameter.id.as_deref() == Some("us:regulations/1/slot#slot"))
            .unwrap();
        assert_eq!(
            serde_json::to_value(&slot.versions[0].values).unwrap(),
            json!({
                "1": {"kind": kind, "value": "1E2"},
                "2": {"kind": kind, "value": "10E1"},
            }),
            "{dtype}"
        );
    }
}

/// `Decimal` alone stops at the digit it rounds on and never sees the
/// exponent: it read this as 7.628695852107681.
#[test]
fn an_exponent_after_more_digits_than_a_decimal_holds_is_not_dropped() {
    for mode in ["explain", "fast"] {
        let value = run(mode, "1", "7.628695852107681000000000000001e-13").unwrap();
        assert_eq!(value["value"], "0.0000000000007628695852107681", "{mode}");
    }
}

/// The spellings of Python (`1e-07`), JavaScript (`1e+21`) and Java (`1.0E-7`),
/// and the ends of the range.
#[test]
fn other_languages_spellings_and_the_ends_of_the_range_are_read() {
    for (text, plain) in [
        ("1e-07", "0.0000001"),
        ("1e+21", "1000000000000000000000"),
        ("1.0E-7", "0.0000001"),
        ("1.50e2", "150"),
        ("-0e5", "0"),
        ("000e0", "0"),
        ("1e28", "10000000000000000000000000000"),
        (
            "7.9228162514264337593543950335e28",
            "79228162514264337593543950335",
        ),
        ("1e-28", "0.0000000000000000000000000001"),
        ("5e-29", "0.0000000000000000000000000001"),
        ("4e-29", "0"),
    ] {
        for mode in ["explain", "fast"] {
            let value = run(mode, "1", text).unwrap_or_else(|error| panic!("{text}: {error}"));
            assert_eq!(value["value"], plain, "{mode} {text}");
        }
    }
    for text in [
        "1e29",
        "1e400",
        "7.9228162514264337593543950336e28",
        " 1e3",
        "1_0e3",
    ] {
        assert!(run("explain", "1", text).is_err(), "{text}");
    }
}

/// As an input, as a string in a formula and in an interval table's `Text`
/// column.
#[test]
fn other_text_that_looks_like_a_number_stays_text() {
    let module = "format: rulespec/v1
rules:
  - name: bands
    kind: interval_table
    input: x
    boundary_dtype: Decimal
    columns:
      code: { dtype: Text }
    versions:
      - effective_from: 2020-01-01
        values:
          - { key: 1, lower: 0, upper: '2e2', values: { code: '1E2' } }
          - { key: 2, lower: 200, upper: null, values: { code: '100' } }
  - name: literal
    kind: derived
    entity: Person
    dtype: Judgment
    period: Year
    versions:
      - effective_from: 2020-01-01
        formula: district == '1E2'
  - name: cell
    kind: derived
    entity: Person
    dtype: Judgment
    period: Year
    versions:
      - effective_from: 2020-01-01
        formula: district == bands.value(x, 'code')
";
    for (district, outcome) in [("1E2", "holds"), ("100", "not_holds"), ("1e2", "not_holds")] {
        let inputs = json!({
            "district": {"kind": "text", "value": district},
            "x": {"kind": "decimal", "value": "1.99e2"},
        });
        for mode in ["explain", "fast"] {
            let outputs = outputs(mode, module, inputs.clone(), &["literal", "cell"]).unwrap();
            assert_eq!(outputs["literal"]["outcome"], outcome, "{mode} {district}");
            assert_eq!(outputs["cell"]["outcome"], outcome, "{mode} {district}");
        }
    }
}

/// YAML spells a bare cell below 0.00001 with an exponent even when the module
/// writes it out.
#[test]
fn a_small_plain_number_in_a_module_reads_as_written() {
    let plain = run_module("0.0000025", "200");
    assert_eq!(plain, run_module("2.5e-6", "2E+2"));
    assert_eq!(plain["bare"], json!("0.0005"));
}

/// The fallback of an input that has none in the data.
#[test]
fn a_fallback_value_takes_an_exponent() {
    let program = json!({
        "derived": [{
            "name": "amount", "entity": "Person", "dtype": "decimal", "unit": null,
            "semantics": "scalar",
            "expr": {"kind": "input_or_else", "name": "wages",
                "default": {"kind": "decimal", "value": "2.5e-3"}},
        }],
    });
    let artifact =
        CompiledProgramArtifact::compile(serde_json::from_value(program).unwrap()).unwrap();
    let outputs = answer(artifact, "explain", json!({}), json!([]), &["amount"]).unwrap();
    assert_eq!(
        outputs["amount"]["value"],
        json!({"kind": "decimal", "value": "0.0025"})
    );
}

/// The plain digits of `1e19` are a whole number that an `i64` cannot hold, and
/// a formula takes no other. A cell takes it.
#[test]
fn a_formula_that_is_a_whole_number_must_fit_in_64_bits() {
    let read = |body: &str| cells(&parameter("    dtype: Decimal\n", body));
    assert_eq!(
        read("formula: 1e16").unwrap(),
        json!({"0": {"kind": "integer", "value": 10_000_000_000_000_000_i64}})
    );
    let error = read("formula: 1e19").unwrap_err();
    assert!(error.contains("number too large"), "{error}");
    assert_eq!(
        read("values: { 1: 1e19 }").unwrap(),
        json!({"1": {"kind": "decimal", "value": "1e19"}})
    );
}
