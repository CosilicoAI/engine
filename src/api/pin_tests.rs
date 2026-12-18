//! Tests for `apply_pins` after it stopped searching the program once per
//! pin.
//!
//! For every generated program and pin list, `apply_pins` returns what the
//! frozen pre-change implementation (`reference`) returns. When both succeed
//! it leaves the program exactly as the reference does; when both refuse it
//! leaves the program unchanged, where the reference had already wrapped the
//! pins before the failing one. That covers what the change must keep: the
//! first failing pin in request order reports (an unknown rule or a judgment
//! rule), a rule pinned twice is wrapped once with its later pin, and with
//! duplicate rule names the first is pinned. The named tests pin those cases,
//! and a scaled-up version of the audit's pin shape in time.

use std::time::{Duration, Instant};

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

use super::{ApiError, RulePin, apply_pins};
use crate::spec::{
    ComparisonOpSpec, DTypeSpec, DerivedSemanticsSpec, DerivedSpec, DerivedVersionSpec,
    JudgmentExprSpec, ProgramSpec, ScalarExprSpec, ScalarValueSpec,
};

/// `apply_pins` as `origin/main` had it at 5e6a8fd (unchanged since the
/// 2026-09-26 audit), one linear search per pin, with one change: a rule
/// pinned more than once is wrapped only by its last pin, as #240 made it.
/// Otherwise frozen: the body is the code as it stood.
mod reference {
    use super::super::{ApiError, RulePin};
    use crate::spec::{
        ComparisonOpSpec, DerivedSemanticsSpec, JudgmentExprSpec, ProgramSpec, ScalarExprSpec,
        ScalarValueSpec,
    };

    pub(super) fn apply_pins(program: &mut ProgramSpec, pins: &[RulePin]) -> Result<(), ApiError> {
        let last_pin: std::collections::HashMap<&str, usize> = pins
            .iter()
            .enumerate()
            .map(|(index, pin)| (pin.rule.as_str(), index))
            .collect();
        for (index, pin) in pins.iter().enumerate() {
            let rule = program
                .derived
                .iter_mut()
                .find(|derived| derived.name == pin.rule)
                .ok_or_else(|| ApiError::UnknownPinnedRule {
                    rule: pin.rule.clone(),
                })?;
            let judgment = matches!(rule.semantics, DerivedSemanticsSpec::Judgment { .. })
                || rule.versions.iter().any(|version| {
                    matches!(version.semantics, DerivedSemanticsSpec::Judgment { .. })
                });
            if judgment {
                return Err(ApiError::JudgmentRuleNotPinnable {
                    rule: pin.rule.clone(),
                });
            }
            if last_pin[pin.rule.as_str()] != index {
                continue;
            }
            let pin_expr = |original: ScalarExprSpec| DerivedSemanticsSpec::Scalar {
                expr: ScalarExprSpec::If {
                    condition: Box::new(JudgmentExprSpec::Comparison {
                        left: Box::new(ScalarExprSpec::Literal {
                            value: ScalarValueSpec::Integer { value: 0 },
                        }),
                        op: ComparisonOpSpec::Eq,
                        right: Box::new(ScalarExprSpec::Literal {
                            value: ScalarValueSpec::Integer { value: 0 },
                        }),
                    }),
                    then_expr: Box::new(ScalarExprSpec::Literal {
                        value: pin.value.clone(),
                    }),
                    else_expr: Box::new(original),
                },
            };
            if let DerivedSemanticsSpec::Scalar { expr } = rule.semantics.clone() {
                rule.semantics = pin_expr(expr);
            }
            for version in &mut rule.versions {
                if let DerivedSemanticsSpec::Scalar { expr } = version.semantics.clone() {
                    version.semantics = pin_expr(expr);
                }
            }
        }
        Ok(())
    }
}

const RULES: [&str; 4] = ["a", "b", "c", "d"];
const MISSING: &str = "missing";

fn integer(value: i64) -> ScalarExprSpec {
    ScalarExprSpec::Literal {
        value: ScalarValueSpec::Integer { value },
    }
}

fn semantics() -> impl Strategy<Value = DerivedSemanticsSpec> {
    prop_oneof![
        3 => (0..5_i64).prop_map(|value| DerivedSemanticsSpec::Scalar { expr: integer(value) }),
        1 => select(RULES.to_vec()).prop_map(|name| DerivedSemanticsSpec::Scalar {
            expr: ScalarExprSpec::Derived { name: name.to_string() },
        }),
        1 => select(RULES.to_vec()).prop_map(|name| DerivedSemanticsSpec::Judgment {
            expr: JudgmentExprSpec::Derived { name: name.to_string() },
        }),
    ]
}

fn rule(
    name: &str,
    semantics: DerivedSemanticsSpec,
    versions: Vec<DerivedSemanticsSpec>,
) -> DerivedSpec {
    DerivedSpec {
        id: None,
        name: name.to_string(),
        entity: "Household".to_string(),
        dtype: DTypeSpec::Integer,
        unit: None,
        period: None,
        rounding: None,
        source: None,
        source_url: None,
        corpus_citation_path: None,
        semantics,
        versions: versions
            .into_iter()
            .zip(2020..)
            .map(|(semantics, year)| DerivedVersionSpec {
                effective_from: chrono::NaiveDate::from_ymd_opt(year, 1, 1).expect("valid date"),
                effective_to: None,
                semantics,
            })
            .collect(),
    }
}

/// Programs of up to eight rules named from a pool of four, so names repeat
/// often (only an unvalidated artifact can hold that), with scalar and
/// judgment semantics on the rule and on its versions.
fn program() -> impl Strategy<Value = ProgramSpec> {
    vec(
        (select(RULES.to_vec()), semantics(), vec(semantics(), 0..=2))
            .prop_map(|(name, semantics, versions)| rule(name, semantics, versions)),
        0..=8,
    )
    .prop_map(|derived| ProgramSpec {
        derived,
        ..ProgramSpec::default()
    })
}

fn pins() -> impl Strategy<Value = Vec<RulePin>> {
    let value = prop_oneof![
        (0..3_i64).prop_map(|value| ScalarValueSpec::Integer { value }),
        Just(ScalarValueSpec::Decimal {
            value: "1.5".to_string()
        }),
        any::<bool>().prop_map(|value| ScalarValueSpec::Bool { value }),
    ];
    let names = RULES.iter().copied().chain([MISSING]).collect::<Vec<_>>();
    vec(
        (select(names), value).prop_map(|(rule, value)| RulePin {
            rule: rule.to_string(),
            value,
        }),
        0..6,
    )
}

/// The program `apply_pins` leaves, and its result with the error rendered,
/// since neither type has `Eq`.
fn applied(
    apply: fn(&mut ProgramSpec, &[RulePin]) -> Result<(), ApiError>,
    program: &ProgramSpec,
    pins: &[RulePin],
) -> (serde_json::Value, Result<(), String>) {
    let mut program = program.clone();
    let result = apply(&mut program, pins).map_err(|error| format!("{error:?}"));
    (
        serde_json::to_value(&program).expect("a program spec serializes"),
        result,
    )
}

#[test]
fn apply_pins_matches_the_reference() {
    let cases = std::env::var("AXIOM_PIN_CASES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(4_000);
    assert!(cases > 0, "AXIOM_PIN_CASES must be positive");
    let config = Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    };
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::from_seed(RngAlgorithm::ChaCha, &[7; 32]));
    let outcomes = std::cell::RefCell::new([0_u32; 3]);
    let result = runner.run(&(program(), pins()), |(program, pins)| {
        let actual = applied(apply_pins, &program, &pins);
        let expected = applied(reference::apply_pins, &program, &pins);
        prop_assert_eq!(&actual.1, &expected.1, "pins: {:?}", pins);
        if actual.1.is_ok() {
            prop_assert_eq!(&actual.0, &expected.0, "pins: {:?}", pins);
        } else {
            let unchanged = serde_json::to_value(&program).expect("a program spec serializes");
            prop_assert_eq!(&actual.0, &unchanged, "pins: {:?}", pins);
        }
        let outcome = match &actual.1 {
            Ok(()) => 0,
            Err(error) if error.starts_with("UnknownPinnedRule") => 1,
            Err(_) => 2,
        };
        outcomes.borrow_mut()[outcome] += 1;
        Ok(())
    });
    if let Err(error) = result {
        panic!("{error}");
    }
    // Without this, a generator drifting to one outcome would leave the
    // property passing on nothing.
    let [ok, unknown, judgment] = outcomes.into_inner();
    let share = |count: u32| f64::from(count) / f64::from(cases);
    assert!(
        share(ok) >= 0.2 && share(unknown) >= 0.1 && share(judgment) >= 0.1,
        "ok {ok}, unknown {unknown}, judgment {judgment} of {cases}"
    );
}

/// `if 0 == 0 then <value> else <original>`, the shape a pin wraps a rule in.
fn pinned(value: i64, original: ScalarExprSpec) -> ScalarExprSpec {
    ScalarExprSpec::If {
        condition: Box::new(JudgmentExprSpec::Comparison {
            left: Box::new(integer(0)),
            op: ComparisonOpSpec::Eq,
            right: Box::new(integer(0)),
        }),
        then_expr: Box::new(integer(value)),
        else_expr: Box::new(original),
    }
}

fn pin(rule: &str, value: i64) -> RulePin {
    RulePin {
        rule: rule.to_string(),
        value: ScalarValueSpec::Integer { value },
    }
}

fn scalar(name: &str, value: i64) -> DerivedSpec {
    rule(
        name,
        DerivedSemanticsSpec::Scalar {
            expr: integer(value),
        },
        Vec::new(),
    )
}

fn expr(rule: &DerivedSpec) -> serde_json::Value {
    serde_json::to_value(&rule.semantics).expect("semantics serialize")
}

fn scalar_semantics(expr: ScalarExprSpec) -> serde_json::Value {
    serde_json::to_value(DerivedSemanticsSpec::Scalar { expr }).expect("semantics serialize")
}

#[test]
fn a_rule_pinned_twice_is_wrapped_once_with_the_later_pin() {
    let mut program = ProgramSpec {
        derived: vec![scalar("a", 1), scalar("b", 2)],
        ..ProgramSpec::default()
    };
    apply_pins(&mut program, &[pin("a", 10), pin("b", 20), pin("a", 30)]).expect("both rules pin");
    assert_eq!(
        expr(&program.derived[0]),
        scalar_semantics(pinned(30, integer(1)))
    );
    assert_eq!(
        expr(&program.derived[1]),
        scalar_semantics(pinned(20, integer(2)))
    );
}

/// Only an unvalidated artifact can repeat a name; the first rule with it is
/// the one pinned, as a linear search found it.
#[test]
fn with_a_repeated_rule_name_the_first_rule_is_pinned() {
    let mut program = ProgramSpec {
        derived: vec![scalar("other", 0), scalar("a", 1), scalar("a", 2)],
        ..ProgramSpec::default()
    };
    apply_pins(&mut program, &[pin("a", 10)]).expect("the rule pins");
    assert_eq!(expr(&program.derived[0]), scalar_semantics(integer(0)));
    assert_eq!(
        expr(&program.derived[1]),
        scalar_semantics(pinned(10, integer(1)))
    );
    assert_eq!(expr(&program.derived[2]), scalar_semantics(integer(2)));
}

#[test]
fn the_first_failing_pin_in_request_order_is_reported() {
    let program = ProgramSpec {
        derived: vec![
            scalar("a", 1),
            rule(
                "eligible",
                DerivedSemanticsSpec::Judgment {
                    expr: JudgmentExprSpec::Derived {
                        name: "a".to_string(),
                    },
                },
                Vec::new(),
            ),
        ],
        ..ProgramSpec::default()
    };
    let first_error = |pins: &[RulePin]| {
        let mut program = program.clone();
        apply_pins(&mut program, pins).map_err(|error| format!("{error:?}"))
    };
    assert_eq!(
        first_error(&[pin("a", 1), pin("eligible", 1), pin(MISSING, 1)]),
        Err(r#"JudgmentRuleNotPinnable { rule: "eligible" }"#.to_string())
    );
    assert_eq!(
        first_error(&[pin(MISSING, 1), pin("eligible", 1)]),
        Err(r#"UnknownPinnedRule { rule: "missing" }"#.to_string())
    );
    assert_eq!(first_error(&[]), Ok(()));
}

/// A refused pin leaves the rules before it unwrapped: every check runs
/// before the first rewrite.
#[test]
fn a_refused_pin_leaves_the_pins_before_it_unapplied() {
    let program = ProgramSpec {
        derived: vec![
            scalar("a", 1),
            rule(
                "eligible",
                DerivedSemanticsSpec::Judgment {
                    expr: JudgmentExprSpec::Derived {
                        name: "a".to_string(),
                    },
                },
                Vec::new(),
            ),
        ],
        ..ProgramSpec::default()
    };
    let before = serde_json::to_value(&program).unwrap();
    for refused in [pin("eligible", 1), pin(MISSING, 1)] {
        let mut pinned = program.clone();
        apply_pins(&mut pinned, &[pin("a", 9), refused]).unwrap_err();
        assert_eq!(serde_json::to_value(&pinned).unwrap(), before);
    }
}

/// Pinned rules are checked in program order, depth first, as the depth
/// check of the wrapped program walked them, whatever the request order.
#[test]
fn the_first_rule_in_program_order_reports() {
    use crate::spec::{MAX_EXPRESSION_BYTES, MAX_EXPRESSION_DEPTH};
    let deep = || DerivedSemanticsSpec::Scalar {
        expr: (1..MAX_EXPRESSION_DEPTH).fold(integer(0), |expr, _| ScalarExprSpec::Ceil {
            value: Box::new(expr),
        }),
    };
    let large = |rule: &str| RulePin {
        rule: rule.to_string(),
        value: ScalarValueSpec::Text {
            value: "x".repeat(MAX_EXPRESSION_BYTES as usize + 1),
        },
    };
    let refusal = |program: &ProgramSpec, pins: &[RulePin]| {
        let mut pinned = program.clone();
        let error = apply_pins(&mut pinned, pins).unwrap_err().to_string();
        assert_eq!(
            serde_json::to_value(&pinned).unwrap(),
            serde_json::to_value(program).unwrap()
        );
        error
    };

    let both_deep = ProgramSpec {
        derived: vec![rule("a", deep(), Vec::new()), rule("b", deep(), Vec::new())],
        ..ProgramSpec::default()
    };
    let error = refusal(&both_deep, &[pin("b", 1), pin("a", 1)]);
    assert!(
        error.contains("derived rule `a`") && error.contains("levels deep"),
        "{error}"
    );

    let shallow = ProgramSpec {
        derived: vec![scalar("a", 1), scalar("b", 2)],
        ..ProgramSpec::default()
    };
    let error = refusal(&shallow, &[large("b"), large("a")]);
    assert!(
        error.contains("derived rule `a`") && error.contains("payload bytes"),
        "{error}"
    );

    // A later rule too deep to wrap reports before an earlier one too large.
    let b_deep = ProgramSpec {
        derived: vec![scalar("a", 1), rule("b", deep(), Vec::new())],
        ..ProgramSpec::default()
    };
    let error = refusal(&b_deep, &[large("a"), pin("b", 1)]);
    assert!(
        error.contains("derived rule `b`") && error.contains("levels deep"),
        "{error}"
    );
}

/// Superseded decimals are checked without a copy, and only the reported one
/// becomes an error, quoted as a bounded prefix. It is the one converting
/// every pin reported: the first rule in program order, its latest pin.
#[test]
fn an_invalid_decimal_reports_once_and_bounded() {
    use crate::spec::{MAX_EXPRESSION_BYTES, SpecError};
    let decimal = |rule: &str, value: String| RulePin {
        rule: rule.to_string(),
        value: ScalarValueSpec::Decimal { value },
    };
    let program = ProgramSpec {
        derived: vec![scalar("a", 1), scalar("b", 2)],
        ..ProgramSpec::default()
    };
    let before = serde_json::to_value(&program).unwrap();
    let literal = |pins: &[RulePin]| {
        let mut pinned = program.clone();
        let error = apply_pins(&mut pinned, pins).unwrap_err();
        assert_eq!(serde_json::to_value(&pinned).unwrap(), before);
        match error {
            ApiError::Spec(SpecError::InvalidDecimal { literal }) => literal,
            other => panic!("expected an invalid decimal, got {other:?}"),
        }
    };

    let huge = MAX_EXPRESSION_BYTES as usize + 1;
    let shown = literal(&[decimal("b", "x".repeat(huge)), pin("b", 7)]);
    assert!(shown.len() < 200, "{} bytes", shown.len());
    assert!(shown.ends_with(&format!("({huge} bytes)")), "{shown}");

    let shown = literal(&[
        decimal("a", "bad a1".into()),
        decimal("a", "bad a2".into()),
        decimal("b", "bad b".into()),
        pin("a", 7),
    ]);
    assert_eq!(shown, "bad a2");
}

/// The audit's shape (2026-09-26, `apply-pins-linear-find`), scaled up: pins
/// on every rule, then one unknown pin, which errors only after every other
/// pin has been looked up. The audit measured 2.2 s for 20,000 pins through
/// the release CLI with a linear search per pin, which grows as pins * rules.
/// With that search in the first timed call below, a debug build passed this
/// test at 20,000 rules in 3.15 s, inside the bound; at 80,000 that call
/// alone took 103.5 s, while one pass takes under 0.1 s. The bound leaves
/// room for a loaded CI runner.
#[test]
fn eighty_thousand_pins_apply_in_linear_time() {
    const RULES: usize = 80_000;
    const BOUND: Duration = Duration::from_secs(5);
    let names = (0..RULES)
        .map(|index| format!("rule_{index:06}"))
        .collect::<Vec<_>>();
    let program = ProgramSpec {
        derived: names.iter().map(|name| scalar(name, 0)).collect(),
        ..ProgramSpec::default()
    };
    // Pinned in reverse, so a linear search walks most of the program each
    // time.
    let mut pins = names
        .iter()
        .rev()
        .map(|name| pin(name, 1))
        .collect::<Vec<_>>();

    let mut all_pinned = program.clone();
    let started = Instant::now();
    apply_pins(&mut all_pinned, &pins).expect("every rule pins");
    let elapsed = started.elapsed();
    eprintln!("{RULES} pins: {elapsed:?}");
    assert!(elapsed < BOUND, "{RULES} pins took {elapsed:?}");
    assert!(
        all_pinned
            .derived
            .iter()
            .all(|rule| expr(rule) == scalar_semantics(pinned(1, integer(0))))
    );

    pins.push(pin(MISSING, 1));
    let mut refused = program;
    let started = Instant::now();
    let error = apply_pins(&mut refused, &pins).expect_err("the last pin names no rule");
    let elapsed = started.elapsed();
    eprintln!("{RULES} pins and a miss: {elapsed:?}");
    assert!(elapsed < BOUND, "{RULES} pins and a miss took {elapsed:?}");
    assert!(matches!(error, ApiError::UnknownPinnedRule { rule } if rule == MISSING));
}

/// A pin adds exactly `spec::PIN_NODES` nodes to a rule's runtime expression,
/// which the formula size bound leaves room for (`spec::MAX_FORMULA_SIZE`).
#[test]
fn a_pin_adds_pin_nodes_to_a_rule() {
    use crate::spec::{MAX_EXPRESSION_SIZE, MAX_FORMULA_SIZE, PIN_NODES};
    assert_eq!(MAX_FORMULA_SIZE + PIN_NODES, MAX_EXPRESSION_SIZE);
    let originals = [
        integer(1),
        ScalarExprSpec::Add {
            items: vec![integer(1), integer(2), integer(3)],
        },
    ];
    for original in originals {
        let mut program = ProgramSpec {
            derived: vec![rule(
                "a",
                DerivedSemanticsSpec::Scalar {
                    expr: original.clone(),
                },
                Vec::new(),
            )],
            ..ProgramSpec::default()
        };
        apply_pins(&mut program, &[pin("a", 7)]).expect("the rule pins");
        let DerivedSemanticsSpec::Scalar { expr } = &program.derived[0].semantics else {
            panic!("a scalar rule stays scalar");
        };
        assert_eq!(
            expr.runtime_size().nodes,
            original.runtime_size().nodes + PIN_NODES
        );
    }
}

#[test]
fn oversized_decimal_pin_leaves_all_three_versions_unchanged() {
    let base = DerivedSemanticsSpec::Scalar { expr: integer(0) };
    let mut program = ProgramSpec {
        derived: vec![scalar("a", 1), rule("b", base.clone(), vec![base; 3])],
        ..ProgramSpec::default()
    };
    let before = serde_json::to_value(&program).unwrap();
    let large = RulePin {
        rule: "b".into(),
        value: ScalarValueSpec::Decimal {
            value: "x".repeat(crate::spec::MAX_EXPRESSION_BYTES as usize + 1),
        },
    };
    let error = apply_pins(&mut program, &[pin("a", 3), large]).unwrap_err();
    assert!(matches!(
        error,
        ApiError::Spec(crate::spec::SpecError::ExpressionPayloadTooLarge {
            measured: 6_400_001,
            ..
        })
    ));
    assert_eq!(serde_json::to_value(&program).unwrap(), before);
}

proptest! {
    #![proptest_config(Config { cases: 8, failure_persistence: None, ..Config::default() })]

    #[test]
    fn invalid_decimals_refuse_the_whole_rewrite(versions in 0usize..9, digits in 1usize..32) {
        let base = DerivedSemanticsSpec::Scalar { expr: integer(0) };
        let mut program = ProgramSpec {
            derived: vec![scalar("a", 1), rule("b", base.clone(), vec![base; versions])],
            ..ProgramSpec::default()
        };
        let before = serde_json::to_value(&program).unwrap();
        let bad = RulePin {
            rule: "b".into(),
            value: ScalarValueSpec::Decimal { value: format!("x{}", "0".repeat(digits)) },
        };
        let expected = bad.value.check_literal().unwrap_err().to_string();
        let pins = [pin("a", 3), bad, pin("b", 7)];
        for end in [2, 3] {
            let error = apply_pins(&mut program, &pins[..end]).unwrap_err();
            prop_assert_eq!(&error.to_string(), &expected);
            prop_assert_eq!(&serde_json::to_value(&program).unwrap(), &before);
        }
    }

    #[test]
    fn pin_depth_includes_the_wrapper(value in any::<i64>(), versions in 1usize..5) {
        use crate::spec::{MAX_EXPRESSION_DEPTH, SpecError};

        for depth in [130, 131] {
            for dated in [false, true] {
                let expr = (1..depth).fold(integer(value), |expr, _| ScalarExprSpec::Ceil {
                    value: Box::new(expr),
                });
                let shallow = DerivedSemanticsSpec::Scalar { expr: integer(0) };
                let mut base = DerivedSemanticsSpec::Scalar { expr };
                let mut dates = vec![shallow; versions];
                if dated {
                    std::mem::swap(&mut base, &mut dates[versions - 1]);
                }
                let mut program = ProgramSpec {
                    derived: vec![scalar("a", 1), rule("b", base, dates)],
                    ..ProgramSpec::default()
                };
                program.check_expressions().unwrap();
                let before = serde_json::to_vec(&program).unwrap();
                let result = apply_pins(&mut program, &[pin("a", 3), pin("b", 7)]);
                if depth == MAX_EXPRESSION_DEPTH {
                    assert!(matches!(result, Err(ApiError::Spec(SpecError::ExpressionTooDeep {
                        max: MAX_EXPRESSION_DEPTH, ..
                    }))));
                    prop_assert_eq!(serde_json::to_vec(&program).unwrap(), before);
                } else {
                    result.unwrap();
                    program.check_expressions().unwrap();
                    let b = &program.derived[1];
                    let pinned = if dated { &b.versions[versions - 1].semantics } else { &b.semantics };
                    let DerivedSemanticsSpec::Scalar { expr } = pinned else { unreachable!() };
                    prop_assert!(expr.deeper_than(MAX_EXPRESSION_DEPTH - 1));
                }
            }
        }
    }

    #[test]
    fn refused_text_pin_leaves_every_version_unchanged(versions in 3usize..9, excess in 1usize..32) {
        let empty = DerivedSemanticsSpec::Scalar { expr: integer(0) };
        let mut dated = vec![empty.clone(); versions];
        dated[versions - 1] = DerivedSemanticsSpec::Scalar {
            expr: ScalarExprSpec::Input { name: "x".repeat(excess) },
        };
        let mut program = ProgramSpec {
            derived: vec![scalar("a", 1), rule("b", empty, dated)],
            ..ProgramSpec::default()
        };
        let before = serde_json::to_value(&program).unwrap();
        let large = RulePin {
            rule: "b".to_string(),
            value: ScalarValueSpec::Text {
                value: "é".repeat(crate::spec::MAX_EXPRESSION_BYTES as usize / 2),
            },
        };
        let pins = [pin("a", 3), large];
        let result = apply_pins(&mut program, &pins);
        prop_assert!(serde_json::to_value(&program).unwrap() == before);
        let error = result.unwrap_err().to_string();
        prop_assert!(error.contains("derived rule `b`") && error.contains("payload bytes"));

        // The same text pin costs nothing if a later pin supersedes it.
        let [_, large] = pins;
        apply_pins(&mut program, &[large, pin("b", 7)]).unwrap();
        program.check_expressions().unwrap();
    }
}
