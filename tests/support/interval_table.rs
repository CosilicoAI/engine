//! Compile a module that reads interval tables and answer it on every
//! evaluator: explain, fast, dense decimal and dense `f64`.

use std::collections::HashMap;
use std::str::FromStr;

use axiom_rules_engine::api::{
    ExecutionMode, ExecutionQuery, ExecutionRequest, ExecutionResponse, OutputValue,
    execute_request,
};
use axiom_rules_engine::compile::CompiledProgramArtifact;
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseExecutionResult, DenseOutputValue,
};
use axiom_rules_engine::spec::{
    DatasetSpec, InputRecordSpec, IntervalSpec, PeriodKindSpec, PeriodSpec, ProgramSpec,
    ScalarValueSpec,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;

pub fn date(text: &str) -> NaiveDate {
    NaiveDate::from_str(text).expect("a date")
}

pub fn decimal(text: &str) -> Decimal {
    Decimal::from_str(text).expect("a decimal")
}

pub fn year(year: i32) -> PeriodSpec {
    PeriodSpec {
        kind: PeriodKindSpec::TaxYear,
        start: date(&format!("{year}-01-01")),
        end: date(&format!("{year}-12-31")),
    }
}

pub fn compile(module: &str) -> CompiledProgramArtifact {
    CompiledProgramArtifact::from_rulespec_str(module)
        .unwrap_or_else(|error| panic!("the module compiles: {error}\n{module}"))
}

pub fn refusal(module: &str) -> String {
    match CompiledProgramArtifact::from_rulespec_str(module) {
        Ok(_) => panic!("the module must be refused\n{module}"),
        Err(error) => error.to_string(),
    }
}

/// A `Person` rule in force from 2020.
pub fn rule(name: &str, dtype: &str, formula: &str) -> String {
    format!(
        "  - name: {name}\n    kind: derived\n    entity: Person\n    dtype: {dtype}\n    period: Year\n    versions:\n      - effective_from: 2020-01-01\n        formula: '{formula}'\n"
    )
}

pub fn request(
    program: &ProgramSpec,
    mode: ExecutionMode,
    period: &PeriodSpec,
    outputs: &[&str],
    xs: &[Decimal],
) -> ExecutionRequest {
    let id = |row: usize| format!("p{row}");
    ExecutionRequest {
        relation_binding: Default::default(),
        mode,
        program: program.clone(),
        dataset: DatasetSpec {
            inputs: xs
                .iter()
                .enumerate()
                .map(|(row, x)| InputRecordSpec {
                    name: "x".to_string(),
                    entity: "Person".to_string(),
                    entity_id: id(row),
                    interval: IntervalSpec {
                        start: period.start,
                        end: period.end,
                    },
                    value: ScalarValueSpec::Decimal {
                        value: x.to_string(),
                    },
                })
                .collect(),
            ..Default::default()
        },
        queries: (0..xs.len())
            .map(|row| ExecutionQuery {
                assessment_date: None,
                entity_id: id(row),
                period: period.clone(),
                outputs: outputs.iter().map(ToString::to_string).collect(),
            })
            .collect(),
    }
}

/// A value with its type, so an integer never passes for a decimal.
fn text(value: &ScalarValueSpec) -> String {
    match value {
        ScalarValueSpec::Bool { value } => format!("bool {value}"),
        ScalarValueSpec::Integer { value } => format!("integer {value}"),
        ScalarValueSpec::Decimal { value } => format!("decimal {}", decimal(value).normalize()),
        ScalarValueSpec::Text { value } => format!("text {value}"),
        ScalarValueSpec::Date { value } => format!("date {value}"),
    }
}

fn column(column: &DenseColumn) -> Vec<String> {
    match column {
        DenseColumn::Bool(values) => values.iter().map(|value| format!("bool {value}")).collect(),
        DenseColumn::Integer(values) => values.iter().map(|v| format!("integer {v}")).collect(),
        DenseColumn::Decimal(values) => values
            .iter()
            .map(|value| format!("decimal {}", value.normalize()))
            .collect(),
        DenseColumn::Exact(_) => panic!("execution returns fractions as decimals"),
        DenseColumn::Float(values) => values.iter().map(|v| format!("float {v}")).collect(),
        DenseColumn::Text(values) => values.iter().map(|v| format!("text {v}")).collect(),
        DenseColumn::Date(values) => values.iter().map(|v| format!("date {v}")).collect(),
    }
}

fn responses(response: &ExecutionResponse, outputs: &[&str]) -> Vec<Vec<String>> {
    outputs
        .iter()
        .map(|output| {
            response
                .results
                .iter()
                .map(|result| match &result.outputs[*output] {
                    OutputValue::Scalar { value, .. } => text(value),
                    other => panic!("expected a scalar, got {other:?}"),
                })
                .collect()
        })
        .collect()
}

fn dense_columns(result: &DenseExecutionResult, outputs: &[&str]) -> Vec<Vec<String>> {
    outputs
        .iter()
        .map(|output| match &result.outputs[*output] {
            DenseOutputValue::Scalar(values) => column(values),
            other => panic!("expected a scalar, got {other:?}"),
        })
        .collect()
}

/// A decimal the `f64` mode may miss by rounding; anything else exactly.
fn near(exact: &str, float: &str) -> bool {
    let (Some(exact), Some(float)) = (exact.strip_prefix("decimal "), float.strip_prefix("float "))
    else {
        return exact == float;
    };
    let exact: f64 = exact.parse().expect("a number");
    let float: f64 = float.parse().expect("a number");
    (exact - float).abs() <= 1e-7 * exact.abs().max(1.0)
}

type Answers = Result<Vec<Vec<String>>, String>;

/// Each output's value for each `x`, or the error, once the evaluators agree
/// on it.
pub fn evaluate(
    artifact: &CompiledProgramArtifact,
    period: &PeriodSpec,
    outputs: &[&str],
    xs: &[Decimal],
) -> Answers {
    let exact = evaluate_exact(artifact, period, outputs, xs);
    let (dense, batch) = dense(artifact, xs);
    let names = outputs.iter().map(ToString::to_string).collect::<Vec<_>>();
    let float = dense
        .execute_f64(&period.to_model().expect("a period"), batch, &names)
        .map(|result| dense_columns(&result, outputs))
        .map_err(|error| error.to_string());
    match (&exact, &float) {
        (Ok(exact), Ok(float)) => {
            for (exact, float) in exact.iter().flatten().zip(float.iter().flatten()) {
                assert!(
                    near(exact, float),
                    "explain {exact}, dense f64 {float}, x in {xs:?}"
                );
            }
        }
        _ => assert_eq!(exact, float, "explain and dense f64, x in {xs:?}"),
    }
    exact
}

fn dense(
    artifact: &CompiledProgramArtifact,
    xs: &[Decimal],
) -> (DenseCompiledProgram, DenseBatchSpec) {
    let dense = DenseCompiledProgram::from_artifact(artifact, Some("Person"))
        .expect("the program compiles for dense");
    let batch = DenseBatchSpec {
        row_count: xs.len(),
        inputs: HashMap::from([("x".to_string(), DenseColumn::Decimal(xs.to_vec()))]),
        relations: HashMap::new(),
    };
    (dense, batch)
}

/// `evaluate` without the `f64` mode, which can put a value beside a bound in
/// the other row.
pub fn evaluate_exact(
    artifact: &CompiledProgramArtifact,
    period: &PeriodSpec,
    outputs: &[&str],
    xs: &[Decimal],
) -> Answers {
    let run = |mode| {
        execute_request(request(&artifact.program, mode, period, outputs, xs))
            .map_err(|error| error.to_string())
    };
    let explain = run(ExecutionMode::Explain).map(|response| responses(&response, outputs));
    let fast = run(ExecutionMode::Fast);
    if let (Ok(values), Ok(response)) = (&explain, &fast) {
        // Bulk columns hold no dates, so only those send fast to explain.
        let dates = values
            .iter()
            .flatten()
            .any(|value| value.starts_with("date"));
        assert_eq!(
            response.metadata.actual_mode,
            if dates {
                ExecutionMode::Explain
            } else {
                ExecutionMode::Fast
            },
            "{:?}",
            response.metadata.fallback_reason
        );
    }
    let fast = fast.map(|response| responses(&response, outputs));
    assert_eq!(explain, fast, "explain and fast, x in {xs:?}");

    let (dense, batch) = dense(artifact, xs);
    let names = outputs.iter().map(ToString::to_string).collect::<Vec<_>>();
    let decimal = dense
        .execute(&period.to_model().expect("a period"), batch, &names)
        .map(|result| dense_columns(&result, outputs))
        .map_err(|error| error.to_string());
    assert_eq!(explain, decimal, "explain and dense decimal, x in {xs:?}");
    explain
}
