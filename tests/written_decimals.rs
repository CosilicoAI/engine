//! A bare number in a module keeps the digits it is written with (#80). YAML
//! reads one that has a point or an exponent as an `f64`, which drops some.

use std::collections::HashMap;
use std::str::FromStr;

use axiom_rules_engine::api::{CompiledExecutionRequest, execute_compiled_request};
use axiom_rules_engine::compile::CompiledProgramArtifact as Artifact;
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseOutputValue,
};
use axiom_rules_engine::model::{Period, PeriodKind};
use axiom_rules_engine::source::{ModuleSource, SourceError};
use proptest::prelude::*;
use rust_decimal::Decimal;
use serde_json::{Value, json};

/// A table, a parameter and a rule that are one number, and an interval table,
/// each holding `number`. The second cell is an alias of the first.
fn module(number: &str) -> String {
    format!(
        "format: rulespec/v1
rules:
  - {{name: cells, kind: parameter, dtype: Decimal, indexed_by: n, versions: [
      {{effective_from: 2026-01-01, values: {{1: &cell {number}, 2: *cell}}}}]}}
  - name: whole
    kind: parameter
    dtype: Decimal
    versions:
      - effective_from: 2026-01-01
        formula: {number}
  - {{name: rule, kind: derived, entity: Person, dtype: Decimal, period: Month,
     effective_from: 2026-01-01, formula: {number}}}
  - name: lookup
    kind: derived
    entity: Person
    dtype: Decimal
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: cells[2]
  - name: bands
    kind: interval_table
    input: x
    boundary_dtype: Decimal
    columns: {{rate: {{dtype: Decimal}}}}
    versions:
      - effective_from: 2026-01-01
        values:
          - {{key: 1, lower: null, upper: {number}, values: {{rate: {number}}}}}
          - {{key: 2, lower: {number}, upper: null, values: {{rate: 0}}}}
"
    )
}

/// What the artifact holds in each of those places.
fn held(artifact: &Artifact) -> Vec<Value> {
    let program = serde_json::to_value(&artifact.program).unwrap();
    let parameter = |index: usize| &program["parameters"][index]["versions"][0]["values"];
    let row = |index: usize| &program["interval_tables"][0]["versions"][0]["values"][index];
    vec![
        parameter(0)["1"]["value"].clone(),
        parameter(0)["2"]["value"].clone(),
        parameter(1)["0"]["value"].clone(),
        row(0)["upper"].clone(),
        row(0)["values"]["rate"]["value"].clone(),
        row(1)["lower"].clone(),
    ]
}

/// `lookup` and `rule` in explain, fast and dense.
fn answers(artifact: Artifact) -> Vec<Decimal> {
    let names = ["lookup", "rule"].map(str::to_string);
    let mut values = Vec::new();
    for mode in ["explain", "fast"] {
        let request: CompiledExecutionRequest = serde_json::from_value(json!({
            "mode": mode, "dataset": {}, "queries": [{"entity_id": "p", "outputs": names,
            "period": {"period_kind": "month", "start": "2026-01-01", "end": "2026-02-01"}}]}))
        .unwrap();
        let response = execute_compiled_request(artifact.clone(), request).unwrap();
        for name in &names {
            let output = serde_json::to_value(&response.results[0].outputs[name]).unwrap();
            values.push(output["value"]["value"].as_str().unwrap().parse().unwrap());
        }
    }
    let dense = DenseCompiledProgram::from_artifact(&artifact, Some("Person")).unwrap();
    let date = |text: &str| text.parse().unwrap();
    let period = Period {
        kind: PeriodKind::Month,
        start: date("2026-01-01"),
        end: date("2026-02-01"),
    };
    let batch = DenseBatchSpec {
        row_count: 1,
        inputs: HashMap::new(),
        relations: HashMap::new(),
    };
    let result = dense.execute(&period, batch, &names).unwrap();
    for name in &names {
        match &result.outputs[name] {
            DenseOutputValue::Scalar(DenseColumn::Decimal(column)) => values.push(column[0]),
            other => panic!("{other:?}"),
        }
    }
    values
}

/// Numbers that an `f64` cannot hold, and their plain digits.
const LOST: [(&str, &str); 9] = [
    ("1234567890123456.75", "1234567890123456.75"),
    // YAML and Rust print the `f64` of this one differently.
    ("600000000000000.3", "600000000000000.3"),
    ("0.1234567890123456789", "0.1234567890123456789"),
    (
        "0.1000000000000000055511151231",
        "0.1000000000000000055511151231",
    ),
    ("+0.30000000000000000001", "0.30000000000000000001"),
    (".12345678901234567891", "0.12345678901234567891"),
    ("9007199254740993.", "9007199254740993.0"),
    ("1.2345678901234567891e-2", "0.012345678901234567891"),
    (".12345678901234567891E+1", "1.2345678901234567891"),
];

#[test]
fn a_bare_number_keeps_its_digits_wherever_one_is_read() {
    for (written, digits) in LOST {
        let artifact = Artifact::from_rulespec_str(&module(written)).unwrap();
        let found = held(&artifact).iter().map(canonical).collect::<Vec<_>>();
        assert_eq!(found, vec![canonical(&json!(digits)); 6], "{written}");
        let exact = Decimal::from_str(digits).unwrap();
        assert_eq!(answers(artifact), [exact; 6], "{written}");
    }
}

/// The digits of a number and the power of ten they stand at, without spare
/// zeros, read from its text alone: `-1.50e2` is `(true, "15", 1)`.
fn canonical(number: &Value) -> (bool, String, i64) {
    let text = number.as_str().expect("decimal text");
    let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let unsigned = mantissa.trim_start_matches(['+', '-']);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let digits = format!("{whole}{fraction}");
    let kept = digits.trim_end_matches('0');
    let power = exponent.parse::<i64>().unwrap() - fraction.len() as i64;
    let power = power + (digits.len() - kept.len()) as i64;
    let digits = kept.trim_start_matches('0').to_string();
    (mantissa.starts_with('-'), digits, power)
}

/// A number that YAML read exactly keeps the text its artifacts already have.
#[test]
fn a_number_yaml_read_exactly_is_stored_as_before() {
    for (written, stored) in [
        ("0.10", "0.1"),
        ("7.50", "7.5"),
        ("1000.", "1000.0"),
        (".5e3", "500.0"),
        ("0.0000025", "2.5e-6"),
        ("123456789012345.6", "123456789012345.6"),
    ] {
        let artifact = Artifact::from_rulespec_str(&module(written)).unwrap();
        let mut held = held(&artifact);
        // A formula takes no exponent, so main gives it the plain digits.
        assert_eq!(canonical(&held.remove(2)), canonical(&json!(stored)));
        assert_eq!(held, vec![json!(stored); 5], "{written}");
    }
}

/// The digits do not turn a number into quoted text, which a `Text` column takes.
#[test]
fn a_long_number_is_still_a_number() {
    let text = module(LOST[0].0).replace("rate: {dtype: Decimal}", "rate: {dtype: Text}");
    let error = Artifact::from_rulespec_str(&text).unwrap_err().to_string();
    let expected = "column `rate` holds text, not 1234567890123456.75";
    assert!(error.contains(expected), "{error}");
}

struct Modules([(&'static str, String); 2]);

impl ModuleSource for Modules {
    fn load(&self, target: &str) -> Result<Option<String>, SourceError> {
        let found = self.0.iter().find(|(name, _)| *name == target);
        Ok(found.map(|(_, text)| text.clone()))
    }
}

/// An imported module, and a composition with one.
#[test]
fn every_loader_keeps_the_digits() {
    let (written, digits) = LOST[0];
    let root = "format: rulespec/v1\nimports: ['us:policies/example/numbers']\nrules: []\n";
    let modules = Modules([
        ("us:policies/example/root", root.to_string()),
        ("us:policies/example/numbers", module(written)),
    ]);
    let artifact = Artifact::from_rulespec_with_source(modules.0[0].0, &modules).unwrap();
    assert_eq!(held(&artifact), vec![json!(digits); 6]);

    let directory = std::env::temp_dir().canonicalize().unwrap();
    let directory = directory.join(format!("written-decimals-{}", std::process::id()));
    let checkout = directory.join("rulespec-us");
    std::fs::create_dir_all(checkout.join("us/policies/example")).unwrap();
    std::fs::write(
        checkout.join("us/policies/example/numbers.yaml"),
        "format: rulespec/v1\nrules: []\n",
    )
    .unwrap();
    let program = directory.join("composition.yaml");
    let composition = module(written).replace(
        "rules:\n",
        "module: {kind: composition}\nimports: ['us:policies/example/numbers']\nrules:\n",
    );
    std::fs::write(&program, composition).unwrap();
    let roots = axiom_rules_engine::rulespec::CanonicalRuleSpecRoots::new([&checkout]).unwrap();
    let composed = Artifact::from_composed_rulespec_file(&program, &roots);
    std::fs::remove_dir_all(&directory).unwrap();
    assert_eq!(held(&composed.unwrap()), vec![json!(digits); 6]);
}

proptest! {
    /// Whatever its digits, sign and exponent, up to what a `Decimal` holds.
    #[test]
    fn a_cell_holds_the_number_that_was_written(
        whole in "[1-9][0-9]{0,17}", fraction in "[0-9]{1,10}", exponent in -9_i32..=1,
        negative in any::<bool>(), scientific in any::<bool>(),
    ) {
        let sign = if negative { "-" } else { "" };
        let exponent = if scientific { format!("e{exponent}") } else { String::new() };
        let written = format!("{sign}{whole}.{fraction}{exponent}");
        let artifact = Artifact::from_rulespec_str(&format!(
            "format: rulespec/v1
rules: [{{name: cells, kind: parameter, dtype: Decimal, indexed_by: n, versions: [
  {{effective_from: 2026-01-01, values: {{1: {written}}}}}]}}]
"
        ))
        .unwrap();
        let program = serde_json::to_value(&artifact.program).unwrap();
        let cell = &program["parameters"][0]["versions"][0]["values"]["1"]["value"];
        // A whole number is stored as an integer.
        let cell = cell.as_str().map_or_else(|| json!(cell.to_string()), |text| json!(text));
        prop_assert_eq!(canonical(&cell), canonical(&json!(written)));
    }
}

#[test]
fn malformed_yaml_reports_the_readers_error() {
    for text in [
        module("7.5").replace("2: *cell", "1: *cell"),
        module("1234567890123456789012345678"),
    ] {
        let expected = serde_yaml::from_str::<serde_yaml::Value>(&text)
            .unwrap_err()
            .to_string();
        let error = Artifact::from_rulespec_str(&text).unwrap_err().to_string();
        assert!(
            error.contains(&expected),
            "{error} should contain {expected}"
        );
    }
}

#[test]
fn tagged_containers_keep_digits_through_execution() {
    let number = LOST[0].0;
    for (before, after) in [
        ("format:", "!custom\nformat:"),
        ("rules:", "rules: !custom"),
        ("values: {1:", "values: !!map {1:"),
        ("values:\n", "values: !!seq\n"),
        ("- {name:", "- !custom {name:"),
        ("versions:", "versions: !custom"),
        ("{effective_from:", "!custom {effective_from:"),
        ("- {key:", "- !custom {key:"),
        ("values: {rate:", "values: !custom {rate:"),
    ] {
        let text = module(number).replace(before, after);
        let artifact = Artifact::from_rulespec_str(&text).unwrap();
        assert_eq!(held(&artifact), vec![json!(number); 6], "{after}");
        assert_eq!(answers(artifact), [number.parse::<Decimal>().unwrap(); 6]);
    }
}

#[test]
fn repairs_preserve_string_names() {
    for name in ["NULL", "TRUE"] {
        let text = module(LOST[0].0).replace("name: whole", &format!("name: {name}"));
        let artifact = Artifact::from_rulespec_str(&text).unwrap();
        assert_eq!(held(&artifact), vec![json!(LOST[0].0); 6]);
        let sibling = text.replace("formula: 1234567890123456.75", "formula: 7.5");
        assert_eq!(
            held(&Artifact::from_rulespec_str(&sibling).unwrap())[2],
            json!("7.5")
        );
    }
}

#[test]
fn unchanged_numbers_and_unrelated_fields_preserve_names() {
    for label in ["7.5", LOST[0].0] {
        let text = module("7.5").replace("name: whole", &format!("name: NULL\n    label: {label}"));
        let artifact = Artifact::from_rulespec_str(&text).unwrap();
        assert_eq!(held(&artifact), vec![json!("7.5"); 6]);
    }
}

#[test]
fn tags_cannot_supply_digits() {
    for tag in ["!written%20number", "!custom"] {
        for (before, after) in [
            ("&cell 7.5", format!("&cell {tag} '42'")),
            ("formula: 7.5", format!("formula: {tag} '2 + 3'")),
            ("upper: 7.5", format!("upper: {tag} '7.5'")),
            ("rate: 7.5", format!("rate: {tag} '7.5'")),
        ] {
            let text = module("7.5").replace(before, &after);
            assert!(Artifact::from_rulespec_str(&text).is_err(), "{after}");
        }
    }
}

#[test]
fn decimal_precision_limits_and_yaml_printing() {
    for (input, expected) in [
        ("600000000000000.25", "600000000000000.25"),
        (
            "1234567890123456789012345678.91",
            "1234567890123456789012345678.9",
        ),
    ] {
        let artifact = Artifact::from_rulespec_str(&module(input)).unwrap();
        assert_eq!(held(&artifact), vec![json!(expected); 6]);
    }
}

#[test]
fn integer_cells_stay_integers_and_overflow_is_an_error() {
    let artifact = Artifact::from_rulespec_str(&module("9007199254740993")).unwrap();
    assert_eq!(held(&artifact)[0], json!(9007199254740993_i64));
    assert!(Artifact::from_rulespec_str(&module("1e100")).is_err());
}

#[test]
fn an_integer_column_still_reads_a_whole_exponent_as_an_integer() {
    let text =
        module("9.007199254740993e15").replace("rate: {dtype: Decimal}", "rate: {dtype: Integer}");
    let artifact = Artifact::from_rulespec_str(&text).unwrap();
    assert_eq!(held(&artifact)[4], json!(9007199254740993_i64));
}

#[test]
fn later_parameter_key_wins_over_a_tagged_key() {
    let text = module("7.5")
        .replace(
            "1: &cell 7.5, 2: *cell",
            "!k 1: 1234567890123456.75, 1: 7.5",
        )
        .replace("cells[2]", "cells[1]");
    let artifact = Artifact::from_rulespec_str(&text).unwrap();
    assert_eq!(answers(artifact), [Decimal::new(75, 1); 6]);
}

fn check_later_row_key(before: &str, after: &str) {
    let text = module("7.5").replace(before, after);
    let artifact = Artifact::from_rulespec_str(&text).unwrap();
    assert_eq!(held(&artifact), vec![json!("7.5"); 6]);
}

#[test]
fn later_column_wins_over_a_tagged_key() {
    check_later_row_key("rate: 7.5", "!t rate: 1234567890123456.75, rate: 7.5");
}

#[test]
fn later_row_values_win_over_a_tagged_key() {
    check_later_row_key(
        "values: {rate: 7.5}",
        "!t values: {rate: 1234567890123456.75}, values: {rate: 7.5}",
    );
}

#[test]
fn later_lower_bound_wins_over_a_tagged_key() {
    check_later_row_key("lower: 7.5", "!t lower: 1234567890123456.75, lower: 7.5");
}

#[test]
fn a_decimal_column_keeps_a_whole_exponent_as_a_decimal() {
    use axiom_rules_engine::spec::ScalarValueSpec;

    let artifact = Artifact::from_rulespec_str(&module("9.007199254740993e15")).unwrap();
    let row = &artifact.program.interval_tables[0].versions[0].values[0];
    assert_eq!(
        row.values["rate"],
        ScalarValueSpec::Decimal {
            value: "9007199254740993".to_owned()
        }
    );
}

#[test]
fn lowering_reports_a_missing_discriminator_for_a_repeated_key() {
    use axiom_rules_engine::rulespec::{RuleSpecError, lower_rulespec_str};

    let text = module("7.5").replace("2: *cell", "1: *cell");
    assert!(matches!(
        lower_rulespec_str(&text),
        Err(RuleSpecError::MissingDiscriminator)
    ));
}
