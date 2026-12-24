//! Exact fractions: a quotient that does not end in decimal keeps its exact
//! value through arithmetic, rules and comparisons
//! (TheAxiomFoundation/axiom-rules-engine#318).
//!
//! `docs/execution-semantics.md` ("Exact fractions") is the contract. The
//! exact value decides every comparison, choice, rounding and key; a written
//! value shows the exact value when a decimal can hold it, and otherwise the
//! digits the engine printed before, unless those have drifted from the value.
//! Explain, fast and decimal dense agree, and a sum over related entities does
//! not depend on their order once one of them is a fraction.
//!
//! Three parts: the issue's rules at, above and below their thresholds; named
//! cases for every place a number is read (relations, lifetimes, table keys,
//! rounding, traces, pins) and every limit; and properties over random programs
//! and members. Programs that divide, and sums with a fraction in them, are
//! checked against an exact rational evaluator written here, which shares no
//! code with the engine's, and programs that do not divide against plain decimal
//! arithmetic, which is how the engine computed all of them before.
//!
//! `AXIOM_FRACTION_CASES=<n>` sets each property's case count and
//! `AXIOM_FRACTION_SEED=<u64>` its seed; the default seed is fixed, so CI is
//! deterministic.

use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::str::FromStr;

use axiom_rules_engine::api::{
    CompiledExecutionRequest, DerivedTraceNode, ExecutionMode, ExecutionQuery, ExecutionRequest,
    OutputValue, RulePin, execute_compiled_request, execute_request,
};
use axiom_rules_engine::compile::CompiledProgramArtifact;
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseExecutionResult, DenseOutputValue,
    DenseRelationBatchSpec, DenseRelationKey,
};
use axiom_rules_engine::depth::with_suspend_depth;
use axiom_rules_engine::model::JudgmentOutcome;
use axiom_rules_engine::spec::{
    DatasetSpec, InputRecordSpec, IntervalSpec, JudgmentOutcomeSpec, PeriodKindSpec, PeriodSpec,
    RelationRecordSpec, ScalarValueSpec,
};
use num_bigint::BigInt;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestCaseError, TestRng, TestRunner};
use rust_decimal::Decimal;

// ---------------------------------------------------------------------------
// Harness: one program, one dataset, three evaluators.
// ---------------------------------------------------------------------------

fn decimal(value: &str) -> Decimal {
    Decimal::from_str(value).expect("valid decimal")
}

fn period() -> PeriodSpec {
    PeriodSpec {
        kind: PeriodKindSpec::Month,
        start: chrono::NaiveDate::from_ymd_opt(2026, 1, 1).expect("date"),
        end: chrono::NaiveDate::from_ymd_opt(2026, 1, 31).expect("date"),
    }
}

/// A rule: `(name, dtype, extra keys, formula)`.
type Rule<'a> = (&'a str, &'a str, &'a str, &'a str);

fn rule(entity: &str, (name, dtype, extra, formula): &Rule) -> String {
    let formula = formula.replace('\n', "\n          ");
    format!(
        "  - name: {name}\n    kind: derived\n    entity: {entity}\n    dtype: {dtype}\n    period: Month\n{extra}    versions:\n      - effective_from: '2026-01-01'\n        formula: |-\n          {formula}\n"
    )
}

/// A module of household rules, over a table and a relation some of them read.
fn module(rules: &[Rule]) -> String {
    let mut source = String::from(
        "format: rulespec/v1
units:
  - name: USD
    kind: currency
    minor_units: 2
  - name: JPY
    kind: currency
    minor_units: 0
rules:
  - name: member_of_household
    kind: data_relation
    data_relation:
      arity: 2
      arguments: [Person, Household]
  - name: allotment_table
    kind: parameter
    dtype: Money
    indexed_by: household_size
    versions:
      - effective_from: '2026-01-01'
        values: {1: 100, 2: 200, 3: 300}
",
    );
    for each in rules {
        source.push_str(&rule("Household", each));
    }
    source
}

/// One answer as every evaluator spells it: a judgment's outcome, or a
/// number without trailing zeros.
fn outcome(output: &OutputValue) -> String {
    match output {
        OutputValue::Judgment { outcome, .. } => match outcome {
            JudgmentOutcomeSpec::Holds => "holds",
            JudgmentOutcomeSpec::NotHolds => "not_holds",
            JudgmentOutcomeSpec::Undetermined => "undetermined",
        }
        .to_string(),
        OutputValue::Scalar { value, .. } => match value {
            ScalarValueSpec::Decimal { value } => value.clone(),
            ScalarValueSpec::Integer { value } => value.to_string(),
            other => panic!("expected a number, got {other:?}"),
        },
    }
}

fn dense_outcome(output: &DenseOutputValue, row: usize) -> String {
    match output {
        DenseOutputValue::Judgment(values) => match values[row] {
            JudgmentOutcome::Holds => "holds",
            JudgmentOutcome::NotHolds => "not_holds",
            JudgmentOutcome::Undetermined => "undetermined",
        }
        .to_string(),
        DenseOutputValue::Scalar(DenseColumn::Decimal(values)) => {
            values[row].normalize().to_string()
        }
        DenseOutputValue::Scalar(DenseColumn::Integer(values)) => values[row].to_string(),
        other => panic!("expected a decimal, integer or judgment column, got {other:?}"),
    }
}

/// A number as a formula spells it. The parser reads a whole number into 64
/// bits, so a wider one takes a decimal point.
fn literal(magnitude: &str) -> String {
    if magnitude.contains('.') || magnitude.parse::<i64>().is_ok() {
        magnitude.to_string()
    } else {
        format!("{magnitude}.0")
    }
}

/// Input columns: `(name, one value per row)`.
type Columns<'a> = &'a [(&'a str, &'a [&'a str])];

/// Every output of every household, by output name, in all three evaluators.
/// They must agree; the shared answer, or explain's error, is returned.
fn evaluate(
    source: &str,
    inputs: Columns,
    outputs: &[&str],
) -> Result<Vec<BTreeMap<String, String>>, String> {
    let rows = inputs.first().map_or(1, |(_, values)| values.len());
    evaluate_with_members(source, inputs, &vec![0; rows], &[], outputs)
}

/// [`evaluate`] for households with `members[row]` people each. The people's
/// inputs are listed household by household.
fn evaluate_with_members(
    source: &str,
    inputs: Columns,
    members: &[usize],
    member_inputs: Columns,
    outputs: &[&str],
) -> Result<Vec<BTreeMap<String, String>>, String> {
    let artifact = compile(source);
    let explain = explain_and_fast(&artifact, source, inputs, members, member_inputs, outputs);
    let dense = dense(&artifact, inputs, members, member_inputs, outputs);
    assert_eq!(dense, explain, "dense differs from explain:\n{source}");
    explain
}

fn compile(source: &str) -> CompiledProgramArtifact {
    CompiledProgramArtifact::from_rulespec_str(source)
        .unwrap_or_else(|error| panic!("module compiles: {error}\n{source}"))
}

/// Where each household's people start, and where the last one's end.
fn member_offsets(members: &[usize]) -> Vec<usize> {
    let mut offsets = vec![0];
    for count in members {
        offsets.push(offsets[offsets.len() - 1] + count);
    }
    offsets
}

/// The shared answer of explain and fast.
fn explain_and_fast(
    artifact: &CompiledProgramArtifact,
    source: &str,
    inputs: Columns,
    members: &[usize],
    member_inputs: Columns,
    outputs: &[&str],
) -> Result<Vec<BTreeMap<String, String>>, String> {
    let rows = members.len();
    let offsets = member_offsets(members);
    let interval = IntervalSpec {
        start: period().start,
        end: period().end,
    };
    let records = |entity: &str, prefix: &str, columns: Columns| {
        columns
            .iter()
            .flat_map(|(name, values)| {
                values
                    .iter()
                    .enumerate()
                    .map(|(row, value)| InputRecordSpec {
                        name: name.to_string(),
                        entity: entity.to_string(),
                        entity_id: format!("{prefix}{row}"),
                        interval: interval.clone(),
                        value: ScalarValueSpec::Decimal {
                            value: value.to_string(),
                        },
                    })
            })
            .collect::<Vec<_>>()
    };
    let request = |mode| ExecutionRequest {
        relation_binding: Default::default(),
        mode,
        program: artifact.program.clone(),
        dataset: DatasetSpec {
            inputs: [
                records("Household", "h", inputs),
                records("Person", "p", member_inputs),
            ]
            .concat(),
            relations: (0..rows)
                .flat_map(|row| (offsets[row]..offsets[row + 1]).map(move |person| (row, person)))
                .map(|(row, person)| RelationRecordSpec {
                    name: "member_of_household".to_string(),
                    tuple: vec![format!("p{person}"), format!("h{row}")],
                    interval: interval.clone(),
                })
                .collect(),
        },
        queries: (0..rows)
            .map(|row| ExecutionQuery {
                assessment_date: None,
                entity_id: format!("h{row}"),
                period: period(),
                outputs: outputs.iter().map(|name| name.to_string()).collect(),
            })
            .collect(),
    };
    let respond = |mode: ExecutionMode| {
        execute_request(request(mode.clone()))
            .map(|response| {
                assert_eq!(
                    response.metadata.actual_mode, mode,
                    "{:?}",
                    response.metadata.fallback_reason
                );
                response
                    .results
                    .iter()
                    .map(|result| {
                        result
                            .outputs
                            .iter()
                            .map(|(name, output)| (name.clone(), outcome(output)))
                            .collect::<BTreeMap<_, _>>()
                    })
                    .collect::<Vec<_>>()
            })
            .map_err(|error| error.to_string())
    };
    let explain = respond(ExecutionMode::Explain);
    let fast = respond(ExecutionMode::Fast);
    assert_eq!(fast, explain, "fast differs from explain:\n{source}");
    explain
}

fn dense(
    artifact: &CompiledProgramArtifact,
    inputs: Columns,
    members: &[usize],
    member_inputs: Columns,
    outputs: &[&str],
) -> Result<Vec<BTreeMap<String, String>>, String> {
    let result = dense_result(artifact, inputs, members, member_inputs, outputs)?;
    Ok((0..members.len())
        .map(|row| {
            outputs
                .iter()
                .map(|name| (name.to_string(), dense_outcome(&result.outputs[*name], row)))
                .collect::<BTreeMap<_, _>>()
        })
        .collect())
}

/// What dense returns, or its error's text.
fn dense_result(
    artifact: &CompiledProgramArtifact,
    inputs: Columns,
    members: &[usize],
    member_inputs: Columns,
    outputs: &[&str],
) -> Result<DenseExecutionResult, String> {
    let names = outputs
        .iter()
        .map(|name| name.to_string())
        .collect::<Vec<_>>();
    let columns = |inputs: Columns| {
        inputs
            .iter()
            .map(|(name, values)| {
                (
                    name.to_string(),
                    DenseColumn::Decimal(values.iter().map(|value| decimal(value)).collect()),
                )
            })
            .collect::<HashMap<_, _>>()
    };
    let relations = if member_inputs.is_empty() {
        HashMap::new()
    } else {
        HashMap::from([(
            DenseRelationKey {
                name: "member_of_household".to_string(),
                current_slot: 1,
                related_slot: 0,
            },
            DenseRelationBatchSpec {
                offsets: member_offsets(members),
                inputs: columns(member_inputs),
                ..Default::default()
            },
        )])
    };
    DenseCompiledProgram::from_artifact(artifact, Some("Household"))
        .expect("dense compiles")
        .execute(
            &period().to_model().expect("period converts"),
            DenseBatchSpec {
                row_count: members.len(),
                inputs: columns(inputs),
                relations,
            },
            &names,
        )
        .map_err(|error| error.to_string())
}

/// The answers of a module without inputs, in output order.
fn answers(rules: &[Rule], outputs: &[&str]) -> Vec<String> {
    let rows = evaluate(&module(rules), &[], outputs).expect("evaluates");
    outputs.iter().map(|name| rows[0][*name].clone()).collect()
}

/// One formula's written value.
fn value(formula: &str) -> String {
    answers(&[("result", "Decimal", "", formula)], &["result"]).remove(0)
}

fn judgment(formula: &str) -> bool {
    match answers(&[("result", "Judgment", "", formula)], &["result"])[0].as_str() {
        "holds" => true,
        "not_holds" => false,
        other => panic!("{other}"),
    }
}

// ---------------------------------------------------------------------------
// The two rules in the issue.
// ---------------------------------------------------------------------------

/// Payment, allotment, `payment >= 2/3 of it`, `payment < 2/3 of it`.
const BOARDER: [(&str, &str, bool, bool); 3] = [
    ("199.99", "300", false, true),
    ("200", "300", true, false),
    ("200.01", "300", true, false),
];

/// Candidate and other six-month receipts, `<=` one third, `<` one third.
const CAMP: [(&str, &str, bool, bool); 3] = [
    ("5999.99", "18000", true, true),
    ("6000", "18000", true, false),
    ("6000.01", "18000", false, false),
];

fn word(holds: bool) -> &'static str {
    if holds { "holds" } else { "not_holds" }
}

fn check_issue_rules(rules: &[Rule]) {
    let source = module(rules);
    let column = |pick: fn(&(&'static str, &'static str, bool, bool)) -> &'static str,
                  cases: &[(&'static str, &'static str, bool, bool)]| {
        cases.iter().map(pick).collect::<Vec<_>>()
    };
    let rows = evaluate(
        &source,
        &[
            ("payment", &column(|case| case.0, &BOARDER)),
            ("allotment", &column(|case| case.1, &BOARDER)),
            ("receipts", &column(|case| case.0, &CAMP)),
            ("other_receipts", &column(|case| case.1, &CAMP)),
        ],
        &["meets", "below", "seasonal", "strictly_seasonal"],
    )
    .expect("evaluates");
    for (row, (boarder, camp)) in rows.iter().zip(BOARDER.iter().zip(&CAMP)) {
        assert_eq!(row["meets"], word(boarder.2), "{boarder:?}");
        assert_eq!(row["below"], word(boarder.3), "{boarder:?}");
        assert_eq!(row["seasonal"], word(camp.2), "{camp:?}");
        assert_eq!(row["strictly_seasonal"], word(camp.3), "{camp:?}");
    }
}

#[test]
fn the_issue_rules_decide_at_the_threshold_with_the_fraction_inline() {
    check_issue_rules(&[
        ("meets", "Judgment", "", "payment >= (2 / 3) * allotment"),
        ("below", "Judgment", "", "payment < (2 / 3) * allotment"),
        (
            "seasonal",
            "Judgment",
            "",
            "(receipts / 6) <= (1 / 3) * (other_receipts / 6)",
        ),
        (
            "strictly_seasonal",
            "Judgment",
            "",
            "(receipts / 6) < (1 / 3) * (other_receipts / 6)",
        ),
    ]);
}

#[test]
fn the_issue_rules_decide_at_the_threshold_with_the_fraction_in_its_own_rule() {
    check_issue_rules(&[
        ("two_meal_fraction", "Rate", "", "2 / 3"),
        ("receipts_fraction", "Rate", "", "1 / 3"),
        ("threshold", "Decimal", "", "two_meal_fraction * allotment"),
        ("average", "Decimal", "", "receipts / 6"),
        ("other_average", "Decimal", "", "other_receipts / 6"),
        ("meets", "Judgment", "", "payment >= threshold"),
        ("below", "Judgment", "", "payment < threshold"),
        (
            "seasonal",
            "Judgment",
            "",
            "average <= receipts_fraction * other_average",
        ),
        (
            "strictly_seasonal",
            "Judgment",
            "",
            "average < receipts_fraction * other_average",
        ),
    ]);
}

#[test]
fn the_issue_literals_hold() {
    assert!(judgment("200 >= (2 / 3) * 300"));
    assert!(judgment("(6000 / 6) <= (1 / 3) * (18000 / 6)"));
    assert!(judgment("117 <= 90 * 1.3"));
    assert_eq!(value("(2 / 3) * 300"), "200");
}

// ---------------------------------------------------------------------------
// Every place that reads a number.
// ---------------------------------------------------------------------------

#[test]
fn a_written_value_shows_the_digits_it_did_before() {
    // The exact product is 66 and two thirds. The nearest decimal ends in 7
    // one digit earlier; what is written is still the product of the rounded
    // quotient, 0.6666666666666666666666666667 * 100.
    assert_eq!(value("(2 / 3) * 100"), "66.66666666666666666666666667");
    assert_eq!(value("2 / 3"), "0.6666666666666666666666666667");
    assert_eq!(value("1 / 7 + 1 / 7"), "0.2857142857142857142857142858");
    // A value a decimal holds is written as itself.
    assert_eq!(value("(1 / 3) * 3"), "1");
    assert_eq!(value("10 / 4"), "2.5");
}

#[test]
fn floor_ceil_and_table_keys_read_the_exact_value() {
    assert_eq!(value("ceil((2 / 3) * 300)"), "200");
    assert_eq!(value("floor((1 / 3) * 3)"), "1");
    assert_eq!(value("floor(0 - 1 / 3)"), "-1");
    assert_eq!(value("ceil(0 - 4 / 3)"), "-1");
    assert_eq!(value("allotment_table[(1 / 3) * 9]"), "300");
    let error = evaluate(
        &module(&[("result", "Decimal", "", "allotment_table[7 / 3]")]),
        &[],
        &["result"],
    )
    .expect_err("a key must be an integer");
    assert!(error.contains("integer"), "{error}");
}

#[test]
fn a_divisor_that_is_exactly_zero_divides_by_zero() {
    // The rounded third leaves 0.0000000000000000000000000001 here.
    for divisor in ["(1 - (1 / 3) * 3)", "((2 / 3) * 300 - 200)"] {
        let error = evaluate(
            &module(&[("result", "Decimal", "", &format!("5 / {divisor}"))]),
            &[],
            &["result"],
        )
        .expect_err("the divisor is zero");
        assert!(error.contains("division by zero"), "{error}");
    }
}

#[test]
fn declared_rounding_rounds_the_exact_value() {
    let round = |unit: &str, mode: &str, formula: &str| {
        answers(
            &[(
                "result",
                "Money",
                &format!("    unit: {unit}\n    rounding: {mode}\n"),
                formula,
            )],
            &["result"],
        )
        .remove(0)
    };
    // Exactly half a cent, which 0.3333333333333333333333333333 falls short of.
    assert_eq!(round("USD", "half_up", "(1 / 3) * 0.015"), "0.01");
    assert_eq!(round("USD", "half_even", "(1 / 3) * 0.015"), "0");
    assert_eq!(round("USD", "half_even", "(1 / 3) * 0.045"), "0.02");
    // Exactly 200, which 0.6666666666666666666666666667 * 300 exceeds.
    assert_eq!(round("USD", "ceil", "(2 / 3) * 300"), "200");
    assert_eq!(round("JPY", "floor", "(1 / 3) * 3"), "1");
    // An inexact value, on both sides of zero.
    assert_eq!(round("USD", "ceil", "2 / 3"), "0.67");
    assert_eq!(round("USD", "floor", "2 / 3"), "0.66");
    assert_eq!(round("USD", "ceil", "0 - 2 / 3"), "-0.66");
    assert_eq!(round("USD", "floor", "0 - 2 / 3"), "-0.67");
    assert_eq!(round("JPY", "half_up", "5 / 3"), "2");
}

/// A rule that rounds hands the rounded decimal on, and one that does not
/// hands on the exact value.
#[test]
fn a_rule_that_rounds_hands_on_the_rounded_value() {
    let usd = "    unit: USD\n    rounding: half_up\n";
    assert_eq!(
        answers(
            &[
                ("rounded_third", "Money", usd, "1 / 3"),
                ("exact_third", "Money", "", "1 / 3"),
                ("from_rounded", "Money", "", "rounded_third * 3"),
                ("from_exact", "Money", "", "exact_third * 3"),
            ],
            &["from_rounded", "from_exact"],
        ),
        ["0.99", "1"]
    );
}

#[test]
fn extremes_choose_by_the_exact_value() {
    // The rounded product is above 200, so `max` took it and `min` the other.
    assert_eq!(value("max((2 / 3) * 300, 200) - 200"), "0");
    assert_eq!(value("min((2 / 3) * 300, 200) - 200"), "0");
    // 1/3 is above its 28 digits.
    let digits = "0.3333333333333333333333333333";
    assert!(judgment(&format!("max(1 / 3, {digits}) > {digits}")));
    assert!(judgment(&format!("min({digits}, 1 / 3) == {digits}")));
}

#[test]
fn related_aggregates_keep_the_fraction() {
    let source = format!(
        "{}{}",
        module(&[
            ("total", "Decimal", "", "sum(member_of_household.share)"),
            ("least", "Decimal", "", "min(member_of_household.share)"),
            ("greatest", "Decimal", "", "max(member_of_household.share)"),
            (
                "over_a_third",
                "Decimal",
                "",
                "sum_where(member_of_household, share, large)",
            ),
            (
                "large_count",
                "Integer",
                "",
                "count_where(member_of_household, large)"
            ),
            ("whole", "Judgment", "", "total >= part"),
            ("a_third", "Judgment", "", "least * 3 == part"),
            (
                "thrice_the_only_share",
                "Decimal",
                "",
                "if len(member_of_household) == 1: only(member_of_household.share) * 3\nelse: 0",
            ),
            (
                "only_share",
                "Judgment",
                "",
                "thrice_the_only_share == part"
            ),
        ]),
        [
            rule("Person", &("share", "Decimal", "", "amount / divisor")),
            rule("Person", &("large", "Judgment", "", "share * 3 >= 1")),
        ]
        .concat()
    );
    let rows = evaluate_with_members(
        &source,
        &[("part", &["1", "1", "100"])],
        &[3, 1, 2],
        &[
            ("amount", &["1", "1", "1", "1", "1", "200"]),
            ("divisor", &["3", "3", "3", "3", "7", "3"]),
        ],
        &[
            "total",
            "least",
            "greatest",
            "over_a_third",
            "large_count",
            "whole",
            "a_third",
            "only_share",
        ],
    )
    .expect("evaluates");
    let third = "0.3333333333333333333333333333";
    let row = |values: [&str; 8]| {
        [
            "total",
            "least",
            "greatest",
            "over_a_third",
            "large_count",
            "whole",
            "a_third",
            "only_share",
        ]
        .map(String::from)
        .into_iter()
        .zip(values.map(String::from))
        .collect::<BTreeMap<_, _>>()
    };
    // Three members with a third each make exactly 1, not 0.999....
    assert_eq!(
        rows[0],
        row(["1", third, third, "1", "3", "holds", "holds", "not_holds"])
    );
    assert_eq!(
        rows[1],
        row([
            third,
            third,
            third,
            third,
            "1",
            "not_holds",
            "holds",
            "holds"
        ])
    );
    assert_eq!(rows[2]["large_count"], "1");
    assert_eq!(rows[2]["least"], "0.1428571428571428571428571429");
    assert_eq!(rows[2]["over_a_third"], "66.666666666666666666666666667");
}

/// A `match` compares its subject with each pattern.
#[test]
fn matches_compare_exactly() {
    assert_eq!(
        answers(
            &[
                // A third, whose rounded steps end above 0.333....
                ("fair_share", "Decimal", "", "(2 / 3) / 2"),
                (
                    "matched",
                    "Integer",
                    "",
                    "match fair_share * 3:\n    0 => 5\n    1 => 10\n    _ => 20",
                ),
            ],
            &["matched"],
        ),
        ["10"]
    );
}

/// A relation's predicate compares the person's fraction with the household's.
/// Dense execution refuses a predicate that reads both.
#[test]
fn relation_predicates_compare_exactly() {
    let source = format!(
        "{}{}{}",
        module(&[
            ("fair_share", "Decimal", "", "(2 / 3) / 2"),
            ("fair_count", "Integer", "", "len(fair_member)"),
            ("fair_total", "Decimal", "", "sum(fair_member.share)"),
        ]),
        rule("Person", &("share", "Decimal", "", "amount / divisor")),
        "  - name: fair_member
    kind: derived_relation
    derived_relation:
      arity: 2
      source_relation: member_of_household
      slot_entities: [Person, Household]
      current_slot: 1
      related_slot: 0
    versions:
      - effective_from: '2026-01-01'
        formula: member_of_household and candidate.share >= anchor.fair_share
",
    );
    let artifact = compile(&source);
    let refusal = DenseCompiledProgram::from_artifact(&artifact, Some("Household"))
        .err()
        .expect("dense refuses the qualified read");
    assert!(refusal.to_string().contains("candidate.share"), "{refusal}");
    let rows = explain_and_fast(
        &artifact,
        &source,
        &[],
        &[3, 1],
        &[
            ("amount", &["1", "2", "0.33", "0.34"]),
            ("divisor", &["3", "6", "1", "1"]),
        ],
        &["fair_count", "fair_total"],
    )
    .expect("evaluates");
    let row = |name: &str| rows.iter().map(|row| row[name].clone()).collect::<Vec<_>>();
    assert_eq!(row("fair_count"), ["2", "1"]);
    assert_eq!(
        row("fair_total"),
        ["0.6666666666666666666666666666", "0.34"]
    );
}

#[test]
fn lifetime_reductions_keep_the_fraction() {
    let source = [
        module(&[]),
        rule("Worker", &("share", "Decimal", "", "earnings / 3")),
        rule(
            "Worker",
            &("total", "Decimal", "", "sum_over_periods(share)"),
        ),
        rule(
            "Worker",
            &("highest", "Decimal", "", "max_over_periods(share)"),
        ),
        rule(
            "Worker",
            &("top_two", "Decimal", "", "sum_top_n_over_periods(share, 2)"),
        ),
        rule(
            "Worker",
            // Exactly 1 in every period, so `floor` keeps it.
            &(
                "whole_years",
                "Integer",
                "",
                "count_over_periods(floor(share * 3 / earnings))",
            ),
        ),
        rule(
            "Worker",
            // Exactly 0 in every period, where the digits leave 10^-28.
            &(
                "remainders",
                "Integer",
                "",
                "count_over_periods(share * 3 - earnings)",
            ),
        ),
        rule(
            "Worker",
            &("meets", "Judgment", "", "sum_over_periods(share) >= 1"),
        ),
        // The number of periods counted may itself be a computed value.
        rule(
            "Worker",
            &(
                "computed_n",
                "Decimal",
                "",
                "sum_top_n_over_periods(share, count_over_periods(share) * (1 / 3))",
            ),
        ),
    ]
    .concat();
    let artifact = CompiledProgramArtifact::from_rulespec_str(&source).expect("compiles");
    let program =
        DenseCompiledProgram::from_artifact(&artifact, Some("Worker")).expect("dense compiles");
    let periods = [1, 2, 3].map(|month| axiom_rules_engine::model::Period::month(2026, month));
    let result = program
        .execute_lifetime(
            &periods,
            periods
                .iter()
                .map(|_| DenseBatchSpec {
                    row_count: 1,
                    inputs: HashMap::from([(
                        "earnings".to_string(),
                        DenseColumn::Decimal(vec![Decimal::ONE]),
                    )]),
                    relations: HashMap::new(),
                })
                .collect(),
            &[
                "total",
                "highest",
                "top_two",
                "whole_years",
                "remainders",
                "meets",
                "computed_n",
            ]
            .map(String::from),
        )
        .expect("evaluates");
    let answer = |name: &str| dense_outcome(&result.outputs[name], 0);
    assert_eq!(answer("total"), "1");
    assert_eq!(answer("highest"), "0.3333333333333333333333333333");
    assert_eq!(answer("top_two"), "0.6666666666666666666666666666");
    assert_eq!(answer("whole_years"), "3");
    assert_eq!(answer("remainders"), "0");
    assert_eq!(answer("meets"), "holds");
    // Exactly one period, where 3 * 0.3333333333333333333333333333 is none.
    assert_eq!(answer("computed_n"), "0.3333333333333333333333333333");
}

#[test]
fn a_trace_shows_written_values_and_only_rounding_that_moves_them() {
    let usd = "    unit: USD\n    rounding: half_up\n";
    let source = module(&[
        ("fraction", "Rate", "", "2 / 3"),
        ("whole", "Money", usd, "fraction * 300"),
        ("moved", "Money", usd, "fraction * 100"),
    ]);
    let artifact = CompiledProgramArtifact::from_rulespec_str(&source).expect("compiles");
    let response = execute_request(ExecutionRequest {
        relation_binding: Default::default(),
        mode: ExecutionMode::Explain,
        program: artifact.program,
        dataset: DatasetSpec::default(),
        queries: vec![ExecutionQuery {
            assessment_date: None,
            entity_id: "h0".to_string(),
            period: period(),
            outputs: vec!["whole".to_string(), "moved".to_string()],
        }],
    })
    .expect("evaluates");
    let node = |wanted: &str| {
        response.results[0]
            .trace
            .values()
            .find_map(|node| match node {
                DerivedTraceNode::Scalar {
                    name,
                    value,
                    pre_rounding_value,
                    ..
                } if name == wanted => Some((value.clone(), pre_rounding_value.clone())),
                _ => None,
            })
            .expect("traced")
    };
    let written = |value: &str| ScalarValueSpec::Decimal {
        value: value.to_string(),
    };
    assert_eq!(
        node("fraction"),
        (written("0.6666666666666666666666666667"), None)
    );
    // Rounding exactly 200 to cents changes nothing.
    assert_eq!(node("whole"), (written("200"), None));
    assert_eq!(
        node("moved"),
        (
            written("66.67"),
            Some(written("66.66666666666666666666666667"))
        )
    );
}

/// A pin replaces a rule with the decimal it names. Pinning a fraction to its
/// written value therefore pins the 28 digits, not the fraction.
#[test]
fn a_pinned_fraction_is_the_decimal_it_names() {
    let source = module(&[
        ("fraction", "Rate", "", "2 / 3"),
        ("meets", "Judgment", "", "200 >= fraction * 300"),
    ]);
    let artifact = CompiledProgramArtifact::from_rulespec_str(&source).expect("compiles");
    let fraction = artifact
        .program
        .derived
        .iter()
        .find(|rule| rule.name == "fraction")
        .and_then(|rule| rule.id.clone())
        .unwrap_or_else(|| "fraction".to_string());
    for mode in [ExecutionMode::Explain, ExecutionMode::Fast] {
        for (pins, expected) in [
            (vec![], JudgmentOutcomeSpec::Holds),
            (
                vec![RulePin {
                    rule: fraction.clone(),
                    value: ScalarValueSpec::Decimal {
                        value: "0.6666666666666666666666666667".to_string(),
                    },
                }],
                JudgmentOutcomeSpec::NotHolds,
            ),
        ] {
            let response = execute_compiled_request(
                artifact.clone(),
                CompiledExecutionRequest {
                    relation_binding: Default::default(),
                    mode: mode.clone(),
                    dataset: DatasetSpec::default(),
                    queries: vec![ExecutionQuery {
                        assessment_date: None,
                        entity_id: "h0".to_string(),
                        period: period(),
                        outputs: vec!["meets".to_string()],
                    }],
                    pins,
                    interval_table_overrides: vec![],
                },
            )
            .expect("evaluates");
            let OutputValue::Judgment { outcome, .. } = &response.results[0].outputs["meets"]
            else {
                panic!("expected a judgment");
            };
            assert_eq!(*outcome, expected);
        }
    }
}

// ---------------------------------------------------------------------------
// Limits.
// ---------------------------------------------------------------------------

/// The largest decimal, 2^96 - 1.
const MAX: &str = "79228162514264337593543950335";

/// One formula's error, the same in every evaluator.
fn error(rules: &[Rule]) -> String {
    evaluate(&module(rules), &[], &["result"]).expect_err("no answer")
}

#[test]
fn a_fraction_beyond_the_decimal_range_overflows() {
    // Eleven leaves a remainder, so each of these computes with a fraction.
    let max = literal(MAX);
    assert_eq!(value(&format!("({max} / 11) * 11")), MAX);
    assert!(judgment(&format!("({max} / 11) * 11 == {max}")));
    assert!(judgment(&format!("({max} / 11) * 11 - 1 / 3 < {max}")));
    for (formula, operation) in [
        (format!("({max} / 11) * 12"), "multiplication"),
        (format!("0 - ({max} / 11) * 12"), "multiplication"),
        // A third above the largest decimal. The running decimals round that
        // third away and stay in range, so only the exact value is out of it.
        (format!("({max} / 11) * 11 + 1 / 3"), "addition"),
        (format!("0 - {max} - 1 / 3"), "subtraction"),
        (format!("({max} / 11) / (1 / 12)"), "division"),
    ] {
        let error = error(&[("result", "Decimal", "", &formula)]);
        assert!(
            error.contains(&format!("overflow: {operation}")),
            "{formula}: {error}"
        );
    }
}

/// Cancellation can leave the running decimal far from the exact value. What
/// is written is then the exact value, rounded.
#[test]
fn a_written_value_never_strays_from_the_exact_one() {
    // 28 rounded thirds leave -1 + 1/7 = -0.857....
    assert_eq!(
        value("((1 / 3) * 3 - 1) * 10000000000000000000000000000.0 + 1 / 7"),
        "0.1428571428571428571428571429"
    );
}

/// A divisor too small for a `Decimal` runs as zero. It is not zero.
#[test]
fn a_divisor_whose_decimal_is_zero_divides() {
    let tiny = "(0.0000000000000000000000000001 / 3)";
    assert!(judgment(&format!("{tiny} > 0")));
    assert_eq!(value(&format!("{tiny} / {tiny}")), "1");
    assert_eq!(
        value(&format!("1 / {tiny}")),
        "30000000000000000000000000000"
    );
    assert!(judgment(&format!("(2 * {tiny}) / {tiny} == 2")));
    let error = error(&[("result", "Decimal", "", &format!("3 / {tiny}"))]);
    assert!(error.contains("overflow: division"), "{error}");
}

/// Declared rounding gives the declared places of a fraction or an error,
/// never fewer places. A decimal has room for 28 or 29 digits, so from about
/// 7.9 * 10^26 on, cents may not fit.
#[test]
fn declared_rounding_keeps_the_declared_places_or_fails() {
    let round = |unit: &str, mode: &str, formula: &str| {
        let extra = format!("    unit: {unit}\n    rounding: {mode}\n");
        evaluate(
            &module(&[("result", "Money", &extra, formula)]),
            &[],
            &["result"],
        )
        .map(|rows| rows[0]["result"].clone())
    };
    let wide = "1000000000000000000000000000";
    let edge = "792281625142643375935439503";
    for (unit, mode, formula, expected) in [
        // 0.04, 0.09 and 0.03 above 10^27 need 30 digits.
        ("USD", "ceil", format!("{wide}.0 + 1 / 30"), None),
        ("USD", "ceil", format!("{wide}.0 + 1 / 12"), None),
        ("USD", "floor", format!("{wide}.0 + 1 / 30"), None),
        ("USD", "half_up", format!("{wide}.0 + 1 / 30"), None),
        ("USD", "half_even", format!("{wide}.0 + 1 / 30"), None),
        ("USD", "floor", format!("0 - {wide}.0 - 1 / 30"), None),
        // 0.10 and 0.00 do not, once the zeros at the end are dropped.
        (
            "USD",
            "ceil",
            format!("{wide}.0 + 1 / 11"),
            Some(format!("{wide}.1")),
        ),
        (
            "USD",
            "half_up",
            format!("{wide}.0 + 299 / 3000"),
            Some(format!("{wide}.1")),
        ),
        (
            "USD",
            "floor",
            format!("{wide}.0 + 1 / 300"),
            Some(wide.to_string()),
        ),
        // The largest amount in cents that a decimal holds, and one cent more.
        (
            "USD",
            "ceil",
            format!("{edge}.0 + 104 / 300"),
            Some(format!("{edge}.35")),
        ),
        (
            "USD",
            "floor",
            format!("{edge}.0 + 53 / 150"),
            Some(format!("{edge}.35")),
        ),
        ("USD", "ceil", format!("{edge}.0 + 53 / 150"), None),
        (
            "USD",
            "ceil",
            format!("{edge}.0 + 119 / 300"),
            Some(format!("{edge}.4")),
        ),
        // Whole units always fit.
        (
            "JPY",
            "ceil",
            format!("{MAX}.0 - 1 / 3"),
            Some(MAX.to_string()),
        ),
        // A decimal is rounded from the digits it has, as before.
        (
            "USD",
            "ceil",
            format!("{wide}.1 + 0"),
            Some(format!("{wide}.1")),
        ),
    ] {
        match (round(unit, mode, &formula), expected) {
            (Ok(value), Some(expected)) => assert_eq!(value, expected, "{mode} {formula}"),
            (Err(error), None) => {
                assert!(error.contains("overflow: rounding"), "{formula}: {error}");
            }
            (actual, expected) => panic!("{mode} {formula}: {actual:?}, not {expected:?}"),
        }
    }
}

/// Rounding fails on the row that cannot be rounded, and only where that row
/// reads the rounded value.
#[test]
fn a_rounding_that_fails_fails_its_own_row() {
    let usd = "    unit: USD\n    rounding: ceil\n";
    let source = module(&[
        ("rounded", "Money", usd, "base + 1 / 30"),
        ("result", "Decimal", "", "if reads_it > 0: rounded\nelse: 0"),
    ]);
    let wide = "1000000000000000000000000000";
    let rows = evaluate(
        &source,
        &[("base", &["1", wide]), ("reads_it", &["1", "0"])],
        &["result"],
    )
    .expect("the second household does not read the rounded amount");
    assert_eq!(rows[0]["result"], "1.04");
    assert_eq!(rows[1]["result"], "0");
    let error = evaluate(
        &source,
        &[("base", &["1", wide]), ("reads_it", &["1", "1"])],
        &["result"],
    )
    .expect_err("the second household reads it");
    assert!(error.contains("overflow: rounding"), "{error}");
}

/// `1 / base^(2^squarings)`, as `squarings + 1` rules named `{name}_0` to
/// `{name}_{squarings}`.
fn powers(name: &str, base: &str, squarings: usize) -> Vec<(String, String)> {
    let mut rules = vec![(format!("{name}_0"), format!("1 / {base}"))];
    for step in 0..squarings {
        rules.push((
            format!("{name}_{}", step + 1),
            format!("{name}_{step} * {name}_{step}"),
        ));
    }
    rules
}

fn decimal_rules(rules: &[(String, String)]) -> Vec<Rule<'_>> {
    rules
        .iter()
        .map(|(name, formula)| (name.as_str(), "Decimal", "", formula.as_str()))
        .collect()
}

/// Past the size limit a value is the nearest decimal, and evaluation goes on
/// from that. Each decision here differs between the fraction and the decimal.
#[test]
fn a_fraction_past_the_size_limit_becomes_the_nearest_decimal() {
    // 1 / 9^1024 needs 3,247 bits and 1 / 7^1024 needs 2,875: both are kept.
    // The square of the first needs 6,493 bits, and their product 6,121.
    let nines = powers("ninth", "9", 10);
    let sevens = powers("seventh", "7", 10);
    let mut rules = decimal_rules(&nines);
    rules.extend(decimal_rules(&sevens));
    rules.extend([
        ("kept", "Judgment", "", "ninth_10 > 0"),
        ("kept_beside", "Judgment", "", "0.5 + ninth_10 > 0.5"),
        ("square", "Judgment", "", "ninth_10 * ninth_10 == 0"),
        ("product", "Judgment", "", "ninth_10 * seventh_10 == 0"),
        ("added", "Judgment", "", "ninth_10 + seventh_10 == 0"),
        (
            "square_beside",
            "Judgment",
            "",
            "(0.5 + ninth_10) * (0.5 + ninth_10) == 0.25",
        ),
    ]);
    let outputs = [
        "kept",
        "kept_beside",
        "square",
        "product",
        "added",
        "square_beside",
    ];
    assert_eq!(answers(&rules, &outputs), ["holds"; 6]);
}

/// `1 / 1000003 + 1 / 1000005 + ...`, `terms` of them, as rules of forty terms
/// (a formula's own length is limited).
fn long_sum(terms: usize) -> (Vec<(String, String)>, Decimal) {
    let mut rules: Vec<(String, String)> = Vec::new();
    let mut total = Decimal::ZERO;
    let divisors = (0..terms)
        .map(|term| 1_000_003 + 2 * term)
        .collect::<Vec<_>>();
    for chunk in divisors.chunks(40) {
        let mut formula = rules
            .last()
            .map_or("0".to_string(), |(name, _)| name.clone());
        for divisor in chunk {
            write!(formula, " + 1 / {divisor}").expect("writes");
            total += Decimal::ONE / Decimal::from(*divisor);
        }
        rules.push((format!("sum_{}", rules.len()), formula));
    }
    (rules, total)
}

/// A sum below the size limit is written with the digits it had. One that has
/// passed the limit on its way was rounded there, and stays within the last
/// digits of them.
#[test]
fn a_long_sum_is_written_with_the_digits_it_had() {
    let written = |terms: usize| {
        let (rules, total) = long_sum(terms);
        let last = rules[rules.len() - 1].0.clone();
        let written = answers(&decimal_rules(&rules), &[&last]).remove(0);
        (decimal(&written), total)
    };
    let (short, total) = written(40);
    assert_eq!(short, total);
    let (long, total) = written(1000);
    assert!(
        (long - total).abs() <= decimal("0.0000000000000000000000001"),
        "{long} against {total}"
    );
}

// ---------------------------------------------------------------------------
// Sums over related entities, in every order of the members.
// ---------------------------------------------------------------------------

/// The orders of three members.
const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

/// The answers, or the error, of one household whose three people have these
/// `(first, second)` inputs, for each order of the people. A household alone
/// lets an error be its own.
fn in_every_order(
    source: &str,
    names: (&str, &str),
    people: [(&str, &str); 3],
    outputs: &[&str],
) -> Vec<Result<BTreeMap<String, String>, String>> {
    ORDERS
        .into_iter()
        .map(|order| {
            evaluate_with_members(
                source,
                &[],
                &[3],
                &[
                    (names.0, &order.map(|person| people[person].0)),
                    (names.1, &order.map(|person| people[person].1)),
                ],
                outputs,
            )
            .map(|mut rows| rows.remove(0))
        })
        .collect()
}

/// A module whose people have a `share` of `amount / divisor`, summed.
fn shares(rules: &[Rule]) -> String {
    let mut all = vec![("total", "Decimal", "", "sum(member_of_household.share)")];
    all.extend_from_slice(rules);
    format!(
        "{}{}",
        module(&all),
        rule("Person", &("share", "Decimal", "", "amount / divisor"))
    )
}

/// Only the total of a sum with a fraction in it can be out of range, whatever
/// the order in which the sum would leave the range and come back.
#[test]
fn a_related_sum_with_a_fraction_overflows_in_every_order_or_in_none() {
    let source = shares(&[
        (
            "largest",
            "Judgment",
            "",
            &format!("total == {}", literal(MAX)),
        ),
        (
            "a_third_less",
            "Judgment",
            "",
            &format!("total == {} - 1 / 3", literal(MAX)),
        ),
    ]);
    let names = ("amount", "divisor");
    let outputs = ["largest", "a_third_less"];
    for answer in in_every_order(
        &source,
        names,
        [("1", "3"), ("-1", "3"), (MAX, "1")],
        &["total", "largest"],
    ) {
        let answer = answer.expect("the total is the largest decimal");
        assert_eq!(answer["total"], MAX);
        assert_eq!(answer["largest"], "holds");
    }
    // The two decimals alone are out of range.
    for answer in in_every_order(
        &source,
        names,
        [(MAX, "1"), ("1", "1"), ("-4", "3")],
        &outputs,
    ) {
        let answer = answer.expect("the total is in range");
        assert_eq!(answer["largest"], "not_holds");
        assert_eq!(answer["a_third_less"], "holds");
    }
    // The total is two thirds above the range.
    for answer in in_every_order(
        &source,
        names,
        [(MAX, "1"), ("1", "1"), ("-1", "3")],
        &outputs,
    ) {
        let error = answer.expect_err("the total is out of range");
        assert!(error.contains("overflow: addition"), "{error}");
    }
}

/// The size limit judges the members of a sum, not the sums on the way.
#[test]
fn a_related_sum_past_the_size_limit_is_the_same_in_every_order() {
    let mut people = decimal_rules(&powers("power", "base", 10))
        .iter()
        .map(|each| rule("Person", each))
        .collect::<String>();
    people.push_str(&rule(
        "Person",
        &("share", "Decimal", "", "power_10 * sign"),
    ));
    let source = format!(
        "{}{people}",
        module(&[
            ("total", "Decimal", "", "sum(member_of_household.share)"),
            ("positive", "Judgment", "", "total > 0"),
            ("zero", "Judgment", "", "total == 0"),
        ])
    );
    for (bases, positive, zero) in [
        // 9^1024 and 7^1024 have 6,121 bits together, so each member is
        // rounded, to zero, although the first two cancel.
        (["9", "9", "7"], "not_holds", "holds"),
        // 3^1024 divides 9^1024, so the third member is kept, and is not zero.
        (["9", "9", "3"], "holds", "not_holds"),
    ] {
        for answer in in_every_order(
            &source,
            ("base", "sign"),
            [(bases[0], "1"), (bases[1], "-1"), (bases[2], "1")],
            &["positive", "zero"],
        ) {
            let answer = answer.expect("evaluates");
            assert_eq!(answer["positive"], positive, "{bases:?}");
            assert_eq!(answer["zero"], zero, "{bases:?}");
        }
    }
}

/// A thousand members whose divisors have little in common are past the size
/// limit early on. Explain meets `p10` before `p2`, dense after it.
#[test]
fn a_related_sum_of_many_members_is_the_sum_of_their_decimals() {
    let divisors = (0..1_000)
        .map(|member| (1_000_003 + 2 * member).to_string())
        .collect::<Vec<_>>();
    let total = divisors
        .iter()
        .map(|divisor| Decimal::ONE / decimal(divisor))
        .sum::<Decimal>();
    let rows = evaluate_with_members(
        &shares(&[]),
        &[],
        &[divisors.len()],
        &[
            ("amount", &vec!["1"; divisors.len()]),
            (
                "divisor",
                &divisors.iter().map(String::as_str).collect::<Vec<_>>(),
            ),
        ],
        &["total"],
    )
    .expect("evaluates");
    assert_eq!(rows[0]["total"], total.normalize().to_string());
}

/// A member that fails ends the sum with its own error, or with the overflow of
/// the decimals before it, which used to end the sum there. That holds too
/// where explain puts the member's rule off and evaluates it apart.
#[test]
fn a_failing_member_keeps_its_place_among_the_errors() {
    let source = shares(&[]);
    for (people, expected) in [
        (
            vec![(MAX, "1"), ("1", "1"), ("1", "0")],
            "overflow: addition",
        ),
        (
            vec![(MAX, "1"), ("1", "1"), ("1", "0"), ("1", "3")],
            "overflow: addition",
        ),
        (vec![(MAX, "1"), ("1", "0"), ("1", "1")], "division by zero"),
        // From the first fraction on, only the total can be out of range.
        (
            vec![("1", "3"), (MAX, "1"), ("1", "1"), ("1", "0")],
            "division by zero",
        ),
    ] {
        let (amounts, divisors): (Vec<_>, Vec<_>) = people.iter().copied().unzip();
        for threshold in [1, usize::MAX] {
            let error = with_suspend_depth(threshold, || {
                evaluate_with_members(
                    &source,
                    &[],
                    &[people.len()],
                    &[("amount", &amounts), ("divisor", &divisors)],
                    &["total"],
                )
            })
            .expect_err("a member divides by zero");
            assert!(error.contains(expected), "{people:?}: {error}");
        }
    }
}

/// Decimals add in turn, as they did, down to the zeros at the end. The other
/// tests compare numbers without those.
#[test]
fn a_related_sum_of_decimals_keeps_every_digit() {
    let source = module(&[("total", "Decimal", "", "sum(member_of_household.amount)")]);
    let artifact = compile(&source);
    for amounts in [
        &["1.10", "2.200", "3"][..],
        &["0.00", "0.000"],
        &["100", "200"],
        &["1.50", "-1.50"],
        // Past 28 digits, where the order shows.
        &["79228162514264337593543950334", "0.3", "0.3", "0.20"],
        &["0.3", "0.3", "0.20", "79228162514264337593543950334"],
    ] {
        let expected = amounts.iter().fold(Decimal::ZERO, |total, amount| {
            total.checked_add(decimal(amount)).expect("in range")
        });
        let result = dense_result(
            &artifact,
            &[],
            &[amounts.len()],
            &[("amount", amounts)],
            &["total"],
        )
        .expect("evaluates");
        let DenseOutputValue::Scalar(DenseColumn::Decimal(totals)) = &result.outputs["total"]
        else {
            panic!("expected decimals");
        };
        assert_eq!(totals[0].to_string(), expected.to_string(), "{amounts:?}");
        let rows = evaluate_with_members(
            &source,
            &[],
            &[amounts.len()],
            &[("amount", amounts)],
            &["total"],
        )
        .expect("evaluates");
        assert_eq!(rows[0]["total"], expected.normalize().to_string());
    }
}

// ---------------------------------------------------------------------------
// The reference: exact rationals over big integers.
// ---------------------------------------------------------------------------

/// `n / d`, with `d` positive and no reduction to lowest terms.
#[derive(Clone, Debug)]
struct Exact {
    n: BigInt,
    d: BigInt,
}

fn power(base: u32, exponent: u32) -> BigInt {
    BigInt::from(base).pow(exponent)
}

impl Exact {
    fn of(value: Decimal) -> Self {
        Self {
            n: BigInt::from(value.mantissa()),
            d: power(10, value.scale()),
        }
    }

    fn plus(&self, other: &Self) -> Self {
        Self {
            n: &self.n * &other.d + &other.n * &self.d,
            d: &self.d * &other.d,
        }
    }

    fn times(&self, other: &Self) -> Self {
        Self {
            n: &self.n * &other.n,
            d: &self.d * &other.d,
        }
    }

    fn negated(&self) -> Self {
        Self {
            n: -&self.n,
            d: self.d.clone(),
        }
    }

    fn sign(&self) -> Ordering {
        self.n.cmp(&BigInt::from(0))
    }

    /// `1 / self`, or `None` for zero.
    fn inverse(&self) -> Option<Self> {
        match self.sign() {
            Ordering::Equal => None,
            Ordering::Greater => Some(Self {
                n: self.d.clone(),
                d: self.n.clone(),
            }),
            Ordering::Less => Some(Self {
                n: -&self.d,
                d: -&self.n,
            }),
        }
    }

    fn compare(&self, other: &Self) -> Ordering {
        (&self.n * &other.d).cmp(&(&other.n * &self.d))
    }

    /// The greatest integer at or below the value.
    fn floor(&self) -> BigInt {
        let quotient = &self.n / &self.d;
        if &quotient * &self.d > self.n {
            quotient - 1
        } else {
            quotient
        }
    }

    /// The value rounded to `places` decimal places, or to as many as a
    /// `Decimal` holds.
    fn rounded(&self, places: u32, mode: Mode) -> Decimal {
        (0..=places)
            .rev()
            .find_map(|places| self.rounded_to(places, mode))
            .expect("in range")
    }

    /// The value rounded to `places` decimal places, or `None` when a
    /// `Decimal` cannot hold that many.
    fn rounded_to(&self, places: u32, mode: Mode) -> Option<Decimal> {
        let units = i128::try_from(self.units(places, mode)).ok()?;
        Decimal::try_from_i128_with_scale(units, places).ok()
    }

    /// The value rounded to `places` decimal places as a rule declares them:
    /// `None` when no `Decimal` equals that, zeros at its end or not.
    fn declared(&self, places: u32, mode: Mode) -> Option<Decimal> {
        Self {
            n: self.units(places, mode),
            d: power(10, places),
        }
        .as_decimal()
    }

    /// The value in units of the last of `places` decimal places, rounded by
    /// the definition of each mode: `floor` and `ceil` by direction, the half
    /// modes by distance.
    fn units(&self, places: u32, mode: Mode) -> BigInt {
        let scaled = self.times(&Self {
            n: power(10, places),
            d: BigInt::from(1),
        });
        let below = scaled.floor();
        let exact = &below * &scaled.d == scaled.n;
        // Twice the distance above `below`, less one.
        let half = Self {
            n: BigInt::from(2) * (&scaled.n - &below * &scaled.d) - &scaled.d,
            d: scaled.d.clone(),
        }
        .sign();
        let up = match mode {
            Mode::Floor => false,
            Mode::Ceil => !exact,
            Mode::HalfUp if self.sign().is_lt() => half.is_gt(),
            Mode::HalfUp => half.is_ge(),
            Mode::HalfEven => half.is_gt() || (half.is_eq() && &below % 2 != BigInt::from(0)),
        };
        if up { below + 1 } else { below }
    }

    /// The value as a `Decimal`, if one holds it.
    fn as_decimal(&self) -> Option<Decimal> {
        let scaled = &self.n * power(10, 28);
        if &scaled % &self.d != BigInt::from(0) {
            return None;
        }
        let mut mantissa = scaled / &self.d;
        let mut scale = 28;
        while scale > 0 && &mantissa % 10 == BigInt::from(0) {
            mantissa /= 10;
            scale -= 1;
        }
        Decimal::try_from_i128_with_scale(i128::try_from(mantissa).ok()?, scale).ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    HalfUp,
    HalfEven,
    Floor,
    Ceil,
}

// ---------------------------------------------------------------------------
// Random programs.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Op {
    Lt,
    Lte,
    Gt,
    Gte,
    Eq,
    Ne,
}

impl Op {
    fn text(self) -> &'static str {
        ["<", "<=", ">", ">=", "==", "!="][self as usize]
    }

    fn accepts(self, order: Ordering) -> bool {
        match self {
            Op::Lt => order.is_lt(),
            Op::Lte => order.is_le(),
            Op::Gt => order.is_gt(),
            Op::Gte => order.is_ge(),
            Op::Eq => order.is_eq(),
            Op::Ne => order.is_ne(),
        }
    }
}

#[derive(Clone, Debug)]
enum Tree {
    Literal(&'static str),
    Input(usize),
    /// An earlier rule, modulo how many there are.
    Rule(usize),
    Add(Box<Tree>, Box<Tree>),
    Sub(Box<Tree>, Box<Tree>),
    Mul(Box<Tree>, Box<Tree>),
    Div(Box<Tree>, Box<Tree>),
    Max(Box<Tree>, Box<Tree>),
    Min(Box<Tree>, Box<Tree>),
    Floor(Box<Tree>),
    Ceil(Box<Tree>),
}

fn binary(make: fn(Box<Tree>, Box<Tree>) -> Tree, left: &Tree, right: &Tree) -> Tree {
    make(Box::new(left.clone()), Box::new(right.clone()))
}

/// The same value computed in another order, so that rounding each quotient
/// would usually give other digits.
fn rearranged(tree: &Tree) -> Tree {
    match tree {
        Tree::Literal(_) | Tree::Input(_) | Tree::Rule(_) => tree.clone(),
        Tree::Add(left, right) => binary(Tree::Add, &rearranged(right), &rearranged(left)),
        Tree::Sub(left, right) => binary(
            Tree::Add,
            &binary(Tree::Mul, &Tree::Literal("-1"), &rearranged(right)),
            &rearranged(left),
        ),
        Tree::Mul(left, right) => match &**left {
            Tree::Div(dividend, divisor) => binary(
                Tree::Div,
                &binary(Tree::Mul, &rearranged(dividend), &rearranged(right)),
                &rearranged(divisor),
            ),
            _ => binary(Tree::Mul, &rearranged(right), &rearranged(left)),
        },
        Tree::Div(left, right) => binary(
            Tree::Mul,
            &binary(Tree::Div, &Tree::Literal("1"), &rearranged(right)),
            &rearranged(left),
        ),
        Tree::Max(left, right) => binary(Tree::Max, &rearranged(right), &rearranged(left)),
        Tree::Min(left, right) => binary(Tree::Min, &rearranged(right), &rearranged(left)),
        Tree::Floor(value) => Tree::Floor(Box::new(rearranged(value))),
        Tree::Ceil(value) => Tree::Ceil(Box::new(rearranged(value))),
    }
}

/// A formula. `rules` earlier rules exist.
fn formula(tree: &Tree, rules: usize) -> String {
    let pair = |operator: &str, left: &Tree, right: &Tree| {
        format!(
            "({} {operator} {})",
            formula(left, rules),
            formula(right, rules)
        )
    };
    let call = |name: &str, left: &Tree, right: &Tree| {
        format!(
            "{name}({}, {})",
            formula(left, rules),
            formula(right, rules)
        )
    };
    match tree {
        Tree::Literal(value) => match value.strip_prefix('-') {
            Some(magnitude) => format!("(0 - {})", literal(magnitude)),
            None => literal(value),
        },
        Tree::Input(index) => format!("input_{index}"),
        Tree::Rule(index) => match rules {
            0 => "3".to_string(),
            rules => format!("value_{}", index % rules),
        },
        Tree::Add(left, right) => pair("+", left, right),
        Tree::Sub(left, right) => pair("-", left, right),
        Tree::Mul(left, right) => pair("*", left, right),
        Tree::Div(left, right) => pair("/", left, right),
        Tree::Max(left, right) => call("max", left, right),
        Tree::Min(left, right) => call("min", left, right),
        Tree::Floor(value) => format!("floor({})", formula(value, rules)),
        Tree::Ceil(value) => format!("ceil({})", formula(value, rules)),
    }
}

#[derive(Clone, Debug)]
struct Comparison {
    left: Tree,
    op: Op,
    right: Tree,
}

#[derive(Clone, Debug)]
struct Definition {
    /// `if condition: first, else: second`, or `first` alone.
    condition: Option<Comparison>,
    first: Tree,
    second: Tree,
    /// Currency and mode.
    rounding: Option<(&'static str, u32, Mode)>,
}

#[derive(Clone, Debug)]
struct Program {
    values: Vec<Definition>,
    judgments: Vec<Comparison>,
    /// `rows[row][input]`.
    rows: Vec<[&'static str; INPUTS]>,
}

const INPUTS: usize = 3;
const INPUT_NAMES: [&str; INPUTS] = ["input_0", "input_1", "input_2"];

impl Program {
    fn source(&self) -> String {
        let comparison = |comparison: &Comparison, rules: usize| {
            format!(
                "{} {} {}",
                formula(&comparison.left, rules),
                comparison.op.text(),
                formula(&comparison.right, rules)
            )
        };
        let mut source = module(&[]);
        for (index, definition) in self.values.iter().enumerate() {
            let first = formula(&definition.first, index);
            let text = match &definition.condition {
                None => first,
                Some(condition) => format!(
                    "if {}: {first}\nelse: {}",
                    comparison(condition, index),
                    formula(&definition.second, index)
                ),
            };
            let extra = definition
                .rounding
                .map_or(String::new(), |(unit, _, mode)| {
                    let mode = match mode {
                        Mode::HalfUp => "half_up",
                        Mode::HalfEven => "half_even",
                        Mode::Floor => "floor",
                        Mode::Ceil => "ceil",
                    };
                    format!("    unit: {unit}\n    rounding: {mode}\n")
                });
            source.push_str(&rule(
                "Household",
                &(&format!("value_{index}"), "Money", &extra, &text),
            ));
        }
        for (index, judgment) in self.judgments.iter().enumerate() {
            source.push_str(&rule(
                "Household",
                &(
                    &format!("judgment_{index}"),
                    "Judgment",
                    "",
                    &comparison(judgment, self.values.len()),
                ),
            ));
        }
        source
    }

    fn outputs(&self) -> Vec<String> {
        (0..self.values.len())
            .map(|index| format!("value_{index}"))
            .chain((0..self.judgments.len()).map(|index| format!("judgment_{index}")))
            .collect()
    }

    fn evaluate(&self) -> Result<Vec<BTreeMap<String, String>>, String> {
        let columns = (0..INPUTS)
            .map(|input| self.rows.iter().map(|row| row[input]).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        let source = self.source();
        // A dataset may hold only the inputs that the program reads.
        let inputs = INPUT_NAMES
            .iter()
            .zip(&columns)
            .filter(|(name, _)| source.contains(**name))
            .map(|(name, column)| (*name, column.as_slice()))
            .collect::<Vec<_>>();
        let outputs = self.outputs();
        evaluate_with_members(
            &source,
            &inputs,
            &vec![0; self.rows.len()],
            &[],
            &outputs.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    }

    /// Every output's expected text on every row, or the first error.
    fn expected<N: Reference>(&self) -> Result<Vec<BTreeMap<String, String>>, Stop> {
        self.rows
            .iter()
            .map(|inputs| {
                let mut values: Vec<N> = Vec::new();
                let mut answers = BTreeMap::new();
                for (index, definition) in self.values.iter().enumerate() {
                    let taken = match &definition.condition {
                        Some(condition) => condition.holds(inputs, &values)?,
                        None => true,
                    };
                    let branch = if taken {
                        &definition.first
                    } else {
                        &definition.second
                    };
                    let mut value = N::of(branch, inputs, &values)?;
                    if let Some((_, places, mode)) = definition.rounding {
                        value = value.rounded(places, mode)?;
                    }
                    answers.insert(format!("value_{index}"), value.written()?);
                    values.push(value);
                }
                for (index, judgment) in self.judgments.iter().enumerate() {
                    answers.insert(
                        format!("judgment_{index}"),
                        word(judgment.holds(inputs, &values)?).to_string(),
                    );
                }
                Ok(answers)
            })
            .collect()
    }
}

impl Comparison {
    fn holds<N: Reference>(&self, inputs: &[&str; INPUTS], rules: &[N]) -> Result<bool, Stop> {
        let left = N::of(&self.left, inputs, rules)?;
        let right = N::of(&self.right, inputs, rules)?;
        Ok(self.op.accepts(left.compare(&right)))
    }
}

/// Why a reference has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    DivisionByZero,
    Overflow,
    /// Two plain decimals whose result needs more than 28 digits. The engine
    /// rounds it, as it always did, so the exact reference does not apply.
    PlainRounding,
}

/// One way to compute a tree.
trait Reference: Clone {
    fn literal(value: Decimal) -> Self;
    fn add(&self, other: &Self) -> Result<Self, Stop>;
    fn sub(&self, other: &Self) -> Result<Self, Stop>;
    fn mul(&self, other: &Self) -> Result<Self, Stop>;
    fn div(&self, other: &Self) -> Result<Self, Stop>;
    /// The order of the values, and that `min` and `max` choose by.
    fn compare(&self, other: &Self) -> Ordering;
    fn choose(&self, other: &Self) -> Ordering;
    /// Declared rounding, `floor` and `ceil`: exactly `places` places.
    fn rounded(&self, places: u32, mode: Mode) -> Result<Self, Stop>;
    fn written(&self) -> Result<String, Stop>;

    fn of(tree: &Tree, inputs: &[&str; INPUTS], rules: &[Self]) -> Result<Self, Stop> {
        let of = |tree: &Tree| Self::of(tree, inputs, rules);
        Ok(match tree {
            Tree::Literal(value) => Self::literal(decimal(value)),
            Tree::Input(index) => Self::literal(decimal(inputs[*index])),
            Tree::Rule(index) => match rules.len() {
                0 => Self::literal(Decimal::from(3)),
                count => rules[index % count].clone(),
            },
            Tree::Add(left, right) => of(left)?.add(&of(right)?)?,
            Tree::Sub(left, right) => of(left)?.sub(&of(right)?)?,
            Tree::Mul(left, right) => of(left)?.mul(&of(right)?)?,
            Tree::Div(left, right) => {
                // The divisor is evaluated first.
                let divisor = of(right)?;
                of(left)?.div(&divisor)?
            }
            Tree::Max(left, right) => {
                let (left, right) = (of(left)?, of(right)?);
                if right.choose(&left).is_gt() {
                    right
                } else {
                    left
                }
            }
            Tree::Min(left, right) => {
                let (left, right) = (of(left)?, of(right)?);
                if right.choose(&left).is_lt() {
                    right
                } else {
                    left
                }
            }
            Tree::Floor(value) => of(value)?.rounded(0, Mode::Floor)?,
            Tree::Ceil(value) => of(value)?.rounded(0, Mode::Ceil)?,
        })
    }
}

/// The engine's contract: an exact value, and the running decimal that gives
/// the digits of one no decimal holds.
#[derive(Clone, Debug)]
struct Contract {
    exact: Exact,
    running: Decimal,
}

impl Contract {
    fn combined(
        &self,
        other: &Self,
        exact: Exact,
        divides: bool,
        running: Option<Decimal>,
    ) -> Result<Self, Stop> {
        let bound = Exact::of(Decimal::MAX);
        if exact.compare(&bound).is_gt() || exact.compare(&bound.negated()).is_lt() {
            return Err(Stop::Overflow);
        }
        // An operation other than division on two values that decimals hold is
        // the decimals' operation, which may round.
        if !divides
            && self.exact.as_decimal().is_some()
            && other.exact.as_decimal().is_some()
            && exact.as_decimal().is_none()
        {
            return Err(Stop::PlainRounding);
        }
        Ok(Self {
            exact,
            running: running.ok_or(Stop::PlainRounding)?,
        })
    }
}

impl Reference for Contract {
    fn literal(value: Decimal) -> Self {
        Self {
            exact: Exact::of(value),
            running: value,
        }
    }

    fn add(&self, other: &Self) -> Result<Self, Stop> {
        let running = self.running.checked_add(other.running);
        self.combined(other, self.exact.plus(&other.exact), false, running)
    }

    fn sub(&self, other: &Self) -> Result<Self, Stop> {
        let running = self.running.checked_sub(other.running);
        self.combined(
            other,
            self.exact.plus(&other.exact.negated()),
            false,
            running,
        )
    }

    fn mul(&self, other: &Self) -> Result<Self, Stop> {
        let running = self.running.checked_mul(other.running);
        self.combined(other, self.exact.times(&other.exact), false, running)
    }

    fn div(&self, other: &Self) -> Result<Self, Stop> {
        let inverse = other.exact.inverse().ok_or(Stop::DivisionByZero)?;
        let running = self.running.checked_div(other.running);
        self.combined(other, self.exact.times(&inverse), true, running)
    }

    fn compare(&self, other: &Self) -> Ordering {
        self.exact.compare(&other.exact)
    }

    fn choose(&self, other: &Self) -> Ordering {
        self.compare(other)
            .then_with(|| self.running.cmp(&other.running))
    }

    fn rounded(&self, places: u32, mode: Mode) -> Result<Self, Stop> {
        let rounded = self.exact.declared(places, mode);
        rounded.map(Self::literal).ok_or(Stop::Overflow)
    }

    fn written(&self) -> Result<String, Stop> {
        if let Some(value) = self.exact.as_decimal() {
            return Ok(value.normalize().to_string());
        }
        let magnitude = |value: Exact| {
            if value.sign().is_lt() {
                value.negated()
            } else {
                value
            }
        };
        let drift = magnitude(Exact::of(self.running).plus(&self.exact.negated()))
            .times(&Exact::of(Decimal::from(10_i64.pow(18))));
        let near = drift.compare(&Exact::of(Decimal::ONE)).is_le()
            || drift.compare(&magnitude(self.exact.clone())).is_le();
        Ok(if near {
            self.running
        } else {
            self.exact.rounded(28, Mode::HalfEven)
        }
        .normalize()
        .to_string())
    }
}

/// Decimal arithmetic alone, how the engine computed before.
impl Reference for Decimal {
    fn literal(value: Decimal) -> Self {
        value
    }

    fn add(&self, other: &Self) -> Result<Self, Stop> {
        self.checked_add(*other).ok_or(Stop::Overflow)
    }

    fn sub(&self, other: &Self) -> Result<Self, Stop> {
        self.checked_sub(*other).ok_or(Stop::Overflow)
    }

    fn mul(&self, other: &Self) -> Result<Self, Stop> {
        self.checked_mul(*other).ok_or(Stop::Overflow)
    }

    fn div(&self, other: &Self) -> Result<Self, Stop> {
        if other.is_zero() {
            return Err(Stop::DivisionByZero);
        }
        self.checked_div(*other).ok_or(Stop::Overflow)
    }

    fn compare(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }

    fn choose(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }

    fn rounded(&self, places: u32, mode: Mode) -> Result<Self, Stop> {
        // A decimal without room for more places has no digits there to round.
        Ok(Exact::of(*self).rounded(places, mode))
    }

    fn written(&self) -> Result<String, Stop> {
        Ok(self.normalize().to_string())
    }
}

const LITERALS: &[&str] = &[
    "0", "1", "2", "3", "6", "7", "9", "11", "12", "100", "300", "0.1", "0.5", "1.5", "0.015",
    "0.125", "1.3", "-1", "-2.5",
];

const INPUT_VALUES: &[&str] = &[
    "0", "1", "3", "5", "7", "12", "99.99", "200", "300", "18000", "0.01", "-3", "-0.5",
];

fn tree(literals: &'static [&'static str], divides: bool) -> BoxedStrategy<Tree> {
    let leaf = prop_oneof![
        4 => proptest::sample::select(literals).prop_map(Tree::Literal),
        2 => (0..INPUTS).prop_map(Tree::Input),
        2 => (0..4usize).prop_map(Tree::Rule),
    ];
    leaf.prop_recursive(4, 16, 2, move |inner| {
        let pair = (inner.clone(), inner.clone());
        let two = move |make: fn(Box<Tree>, Box<Tree>) -> Tree| {
            pair.clone()
                .prop_map(move |(left, right)| make(Box::new(left), Box::new(right)))
        };
        let division = if divides { Tree::Div } else { Tree::Sub };
        prop_oneof![
            2 => two(Tree::Add),
            2 => two(Tree::Sub),
            3 => two(Tree::Mul),
            5 => two(division),
            1 => two(Tree::Max),
            1 => two(Tree::Min),
            1 => inner.clone().prop_map(|value| Tree::Floor(Box::new(value))),
            1 => inner.prop_map(|value| Tree::Ceil(Box::new(value))),
        ]
    })
    .boxed()
}

fn comparison(literals: &'static [&'static str], divides: bool) -> BoxedStrategy<Comparison> {
    let op = prop_oneof![
        Just(Op::Lt),
        Just(Op::Lte),
        Just(Op::Gt),
        Just(Op::Gte),
        Just(Op::Eq),
        Just(Op::Ne),
    ];
    let tree = || tree(literals, divides);
    // Mostly a value against itself computed another way, at the threshold or
    // a hundredth to either side.
    let right = prop_oneof![
        3 => Just(None),
        1 => Just(Some(Err("0.01"))),
        1 => Just(Some(Err("-0.01"))),
        2 => tree().prop_map(|tree| Some(Ok(tree))),
    ];
    (tree(), op, right)
        .prop_map(|(left, op, right)| {
            let right = match right {
                None => rearranged(&left),
                Some(Err(nudge)) => binary(Tree::Add, &rearranged(&left), &Tree::Literal(nudge)),
                Some(Ok(tree)) => tree,
            };
            Comparison { left, op, right }
        })
        .boxed()
}

fn program(
    literals: &'static [&'static str],
    inputs: &'static [&'static str],
    divides: bool,
) -> impl Strategy<Value = Program> {
    let mode = prop_oneof![
        Just(Mode::HalfUp),
        Just(Mode::HalfEven),
        Just(Mode::Floor),
        Just(Mode::Ceil),
    ];
    let currency = prop_oneof![Just(("USD", 2)), Just(("JPY", 0))];
    let rounding = proptest::option::weighted(
        0.4,
        (currency, mode).prop_map(|((unit, places), mode)| (unit, places, mode)),
    );
    let tree = move || tree(literals, divides);
    // A rounded value sits on a tie when a value is taken from itself computed
    // another way and half a cent is added.
    let first = prop_oneof![
        3 => tree(),
        1 => (tree(), proptest::sample::select(&["0.005", "2.5", "-0.015"][..])).prop_map(
            |(tree, tie)| binary(
                Tree::Add,
                &binary(Tree::Sub, &tree, &rearranged(&tree)),
                &Tree::Literal(tie),
            )
        ),
    ];
    let definition = (
        proptest::option::weighted(0.25, comparison(literals, divides)),
        first,
        tree(),
        rounding,
    )
        .prop_map(|(condition, first, second, rounding)| Definition {
            condition,
            first,
            second,
            rounding,
        });
    (
        proptest::collection::vec(definition, 1..=4),
        proptest::collection::vec(comparison(literals, divides), 1..=3),
        proptest::collection::vec(
            proptest::array::uniform3(proptest::sample::select(inputs)),
            1..=3,
        ),
    )
        .prop_map(|(values, judgments, rows)| Program {
            values,
            judgments,
            rows,
        })
}

fn setting<T: FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn runner(property: u8) -> TestRunner {
    let seed: u64 = setting("AXIOM_FRACTION_SEED", 0x318_2026_1221);
    let mut bytes = [property; 32];
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    TestRunner::new_with_rng(
        Config {
            cases: setting("AXIOM_FRACTION_CASES", 400),
            max_global_rejects: u32::MAX,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &bytes),
    )
}

/// The error text the engine gives for a reference's.
fn error_text(stop: Stop) -> &'static str {
    match stop {
        Stop::DivisionByZero => "division by zero",
        Stop::Overflow => "overflow",
        Stop::PlainRounding => unreachable!("such a case is rejected"),
    }
}

fn check(
    program: &Program,
    expected: Result<Vec<BTreeMap<String, String>>, Stop>,
) -> Result<(), TestCaseError> {
    let actual = program.evaluate();
    let source = program.source();
    match expected {
        Ok(rows) => prop_assert_eq!(actual, Ok(rows), "{}", source),
        Err(stop) => {
            let error = actual.expect_err(&source);
            prop_assert!(error.contains(error_text(stop)), "{}\n{}", error, source);
        }
    }
    Ok(())
}

/// Random programs that divide: every comparison, choice, rounded output and
/// written value is what the exact reference gives, in all three evaluators.
#[test]
fn programs_that_divide_match_an_exact_rational_evaluator() {
    let (answered, changed, failed) = (Cell::new(0_u32), Cell::new(0_u32), Cell::new(0_u32));
    let mut runner = runner(1);
    runner
        .run(&program(LITERALS, INPUT_VALUES, true), |program| {
            let expected = program.expected::<Contract>();
            match &expected {
                Err(Stop::PlainRounding) => {
                    return Err(TestCaseError::reject("a plain decimal rounds"));
                }
                Err(_) => failed.set(failed.get() + 1),
                Ok(rows) => {
                    answered.set(answered.get() + 1);
                    if program.expected::<Decimal>().as_ref() != Ok(rows) {
                        changed.set(changed.get() + 1);
                    }
                }
            }
            check(&program, expected)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    // The generator must reach what the property is about: programs whose
    // answer rounded quotients get wrong.
    let (answered, changed, failed) = (answered.get(), changed.get(), failed.get());
    println!("{answered} answered, {changed} of them differently from decimals, {failed} failed");
    assert!(answered > failed, "{answered} answered, {failed} failed");
    assert!(changed * 10 > answered, "{changed} of {answered} changed");
}

/// Literals and inputs that need all 28 digits, so that products round and
/// some results leave the range.
const WIDE: &[&str] = &[
    "0",
    "1",
    "-1",
    "0.5",
    "2.50",
    "300",
    "0.0000000000000000000000000001",
    "0.6666666666666666666666666667",
    "3.1415926535897932384626433833",
    "79228162514264337593543950335",
    "-79228162514264337593543950334",
    "123456789012345.678901234567",
    "1000000000000000",
];

/// Random programs that divide numbers of every width, where fractions meet
/// decimals that round, results out of range and digits that cancel. No
/// reference covers these; the three evaluators agree on them.
#[test]
fn programs_that_divide_wide_numbers_agree_in_every_evaluator() {
    let mut runner = runner(3);
    runner
        .run(&program(WIDE, WIDE, true), |program| {
            // `evaluate` asserts the agreement.
            let _answers_or_error = program.evaluate();
            Ok(())
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
}

/// Random programs that do not divide compute in plain decimals, as they
/// always did: rounding in the 28th digit, and overflow, included.
#[test]
fn programs_that_do_not_divide_compute_in_plain_decimals() {
    let mut runner = runner(2);
    runner
        .run(&program(WIDE, WIDE, false), |program| {
            let expected = program.expected::<Decimal>();
            check(&program, expected)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
}

/// Amounts of the members of a sum, up to the ends of the decimal range.
const AMOUNTS: &[&str] = &[
    "0",
    "1",
    "-1",
    "2",
    "200",
    "-0.01",
    "0.0000000000000000000000000001",
    "3.1415926535897932384626433833",
    "39614081257132168796771975168",
    "-39614081257132168796771975168",
    MAX,
    "-79228162514264337593543950335",
];

const DIVISORS: &[&str] = &["1", "1", "2", "3", "7", "11", "12", "1000003"];

/// The `(amount, divisor)` of up to fourteen members in a random order. One of
/// them at least is a fraction.
fn sum_members() -> impl Strategy<Value = Vec<(&'static str, &'static str)>> {
    let member = (
        proptest::sample::select(AMOUNTS),
        proptest::sample::select(DIVISORS),
    );
    let fraction = (
        proptest::sample::select(&["1", "-2", "200"][..]),
        proptest::sample::select(&["3", "7", "11"][..]),
    );
    (fraction, proptest::collection::vec(member, 0..14))
        .prop_map(|(fraction, mut members)| {
            members.push(fraction);
            members
        })
        .prop_shuffle()
}

/// What is decided on a sum with a fraction in it, and whether it is out of
/// range, follows from the exact sum of its members in every evaluator,
/// whatever their order. Of more than ten members, explain meets `p10` before
/// `p2` and dense after it.
#[test]
fn related_sums_match_an_exact_sum_in_every_order() {
    let source = shares(&[
        ("at_least", "Judgment", "", "total >= part"),
        ("equal", "Judgment", "", "total == part"),
        ("whole", "Decimal", "", "floor(total)"),
    ]);
    let (answered, failed) = (Cell::new(0_u32), Cell::new(0_u32));
    let mut runner = runner(4);
    runner
        .run(&sum_members(), |members| {
            let mut total = Exact::of(Decimal::ZERO);
            for (amount, divisor) in &members {
                let divisor = Exact::of(decimal(divisor)).inverse().expect("not zero");
                total = total.plus(&Exact::of(decimal(amount)).times(&divisor));
            }
            let bound = Exact::of(Decimal::MAX);
            let in_range = total.compare(&bound).is_le() && total.compare(&bound.negated()).is_ge();
            // The nearest decimal, a hair to one side of the total or on it.
            let part = if in_range {
                total.rounded(28, Mode::HalfEven)
            } else {
                Decimal::ZERO
            };
            let written = part.to_string();
            let (amounts, divisors): (Vec<_>, Vec<_>) = members.iter().copied().unzip();
            let actual = evaluate_with_members(
                &source,
                &[("part", &[written.as_str()])],
                &[members.len()],
                &[("amount", &amounts), ("divisor", &divisors)],
                &["at_least", "equal", "whole"],
            );
            if in_range {
                answered.set(answered.get() + 1);
                let order = total.compare(&Exact::of(part));
                let whole = total.rounded(0, Mode::Floor);
                let expected = [
                    ("at_least", word(order.is_ge()).to_string()),
                    ("equal", word(order.is_eq()).to_string()),
                    ("whole", whole.normalize().to_string()),
                ]
                .map(|(name, answer)| (name.to_string(), answer));
                prop_assert_eq!(actual, Ok(vec![BTreeMap::from(expected)]), "{:?}", members);
            } else {
                failed.set(failed.get() + 1);
                let error = actual.expect_err("the total is out of range");
                prop_assert!(
                    error.contains("overflow: addition"),
                    "{}\n{:?}",
                    error,
                    members
                );
            }
            Ok(())
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    let (answered, failed) = (answered.get(), failed.get());
    println!("{answered} answered, {failed} out of range");
    assert!(answered > failed / 4 && failed > answered / 100);
}
