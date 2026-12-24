//! `kind: interval_table` for all tables and inputs, against a plain linear
//! scan and a slice-by-slice sum written here.
//!
//! `evaluate` also checks, for every value asked, that explain, fast and
//! dense decimal give the same text and dense `f64` the same number.
//! `evaluate_exact` leaves out the last.

#[path = "support/interval_table.rs"]
mod support;

use std::cmp::Ordering;
use std::collections::HashMap;

use axiom_rules_engine::compile::CompiledProgramArtifact;
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseOutputValue,
};
use axiom_rules_engine::interval_table::IntervalTableOverride;
use proptest::prelude::*;
use rust_decimal::Decimal;
use support::{compile, evaluate, evaluate_exact, refusal, rule, year};

#[derive(Clone, Debug, PartialEq)]
struct Row {
    key: i64,
    lower: Option<Decimal>,
    upper: Option<Decimal>,
    lower_inclusive: bool,
    upper_inclusive: bool,
    rate: Decimal,
    start: Decimal,
    finish: Decimal,
    count: i64,
}

impl Row {
    /// Independent of the engine: is `x` in this row?
    fn covers(&self, x: Decimal) -> bool {
        let above = match self.lower {
            None => true,
            Some(lower) if self.lower_inclusive => x >= lower,
            Some(lower) => x > lower,
        };
        let below = match self.upper {
            None => true,
            Some(upper) if self.upper_inclusive => x <= upper,
            Some(upper) => x < upper,
        };
        above && below
    }
}

#[derive(Clone, Debug)]
struct Table {
    /// Ascending.
    rows: Vec<Row>,
    /// The order the module lists them in.
    order: Vec<usize>,
    lower_default: bool,
    upper_default: bool,
    /// Write each row's inclusivity even when it is the default.
    explicit: bool,
    integer: bool,
    allow_gaps: bool,
    /// Only the operations that suit every table.
    plain: bool,
}

impl Table {
    fn row(&self, x: Decimal) -> Option<&Row> {
        let mut covering = self.rows.iter().filter(|row| row.covers(x));
        let row = covering.next();
        assert!(covering.next().is_none(), "two rows cover {x}");
        row
    }

    fn yaml(&self) -> String {
        let bound = |bound: Option<Decimal>| bound.map_or("null".to_string(), |b| b.to_string());
        let rows: String = self
            .order
            .iter()
            .map(|&index| {
                let row = &self.rows[index];
                let mut line = format!(
                    "          - key: {}\n            lower: {}\n            upper: {}\n",
                    row.key,
                    bound(row.lower),
                    bound(row.upper)
                );
                if self.explicit || row.lower_inclusive != self.lower_default {
                    line += &format!("            lower_inclusive: {}\n", row.lower_inclusive);
                }
                if self.explicit || row.upper_inclusive != self.upper_default {
                    line += &format!("            upper_inclusive: {}\n", row.upper_inclusive);
                }
                line + &format!(
                    "            values: {{ rate: {}, start: {}, finish: {}, count: {}, label: 'row {}', flag: {}, day: '20{:02}-01-01' }}\n",
                    row.rate, row.start, row.finish, row.count, row.count, row.count % 2 == 0, row.count
                )
            })
            .collect();
        format!(
            "  - name: bands\n    kind: interval_table\n    input: x\n    boundary_dtype: {}\n    allow_gaps: {}\n    rows: {{ lower_inclusive: {}, upper_inclusive: {} }}\n    columns:\n      rate: {{ dtype: Rate }}\n      start: {{ dtype: Rate }}\n      finish: {{ dtype: Rate }}\n      count: {{ dtype: Integer }}\n      label: {{ dtype: Text }}\n      flag: {{ dtype: Bool }}\n      day: {{ dtype: Date }}\n    versions:\n      - effective_from: 2020-01-01\n        values:\n{rows}",
            if self.integer { "Integer" } else { "Decimal" },
            self.allow_gaps,
            self.lower_default,
            self.upper_default,
        )
    }

    fn open_below(&self) -> bool {
        self.rows[0].lower.is_none()
    }

    fn open_above(&self) -> bool {
        self.rows[self.rows.len() - 1].upper.is_none()
    }

    /// Whether each row starts where the one below it ends, and one of the two
    /// holds that bound.
    fn touching(&self) -> bool {
        self.rows.windows(2).all(|pair| {
            pair[0].upper == pair[1].lower && (pair[0].upper_inclusive || pair[1].lower_inclusive)
        })
    }

    /// The operations every row of this table allows, by output name.
    fn operations(&self) -> Vec<(&'static str, &'static str, &'static str)> {
        let mut operations = vec![
            ("band", "Integer", "bands.band(x)"),
            ("rate", "Rate", r#"bands.value(x, "rate")"#),
            ("count", "Integer", r#"bands.value(x, "count")"#),
            ("label", "Text", r#"bands.value(x, "label")"#),
            ("flag", "Bool", r#"bands.value(x, "flag")"#),
        ];
        if self.plain {
            return operations;
        }
        let boundary = if self.integer { "Integer" } else { "Decimal" };
        if !self.open_below() {
            operations.push(("lower", boundary, "bands.lower(x)"));
            if self.touching() {
                operations.push(("tax", "Money", r#"bands.marginal(x, "rate")"#));
            }
        }
        if !self.open_above() {
            operations.push(("upper", boundary, "bands.upper(x)"));
        }
        if !self.open_below() && !self.open_above() {
            operations.push((
                "between",
                "Rate",
                r#"bands.interpolate(x, "start", "finish")"#,
            ));
        }
        operations
    }

    fn module(&self) -> String {
        let rules: String = self
            .operations()
            .iter()
            .map(|(name, dtype, formula)| rule(name, dtype, formula))
            .collect();
        format!("format: rulespec/v1\nrules:\n{}{rules}", self.yaml())
    }

    /// What `operation` gives at `x`, computed here.
    fn expected(&self, operation: &str, x: Decimal) -> String {
        let row = self.row(x).expect("x is covered");
        let decimal = |value: Decimal| format!("decimal {}", value.normalize());
        let bound = |bound: Option<Decimal>| {
            let bound = bound.expect("the operation needs this bound");
            if self.integer {
                format!("integer {bound}")
            } else {
                decimal(bound)
            }
        };
        match operation {
            "band" => format!("integer {}", row.key),
            "rate" => decimal(row.rate),
            "count" => format!("integer {}", row.count),
            "label" => format!("text row {}", row.count),
            "flag" => format!("bool {}", row.count % 2 == 0),
            "lower" => bound(row.lower),
            "upper" => bound(row.upper),
            "tax" => decimal(self.slices(x)),
            "between" => {
                let (lower, upper) = (row.lower.unwrap(), row.upper.unwrap());
                let value = if x == lower {
                    row.start
                } else if x == upper {
                    row.finish
                } else {
                    row.start + (row.finish - row.start) * (x - lower) / (upper - lower)
                };
                decimal(value)
            }
            other => panic!("no such operation {other}"),
        }
    }

    /// The tax on `x`, one slice of it at a time.
    fn slices(&self, x: Decimal) -> Decimal {
        self.rows
            .iter()
            .map(|row| {
                let lower = row.lower.expect("a marginal schedule has a floor");
                let top = row.upper.map_or(x, |upper| upper.min(x));
                (top - lower).max(Decimal::ZERO) * row.rate
            })
            .sum()
    }

    /// Every bound, the values just beside it, and one far out each way.
    fn probes(&self) -> Vec<Decimal> {
        let near = [Decimal::new(1, 6), Decimal::new(1, 2), Decimal::ONE];
        let mut probes = vec![Decimal::from(-1_000_000), Decimal::from(1_000_000)];
        for bound in self
            .rows
            .iter()
            .flat_map(|row| [row.lower, row.upper])
            .flatten()
        {
            probes.push(bound);
            for step in near {
                probes.extend([bound - step, bound + step]);
            }
        }
        for row in &self.rows {
            if let (Some(lower), Some(upper)) = (row.lower, row.upper) {
                probes.push((lower + upper) / Decimal::TWO);
            }
        }
        probes.sort();
        probes.dedup();
        probes
    }
}

/// Which side of a cut takes the value at the cut.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Owner {
    Below,
    Above,
    /// A row of its own, with that one value.
    Itself,
}

fn tables(lowest_rate: i64) -> impl Strategy<Value = Table> {
    (
        prop::collection::btree_set(-300_i64..300, 2..6),
        any::<bool>(),
        (any::<bool>(), any::<bool>()),
        (any::<bool>(), any::<bool>(), any::<bool>()),
    )
        .prop_flat_map(move |(cuts, integer, open, written)| {
            let cuts: Vec<i64> = cuts.into_iter().collect();
            let owners = prop::collection::vec(
                prop_oneof![
                    4 => Just(Owner::Below),
                    4 => Just(Owner::Above),
                    1 => Just(Owner::Itself),
                ],
                cuts.len(),
            );
            // At most one row between cuts, one beyond each end, and one on
            // each cut.
            let most = 2 * cuts.len() + 1;
            let cells = prop::collection::vec(
                (lowest_rate..60, -50_i64..50, -50_i64..50, 10_i64..40),
                most,
            );
            let keys = Just((-3..most as i64 - 3).collect::<Vec<_>>()).prop_shuffle();
            (Just((cuts, integer, open, written)), owners, cells, keys)
        })
        .prop_map(|((cuts, integer, open, written), owners, cells, keys)| {
            let scale = if integer { 0 } else { 2 };
            let bound = |index: usize| Decimal::new(cuts[index], scale);
            let last = cuts.len() - 1;
            let mut spans = Vec::new();
            if open.0 {
                spans.push((None, Some(bound(0)), false, owners[0] == Owner::Below));
            }
            for index in 0..cuts.len() {
                if owners[index] == Owner::Itself {
                    spans.push((Some(bound(index)), Some(bound(index)), true, true));
                }
                if index < last {
                    spans.push((
                        Some(bound(index)),
                        Some(bound(index + 1)),
                        owners[index] == Owner::Above,
                        owners[index + 1] == Owner::Below,
                    ));
                }
            }
            if open.1 {
                spans.push((Some(bound(last)), None, owners[last] == Owner::Above, false));
            }
            // Two whole numbers side by side leave nothing strictly between.
            if integer {
                spans.retain(|(lower, upper, from, to)| match (lower, upper) {
                    (Some(lower), Some(upper)) => *from || *to || *upper - *lower > Decimal::ONE,
                    _ => true,
                });
            }
            let rows: Vec<Row> = spans
                .into_iter()
                .zip(cells)
                .zip(&keys)
                .map(|((span, cell), key)| Row {
                    key: *key,
                    lower: span.0,
                    upper: span.1,
                    lower_inclusive: span.2,
                    upper_inclusive: span.3,
                    rate: Decimal::new(cell.0, 2),
                    start: Decimal::new(cell.1, 1),
                    finish: Decimal::new(cell.2, 1),
                    count: cell.3,
                })
                .collect();
            // The keys are a shuffle, so ranking them shuffles the rows too.
            let mut order: Vec<usize> = (0..rows.len()).collect();
            order.sort_by_key(|&index| rows[index].key);
            Table {
                rows,
                order,
                lower_default: written.0,
                upper_default: written.1,
                explicit: written.2,
                integer,
                allow_gaps: false,
                plain: false,
            }
        })
        .prop_filter("a table has a row", |table| !table.rows.is_empty())
}

/// Check every operation at every value asked: the answer is the row a scan
/// finds, or the error that names the table and the value.
fn check(table: &Table, artifact: &CompiledProgramArtifact, xs: &[Decimal]) {
    let names: Vec<&str> = table.operations().iter().map(|(name, ..)| *name).collect();
    let (covered, uncovered): (Vec<_>, Vec<_>) =
        xs.iter().copied().partition(|x| table.row(*x).is_some());
    let answers = evaluate(artifact, &year(2026), &names, &covered).expect("covered values answer");
    for (name, answers) in names.iter().zip(&answers) {
        for (x, answer) in covered.iter().zip(answers) {
            assert_eq!(answer, &table.expected(name, *x), "{name} at {x}");
        }
    }
    let bands: Vec<i64> = covered.iter().map(|x| table.row(*x).unwrap().key).collect();
    assert_eq!(float_bands(artifact, &covered), bands, "floats {covered:?}");
    // Each uncovered value under one operation, a different one each time.
    for (x, name) in uncovered.into_iter().zip(names.iter().cycle()) {
        let error = evaluate(artifact, &year(2026), &[name], &[x])
            .expect_err("an uncovered value is an error");
        assert_eq!(
            error,
            format!(
                "interval table `bands` has no row that covers {} in its version effective from 2020-01-01",
                x.normalize()
            )
        );
    }
}

/// Three fixed tables for formulas that nest reads: `steps` has a floor and a
/// gap, `wide` covers everything, `whole` holds whole numbers. Every number
/// is a small multiple of a quarter, so `f64` arithmetic is exact and can
/// never pick another row than decimal arithmetic does.
const NESTED_TABLES: &str = "format: rulespec/v1
rules:
  - name: steps
    kind: interval_table
    input: x
    boundary_dtype: Decimal
    columns: { rate: { dtype: Rate }, count: { dtype: Integer } }
    versions:
      - effective_from: 2020-01-01
        values:
          - { key: 7, lower: -2, upper: 1.5, values: { rate: 0.25, count: 3 } }
          - { key: 2, lower: 1.5, upper: 4, values: { rate: -0.5, count: -1 } }
          - { key: 3, lower: 4, upper: null, values: { rate: 1.75, count: 2 } }
  - name: wide
    kind: interval_table
    input: x
    boundary_dtype: Decimal
    allow_gaps: true
    rows: { lower_inclusive: false, upper_inclusive: true }
    columns: { rate: { dtype: Rate } }
    versions:
      - effective_from: 2020-01-01
        values:
          - { key: 1, lower: null, upper: 0, values: { rate: 0 } }
          - { key: 2, lower: 0, upper: 3, values: { rate: 1.25 } }
          - { key: 3, lower: 3.25, upper: null, values: { rate: 2 } }
  - name: whole
    kind: interval_table
    input: x
    boundary_dtype: Integer
    rows: { lower_inclusive: true, upper_inclusive: true }
    columns: { start: { dtype: Integer }, finish: { dtype: Decimal } }
    versions:
      - effective_from: 2020-01-01
        values:
          - { key: 1, lower: -8, upper: -1, values: { start: 4, finish: -3 } }
          - { key: 2, lower: 0, upper: 8, values: { start: 1, finish: 9 } }
";

/// A formula over `input` that reads those tables inside every scalar
/// construct and each other.
fn nested_formula(input: &'static str) -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        3 => Just(input.to_string()),
        1 => (0..6_i64).prop_map(|value| value.to_string()),
        1 => (0..24_i64).prop_map(|quarters| Decimal::new(quarters * 25, 2).to_string()),
    ];
    leaf.prop_recursive(4, 32, 4, |inner| {
        let one = inner.clone();
        let two = (inner.clone(), inner.clone());
        let four = (inner.clone(), inner.clone(), inner.clone(), inner);
        prop_oneof![
            6 => (one, prop::sample::select(vec![
                "steps.band(@)", "steps.lower(@)", r#"steps.value(@, "rate")"#,
                r#"steps.value(@, "count")"#, r#"steps.marginal(@, "rate")"#,
                r#"steps.marginal(@, "count")"#,
                "wide.band(@)", r#"wide.value(@, "rate")"#,
                "whole.band(@)", "whole.upper(@)", r#"whole.value(@, "start")"#,
                r#"whole.interpolate(@, "start", "finish")"#, "floor(@)",
            ])).prop_map(|(value, call)| call.replace('@', &value)),
            3 => (two, prop::sample::select(vec!["(@ + #)", "(@ - #)", "(@ * #)", "max(@, #)", "min(@, #)"]))
                .prop_map(|((left, right), form)| form.replace('@', &left).replace('#', &right)),
            2 => (four, prop::sample::select(vec![">", "<=", "=="])).prop_map(
                |((left, right, then, other), op)| format!("(if {left} {op} {right}: {then} else: {other})")
            ),
        ]
    })
}

/// The row each float meets, for floats read from the same text the bounds
/// were written in. Bounds at two decimal places must not shift by a rounding.
fn float_bands(artifact: &CompiledProgramArtifact, xs: &[Decimal]) -> Vec<i64> {
    let floats = xs.iter().map(|x| x.to_string().parse().unwrap()).collect();
    let batch = DenseBatchSpec {
        row_count: xs.len(),
        inputs: HashMap::from([("x".to_string(), DenseColumn::Float(floats))]),
        relations: HashMap::new(),
    };
    let result = DenseCompiledProgram::from_artifact(artifact, Some("Person"))
        .expect("the program compiles for dense")
        .execute_f64(
            &year(2026).to_model().unwrap(),
            batch,
            &["band".to_string()],
        )
        .expect("covered values answer");
    match &result.outputs["band"] {
        DenseOutputValue::Scalar(DenseColumn::Integer(bands)) => bands.clone(),
        other => panic!("expected integers, got {other:?}"),
    }
}

fn replace_with(table: &Table) -> IntervalTableOverride {
    let versions = compile(&table.module()).program.interval_tables[0]
        .versions
        .clone();
    IntervalTableOverride::ReplaceTable {
        table: "bands".to_string(),
        versions,
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn every_operation_reads_the_one_row_a_scan_finds(table in tables(-20)) {
        check(&table, &compile(&table.module()), &table.probes());
    }

    /// `evaluate` compares the evaluators: values with their types, and which
    /// error is reported when one row or several fail.
    #[test]
    fn a_read_nested_anywhere_agrees_across_evaluators(
        formula in nested_formula("x"),
        quarters in prop::collection::vec(-20_i64..60, 1..5),
    ) {
        // `reads_x` keeps `x` an input of the program when the formula drops it.
        let module = format!(
            "{NESTED_TABLES}{}{}",
            rule("reads_x", "Decimal", "x"),
            // The sum is a decimal. Without it a branch that is an integer
            // keeps its type in explain and fast and takes the column's in
            // dense, as an integer parameter's does.
            rule("out", "Decimal", &format!("({formula}) + 0.25"))
        );
        let artifact = compile(&module);
        let xs: Vec<Decimal> = quarters.iter().map(|quarters| Decimal::new(quarters * 25, 2)).collect();
        for x in &xs {
            let _ = evaluate(&artifact, &year(2026), &["out"], &[*x]);
        }
        let _ = evaluate(&artifact, &year(2026), &["out"], &xs);
    }

    /// The same where every value looked up can be a fraction, in the
    /// evaluators that keep it exact.
    #[test]
    fn a_nested_read_of_a_fraction_agrees_across_the_exact_evaluators(
        formula in nested_formula("(x / 7)"),
        quarters in prop::collection::vec(-140_i64..420, 1..5),
    ) {
        let module = format!(
            "{NESTED_TABLES}{}{}",
            rule("reads_x", "Decimal", "x"),
            rule("out", "Decimal", &format!("({formula}) + 0.25"))
        );
        let artifact = compile(&module);
        let xs: Vec<Decimal> = quarters.iter().map(|quarters| Decimal::new(quarters * 25, 2)).collect();
        for x in &xs {
            let _ = evaluate_exact(&artifact, &year(2026), &["out"], &[*x]);
        }
        let _ = evaluate_exact(&artifact, &year(2026), &["out"], &xs);
    }

    /// The bound is the decimal `x / divisor` is written as, or one unit of
    /// its last digit to either side. The whole numbers behind the two say
    /// which of them is larger.
    #[test]
    fn a_quotient_is_in_the_row_of_its_exact_value(
        x in 1_i64..2_000,
        divisor in 1_i64..2_000,
        step in -1_i64..=1,
        below_owns in any::<bool>(),
    ) {
        let written = Decimal::from(x) / Decimal::from(divisor);
        let bound = written + Decimal::new(step, written.scale());
        let module = format!(
            "format: rulespec/v1\nrules:\n  - name: bands\n    kind: interval_table\n    input: x\n    boundary_dtype: Decimal\n    versions:\n      - effective_from: 2020-01-01\n        values:\n          - {{ key: 1, lower: null, upper: '{bound}', upper_inclusive: {below_owns} }}\n          - {{ key: 2, lower: '{bound}', lower_inclusive: {}, upper: null }}\n{}",
            !below_owns,
            rule("band", "Integer", &format!("bands.band(x / {divisor})")),
        );
        let value = i128::from(x) * 10_i128.pow(bound.scale());
        let below = match value.cmp(&(bound.mantissa() * i128::from(divisor))) {
            Ordering::Less => true,
            Ordering::Equal => below_owns,
            Ordering::Greater => false,
        };
        prop_assert_eq!(
            evaluate_exact(&compile(&module), &year(2026), &["band"], &[Decimal::from(x)]),
            Ok(vec![vec![format!("integer {}", if below { 1 } else { 2 })]])
        );
    }

    #[test]
    fn a_declared_gap_is_an_error_and_an_undeclared_one_does_not_compile(
        table in tables(0),
        pick in any::<prop::sample::Index>(),
    ) {
        let mut table = table;
        prop_assume!(table.rows.len() > 2);
        // Drop a row that has a neighbour on each side.
        let removed = 1 + pick.index(table.rows.len() - 2);
        table.rows.remove(removed);
        table.order = (0..table.rows.len()).collect();
        let error = refusal(&table.module());
        let neighbours = format!(
            "[interval_table_gap] interval table `bands`, version effective from 2020-01-01, rows {} and {}:",
            table.rows[removed - 1].key, table.rows[removed].key
        );
        prop_assert!(error.contains(&neighbours), "{error}");

        table.allow_gaps = true;
        check(&table, &compile(&table.module()), &table.probes());
    }

    #[test]
    fn a_marginal_schedule_is_continuous_and_never_falls(table in tables(0)) {
        prop_assume!(!table.open_below() && table.touching());
        let artifact = compile(&table.module());
        let highest = table.rows.iter().map(|row| row.rate).max().unwrap();
        let xs: Vec<Decimal> = table.probes().into_iter().filter(|x| table.row(*x).is_some()).collect();
        let answers = evaluate(&artifact, &year(2026), &["tax"], &xs).expect("covered values answer");
        let tax: Vec<Decimal> = answers[0]
            .iter()
            .map(|answer| answer.strip_prefix("decimal ").unwrap().parse().unwrap())
            .collect();
        for (pair, tax) in xs.windows(2).zip(tax.windows(2)) {
            let rise = tax[1] - tax[0];
            prop_assert!(rise >= Decimal::ZERO, "falls between {} and {}", pair[0], pair[1]);
            prop_assert!(rise <= highest * (pair[1] - pair[0]), "jumps between {} and {}", pair[0], pair[1]);
        }
    }

    #[test]
    fn splitting_a_row_with_the_same_values_changes_no_answer(
        table in tables(-20),
        pick in any::<prop::sample::Index>(),
        below_owns in any::<bool>(),
    ) {
        let wide: Vec<usize> = (0..table.rows.len())
            .filter(|&index| match (table.rows[index].lower, table.rows[index].upper) {
                // Each part keeps a whole number strictly inside it.
                (Some(lower), Some(upper)) => upper - lower > Decimal::from(4),
                _ => true,
            })
            .collect();
        prop_assume!(!wide.is_empty());
        let index = wide[pick.index(wide.len())];
        let row = table.rows[index].clone();
        let middle = match (row.lower, row.upper) {
            (Some(lower), Some(upper)) => ((lower + upper) / Decimal::TWO).floor(),
            (Some(lower), None) => lower + Decimal::TEN,
            (None, Some(upper)) => upper - Decimal::TEN,
            (None, None) => unreachable!("a table has two cuts"),
        };
        let mut split = table.clone();
        split.rows[index].upper = Some(middle);
        split.rows[index].upper_inclusive = below_owns;
        split.rows.insert(index + 1, Row {
            key: 1_000,
            lower: Some(middle),
            lower_inclusive: !below_owns,
            ..row
        });
        split.order = (0..split.rows.len()).rev().collect();

        let mut names = vec!["rate", "count", "label", "flag"];
        if !table.open_below() && table.touching() {
            names.push("tax");
        }
        let xs: Vec<Decimal> = split.probes().into_iter().filter(|x| table.row(*x).is_some()).collect();
        prop_assert_eq!(
            evaluate(&compile(&table.module()), &year(2026), &names, &xs),
            evaluate(&compile(&split.module()), &year(2026), &names, &xs)
        );
    }

    #[test]
    fn replacing_a_table_gives_the_program_that_declares_the_replacement(
        table in tables(0),
        other in tables(0),
    ) {
        let json = |artifact: &CompiledProgramArtifact| serde_json::to_value(&artifact.program).unwrap();
        // Itself: nothing changes.
        let artifact = compile(&table.module());
        let same = artifact.clone().with_interval_table_overrides(&[replace_with(&table)]).unwrap();
        prop_assert_eq!(json(&same), json(&artifact));

        // Another table, read by the same formulas. The table keeps its own
        // defaults, so the replacement writes each row's inclusivity out.
        let (mut table, mut other) = (table, other);
        table.plain = true;
        other.plain = true;
        other.explicit = true;
        other.lower_default = table.lower_default;
        other.upper_default = table.upper_default;
        if table.integer && !other.integer {
            for row in &mut other.rows {
                for bound in [&mut row.lower, &mut row.upper] {
                    *bound = bound.map(|bound| (bound * Decimal::ONE_HUNDRED).trunc());
                }
            }
        }
        other.integer = table.integer;
        // Bounds that suit one boundary type can leave a gap in the other.
        prop_assume!(CompiledProgramArtifact::from_rulespec_str(&other.module()).is_ok());
        let reformed = compile(&table.module())
            .with_interval_table_overrides(&[replace_with(&other)])
            .unwrap();
        prop_assert_eq!(json(&reformed), json(&compile(&other.module())));
        check(&other, &reformed, &other.probes());
    }
}
