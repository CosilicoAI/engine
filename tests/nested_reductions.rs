//! A reduction over periods in the argument of another, wherever it stands
//! (#71). An argument is evaluated in one period, where a reduction has no
//! periods to reduce, so dense refuses it when it compiles.

use std::collections::HashMap;

use axiom_rules_engine::compile::CompiledProgramArtifact;
use axiom_rules_engine::dense::{
    CalculationLifetimePlan, DenseBatchSpec, DenseColumn, DenseCompileError, DenseCompiledProgram,
    DenseOutputValue,
};
use axiom_rules_engine::model::{Period, PeriodKind};

/// Household rules, as names and formulas, beside two rules of its members. A
/// name that starts with `is_` is a judgment.
fn artifact(rules: &[(&str, &str)]) -> CompiledProgramArtifact {
    let mut text = String::from(
        "format: rulespec/v1
rules:
  - {name: member_of_household, kind: data_relation,
     data_relation: {arity: 2, arguments: [Person, Household]}}
  - {name: best, kind: derived, entity: Person, dtype: Money, period: Year,
     effective_from: 1960-01-01, formula: max_over_periods(wage)}
  - {name: earner, kind: derived, entity: Person, dtype: Judgment, period: Year,
     effective_from: 1960-01-01, formula: max_over_periods(wage) > 0}
  - {name: earners, kind: derived_relation, derived_relation: {arity: 2,
     source_relation: member_of_household, entity: EarnerHousehold, member_relation: earning},
     versions: [{effective_from: 1960-01-01, formula: earner}]}
",
    );
    for (name, formula) in rules {
        let dtype = if name.starts_with("is_") {
            "Judgment"
        } else {
            "Money"
        };
        text += &format!(
            "  - {{name: {name}, kind: derived, entity: Household, dtype: {dtype}, period: Year,
     effective_from: 1960-01-01, formula: \"{formula}\"}}\n"
        );
    }
    CompiledProgramArtifact::from_rulespec_str(&text).unwrap()
}

fn compile(rules: &[(&str, &str)]) -> Result<DenseCompiledProgram, DenseCompileError> {
    let outputs = rules
        .iter()
        .map(|(name, _)| name.to_string())
        .collect::<Vec<_>>();
    DenseCompiledProgram::from_artifact_for_outputs(&artifact(rules), Some("Household"), &outputs)
}

#[track_caller]
fn assert_refused(rules: &[(&str, &str)], expected: (&str, &str, Option<&str>)) {
    match compile(rules).err() {
        Some(DenseCompileError::NestedOverPeriods {
            outer,
            inner,
            through,
        }) => {
            assert_eq!((outer, inner, through.as_deref()), expected, "{rules:?}")
        }
        other => panic!("{rules:?}: {other:?}"),
    }
}

const PEAK: (&str, &str) = ("peak", "max_over_periods(pay)");

#[test]
fn a_reduction_in_a_condition_is_refused() {
    let direct = ("sum_over_periods", "max_over_periods", None);
    for formula in [
        "sum_over_periods(if max_over_periods(pay) > 0: 1 else: 0)",
        "sum_over_periods(if pay > 0 and not (max_over_periods(pay) > 9): 1 else: 0)",
        "sum_over_periods(floor(pay / max(1, max_over_periods(pay))))",
    ] {
        assert_refused(&[("total", formula)], direct);
    }
}

#[test]
fn a_reduction_reached_through_rules_is_refused_and_named() {
    let through_peak = ("sum_over_periods", "max_over_periods", Some("peak"));
    let total = ("total", "sum_over_periods(peak)");
    assert_refused(&[PEAK, total], through_peak);
    // Dense checks both branches even when every observation has positive pay.
    assert_refused(
        &[
            PEAK,
            ("total", "sum_over_periods(if pay > 0: pay else: peak)"),
        ],
        through_peak,
    );
    // The reader can come first, and rules can stand between.
    assert_refused(&[total, PEAK], through_peak);
    let half = ("half", "peak / 2");
    let high = ("is_high", "half > 10");
    let years = ("years", "count_over_periods(if is_high: 1 else: 0)");
    let expected = ("count_over_periods", "max_over_periods", Some("peak"));
    assert_refused(&[years, high, half, PEAK], expected);
    // The top-N count of an inner reduction does not hide it either.
    let top = ("top", "sum_top_n_over_periods(pay, 1)");
    let expected = ("max_over_periods", "sum_top_n_over_periods", Some("top"));
    assert_refused(&[top, ("most", "max_over_periods(top)")], expected);
}

/// These were refused as something dense does not support yet.
#[test]
fn a_reduction_in_a_related_expression_is_refused_as_nested() {
    for (argument, through) in [
        ("count_where(member_of_household, earner)", "earner"),
        ("len(earners)", "earner"),
        ("sum(member_of_household.best)", "best"),
        ("sum_where(member_of_household, wage, earner)", "earner"),
    ] {
        let formula = format!("sum_over_periods({argument})");
        let expected = ("sum_over_periods", "max_over_periods", Some(through));
        assert_refused(&[("total", &formula)], expected);
    }
}

fn year(year: i32) -> Period {
    let date = |month, day| chrono::NaiveDate::from_ymd_opt(year, month, day).unwrap();
    Period {
        kind: PeriodKind::TaxYear,
        start: date(1, 1),
        end: date(12, 31),
    }
}

fn pay(value: i64) -> DenseBatchSpec {
    DenseBatchSpec {
        row_count: 1,
        inputs: HashMap::from([("pay".to_string(), DenseColumn::Integer(vec![value]))]),
        relations: HashMap::new(),
    }
}

/// Reductions side by side, and one that chooses a top-N count, are not nested.
#[test]
fn reductions_that_are_not_nested_still_answer() {
    let rules = [
        PEAK,
        ("mean", "sum_over_periods(pay) / count_over_periods(pay)"),
        ("over", "if peak > 25: peak - mean else: 0"),
        (
            "best_paid",
            "sum_top_n_over_periods(pay, count_over_periods(if pay > 15: 1 else: 0))",
        ),
        ("again", "sum_over_periods(pay) + peak + peak"),
        ("peakish", "pay"),
        ("all_pay", "sum_over_periods(peakish)"),
    ];
    let program = compile(&rules).unwrap();
    let outputs = ["peak", "mean", "over", "best_paid", "again", "all_pay"].map(String::from);
    let batches = [10, 20, 30].map(pay).to_vec();
    let periods = [2001, 2002, 2003].map(year);
    let result = program
        .execute_lifetime(&periods, batches, &outputs)
        .unwrap();
    let value = |name: &str| match &result.outputs[name] {
        DenseOutputValue::Scalar(DenseColumn::Decimal(values)) => values[0].to_string(),
        other => panic!("{name}: {other:?}"),
    };
    let values = outputs.each_ref().map(|name| value(name));
    assert_eq!(values, ["30", "20", "10", "50", "120", "60"]);
}

/// Only the version a calculation period picks is compiled, so only it counts.
#[test]
fn a_version_that_is_not_in_force_refuses_nothing() {
    let mut source = artifact(&[("rate", "pay"), ("total", "sum_over_periods(rate)")]);
    let old = artifact(&[("rate", "max_over_periods(pay)"), ("total", "rate")]);
    let mut version = old
        .program
        .derived
        .iter()
        .find(|rule| rule.name == "rate")
        .unwrap()
        .versions[0]
        .clone();
    let rate = source
        .program
        .derived
        .iter_mut()
        .find(|rule| rule.name == "rate")
        .unwrap();
    version.effective_to = Some("2009-12-31".parse().unwrap());
    rate.versions[0].effective_from = "2010-01-01".parse().unwrap();
    rate.versions.insert(0, version);
    let source = CompiledProgramArtifact::compile(source.program).unwrap();
    let plan = |at| CalculationLifetimePlan::from_artifact(&source, "Household", year(at));
    plan(2020).unwrap();
    assert!(matches!(
        plan(2005),
        Err(DenseCompileError::NestedOverPeriods { .. })
    ));
}

/// Exercise the full compiler on a chain much deeper than the call stack.
/// The dense unit test counts visits to shared rules and relations.
#[test]
fn many_reductions_over_one_long_chain_compile() {
    let mut rules = vec![("r0".to_string(), "pay".to_string())];
    rules.extend((1..3000).map(|i| (format!("r{i}"), format!("r{} + 1", i - 1))));
    rules.extend((0..3000).map(|i| (format!("s{i}"), "sum_over_periods(r2999)".to_string())));
    let rules = rules
        .iter()
        .map(|(n, f)| (n.as_str(), f.as_str()))
        .collect::<Vec<_>>();
    assert!(compile(&rules).is_ok());
}

#[test]
fn fallback_labels_are_inert_but_subjects_and_comparisons_are_reads() {
    use axiom_rules_engine::spec::{DerivedSemanticsSpec, ScalarExprSpec as Expr};

    let outputs = ["total".to_string()];
    for (condition, subject) in [
        ("pay > 0", Expr::Input { name: "pay".into() }),
        (
            "pay > 0",
            Expr::Derived {
                name: "peak".into(),
            },
        ),
        ("pay > peak", Expr::Input { name: "pay".into() }),
    ] {
        let label_only = condition == "pay > 0" && matches!(subject, Expr::Input { .. });
        let formula = format!("sum_over_periods(if {condition}: pay else: 0)");
        let mut source = artifact(&[PEAK, ("total", &formula)]);
        let total = source
            .program
            .derived
            .iter_mut()
            .find(|r| r.name == "total")
            .unwrap();
        let DerivedSemanticsSpec::Scalar {
            expr: Expr::OverPeriods { value, .. },
        } = &mut total.versions[0].semantics
        else {
            unreachable!()
        };
        let Expr::If { else_expr, .. } = value.as_mut() else {
            unreachable!()
        };
        **else_expr = Expr::NoMatch {
            subject: Box::new(subject),
            patterns: vec![Expr::Derived {
                name: "peak".into(),
            }],
        };
        let source = CompiledProgramArtifact::compile(source.program).unwrap();
        let compiled =
            DenseCompiledProgram::from_artifact_for_outputs(&source, Some("Household"), &outputs);
        if label_only {
            let result = compiled
                .unwrap()
                .execute_lifetime(&[year(2001)], vec![pay(10)], &outputs)
                .unwrap();
            assert!(
                matches!(&result.outputs["total"], DenseOutputValue::Scalar(DenseColumn::Decimal(v)) if v[0] == 10.into())
            );
        } else {
            assert!(
                matches!(compiled, Err(DenseCompileError::NestedOverPeriods { through: Some(name), .. }) if name == "peak")
            );
        }
    }
}

#[test]
fn bounded_version_needs_a_calculation_period_in_either_order() {
    let mut source = artifact(&[PEAK, ("total", "sum_over_periods(peak)")]);
    let peak = source
        .program
        .derived
        .iter_mut()
        .find(|r| r.name == "peak")
        .unwrap();
    peak.versions[0].effective_to = Some(year(2009).end);
    let source = CompiledProgramArtifact::compile(source.program).unwrap();
    for outputs in [["peak", "total"], ["total", "peak"]] {
        let result = DenseCompiledProgram::from_artifact_for_outputs(
            &source,
            Some("Household"),
            &outputs.map(String::from),
        );
        assert!(
            matches!(result, Err(DenseCompileError::Unsupported(ref message)) if message.contains("versioned derived formulas in `peak`")),
            "{outputs:?}: {:?}",
            result.err()
        );
    }
}

fn relation_error(
    person: &str,
    household: &str,
    predicate: &str,
    output: &str,
) -> DenseCompileError {
    let source = CompiledProgramArtifact::from_rulespec_str(&format!(
        "format: rulespec/v1
rules:
  - {{name: members, kind: data_relation, data_relation: {{arity: 2, arguments: [Person, Household]}}}}
  - {{name: best, kind: derived, entity: Person, dtype: Money, period: Year,
     effective_from: 1960-01-01, formula: '{person}'}}
  - {{name: eligible, kind: derived, entity: Household, dtype: Judgment, period: Year,
     effective_from: 1960-01-01, formula: '{household}'}}
  - {{name: earners, kind: derived_relation, derived_relation: {{arity: 2,
     source_relation: members, entity: EarnerHousehold, member_relation: earning,
     slot_entities: [Person, Household]}},
     versions: [{{effective_from: 1960-01-01, formula: '{predicate}'}}]}}
  - {{name: adults, kind: derived_relation, derived_relation: {{arity: 2,
     source_relation: earners, entity: AdultHousehold, member_relation: adult,
     slot_entities: [Person, Household]}},
     versions: [{{effective_from: 1960-01-01, formula: age >= 18}}]}}
  - {{name: total, kind: derived, entity: Household, dtype: Money, period: Year,
     effective_from: 1960-01-01, formula: '{output}'}}
"
    )).unwrap();
    DenseCompiledProgram::from_artifact_for_outputs(&source, Some("Household"), &["total".into()])
        .err()
        .unwrap()
}

fn assert_nested(error: DenseCompileError, expected: Option<&str>) {
    assert!(
        matches!(&error, DenseCompileError::NestedOverPeriods {
        outer: "sum_over_periods", inner: "max_over_periods", through,
    } if through.as_deref() == expected),
        "{error}"
    );
    if let Some(name) = expected {
        assert!(error.to_string().contains(&format!("through `{name}`")));
    }
}

#[test]
fn nested_inside_a_related_rule() {
    let check = |person| relation_error(person, "pay > 0", "eligible", "sum(members.best)");
    assert_nested(check("sum_over_periods(max_over_periods(wage))"), None);
    assert!(matches!(
        check("sum_over_periods(wage)"),
        DenseCompileError::Unsupported(_)
    ));
}

#[test]
fn nested_inside_a_current_entity_predicate() {
    let check = |household| relation_error("wage", household, "eligible", "len(earners)");
    assert_nested(check("sum_over_periods(max_over_periods(pay)) > 0"), None);
    assert!(matches!(
        check("sum_over_periods(pay) > 0"),
        DenseCompileError::Unsupported(_)
    ));
}

#[test]
fn names_the_relation_holding_the_reduction() {
    assert_nested(
        relation_error(
            "wage",
            "pay > 0",
            "max_over_periods(wage) > 0",
            "sum_over_periods(len(earners))",
        ),
        Some("earners"),
    );
}

#[test]
fn names_the_source_relation_holding_the_reduction() {
    assert_nested(
        relation_error(
            "wage",
            "pay > 0",
            "max_over_periods(wage) > 0",
            "sum_over_periods(len(adults))",
        ),
        Some("earners"),
    );
}
