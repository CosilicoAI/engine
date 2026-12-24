//! `kind: interval_table`: what is refused and in what words, the
//! operations on fixed schedules, versions, overrides, the trace and the
//! artifact. The numbers are made up, except one published tax schedule.

#[path = "support/interval_table.rs"]
mod support;

use std::collections::HashMap;

use axiom_rules_engine::api::{
    CompiledExecutionRequest, ExecutionMode, execute_compiled_request, execute_request,
};
use axiom_rules_engine::compile::{ARTIFACT_FORMAT_VERSION, CompileError, CompiledProgramArtifact};
use axiom_rules_engine::dense::{
    CalculationLifetimePlan, DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseOutputValue,
    DenseRelationBatchSpec, DenseRelationKey,
};
use axiom_rules_engine::engine::Engine;
use axiom_rules_engine::interface::{InterfaceEntity, InterfaceInput, InterfaceRelation};
use axiom_rules_engine::interval_table::{
    IntervalTableOverride, apply_overrides, overrides_from_json,
};
use axiom_rules_engine::rulespec::CanonicalRuleSpecRoots;
use axiom_rules_engine::spec::ProgramSpec;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use support::{compile, date, decimal, evaluate, evaluate_exact, refusal, request, rule, year};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A table `bands` of rates, its rows given as inline mappings.
fn bands(rows: &[&str]) -> String {
    table("bands", "Decimal", "", rows)
}

fn table(name: &str, boundary: &str, extra: &str, rows: &[&str]) -> String {
    let rows: String = rows
        .iter()
        .map(|row| format!("          - {{ {row} }}\n"))
        .collect();
    format!(
        "  - name: {name}\n    kind: interval_table\n    input: x\n    boundary_dtype: {boundary}\n{extra}    columns:\n      rate: {{ dtype: Rate }}\n    versions:\n      - effective_from: 2020-01-01\n        values:\n{rows}"
    )
}

fn module(rules: &[String]) -> String {
    format!("format: rulespec/v1\nrules:\n{}", rules.concat())
}

const FOUR: [&str; 4] = [
    "key: 1, lower: 0, upper: 10, values: { rate: 0.1 }",
    "key: 2, lower: 10, upper: 20, values: { rate: 0.2 }",
    "key: 3, lower: 20, upper: 40, values: { rate: 0.3 }",
    "key: 4, lower: 40, upper: null, values: { rate: 0.4 }",
];

fn values(artifact: &CompiledProgramArtifact, output: &str, xs: &[&str]) -> Vec<String> {
    let xs: Vec<Decimal> = xs.iter().map(|x| decimal(x)).collect();
    evaluate(artifact, &year(2026), &[output], &xs).expect("every value is covered")[0]
        .iter()
        .map(|value| value.split_once(' ').expect("a typed value").1.to_string())
        .collect()
}

fn error(artifact: &CompiledProgramArtifact, output: &str, x: &str) -> String {
    evaluate(artifact, &year(2026), &[output], &[decimal(x)]).expect_err("the value is refused")
}

/// Assert a refusal's code and the table, version and rows it names.
fn assert_refused(module: &str, code: &str, place: &str) {
    let message = refusal(module);
    let expected = format!("[{code}] interval table `bands`{place}: ");
    assert!(
        message.contains(&expected),
        "expected `{expected}` in\n{message}"
    );
}

const VERSION: &str = ", version effective from 2020-01-01";

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

#[test]
fn each_way_rows_can_be_wrong_has_its_own_code_and_names_the_rows() {
    let row = |text: &str| text.to_string();
    let cases: Vec<(&str, &str, Vec<String>)> = vec![
        (
            "interval_table_duplicate_key",
            ", row 1",
            vec![
                row("key: 1, lower: 0, upper: 10, values: { rate: 0.1 }"),
                row("key: 1, lower: 10, upper: 20, values: { rate: 0.2 }"),
            ],
        ),
        (
            "interval_table_overlapping_rows",
            ", rows 1 and 2",
            vec![
                row("key: 2, lower: 9, upper: 20, values: { rate: 0.2 }"),
                row("key: 1, lower: 0, upper: 10, values: { rate: 0.1 }"),
            ],
        ),
        // An open end runs into every row above it.
        (
            "interval_table_overlapping_rows",
            ", rows 1 and 2",
            vec![
                row("key: 1, lower: 0, upper: null, values: { rate: 0.1 }"),
                row("key: 2, lower: 10, upper: 20, values: { rate: 0.2 }"),
            ],
        ),
        // One row inside another.
        (
            "interval_table_overlapping_rows",
            ", rows 1 and 2",
            vec![
                row("key: 1, lower: 0, upper: 100, values: { rate: 0.1 }"),
                row("key: 2, lower: 10, upper: 20, values: { rate: 0.2 }"),
            ],
        ),
        (
            "interval_table_shared_endpoint",
            ", rows 1 and 2",
            vec![
                row("key: 1, lower: 0, upper: 10, upper_inclusive: true, values: { rate: 0.1 }"),
                row("key: 2, lower: 10, upper: 20, values: { rate: 0.2 }"),
            ],
        ),
        (
            "interval_table_gap",
            ", rows 1 and 2",
            vec![
                row("key: 1, lower: 0, upper: 10, values: { rate: 0.1 }"),
                row("key: 2, lower: 11, upper: 20, values: { rate: 0.2 }"),
            ],
        ),
        // A gap of one value, at the bound neither row includes.
        (
            "interval_table_gap",
            ", rows 1 and 2",
            vec![
                row("key: 1, lower: 0, upper: 10, values: { rate: 0.1 }"),
                row("key: 2, lower: 10, lower_inclusive: false, upper: 20, values: { rate: 0.2 }"),
            ],
        ),
        (
            "interval_table_inverted_bounds",
            ", row 1",
            vec![row("key: 1, lower: 10, upper: 0, values: { rate: 0.1 }")],
        ),
        (
            "interval_table_empty_row",
            ", row 1",
            vec![row("key: 1, lower: 10, upper: 10, values: { rate: 0.1 }")],
        ),
        (
            "interval_table_open_ends",
            ", rows 1 and 2",
            vec![
                row("key: 1, lower: null, upper: 10, values: { rate: 0.1 }"),
                row("key: 2, lower: null, upper: 20, values: { rate: 0.2 }"),
            ],
        ),
        (
            "interval_table_open_ends",
            ", rows 1 and 2",
            vec![
                row("key: 1, lower: 0, upper: null, values: { rate: 0.1 }"),
                row("key: 2, lower: 10, upper: null, values: { rate: 0.2 }"),
            ],
        ),
        (
            "interval_table_missing_column",
            ", row 1",
            vec![row("key: 1, lower: 0, upper: 10, values: {}")],
        ),
        (
            "interval_table_extra_column",
            ", row 1",
            vec![row(
                "key: 1, lower: 0, upper: 10, values: { rate: 0.1, amount: 5 }",
            )],
        ),
        (
            "interval_table_value_type",
            ", row 1",
            vec![row("key: 1, lower: 0, upper: 10, values: { rate: high }")],
        ),
        (
            "interval_table_value_type",
            ", row 1",
            vec![row("key: 1, lower: 0, upper: 10, values: { rate: null }")],
        ),
        (
            "interval_table_bound_type",
            ", row 1",
            vec![row("key: 1, lower: low, upper: 10, values: { rate: 0.1 }")],
        ),
        ("interval_table_no_rows", "", vec![]),
        // Closed from day one, and a bound left out is not an open end.
        (
            "interval_table_unknown_key",
            ", row 1",
            vec![row(
                "key: 1, lower: 0, upper: 10, includes_upper: true, values: { rate: 0.1 }",
            )],
        ),
        (
            "interval_table_missing_key",
            ", row 1",
            vec![row("key: 1, lower: 0, values: { rate: 0.1 }")],
        ),
    ];
    for (code, place, rows) in cases {
        let mut table = bands(&rows.iter().map(String::as_str).collect::<Vec<_>>());
        if rows.is_empty() {
            table = table.replace("values:\n", "values: []\n");
        }
        assert_refused(&module(&[table]), code, &format!("{VERSION}{place}"));
    }
}

#[test]
fn a_bad_declaration_is_refused_without_any_rows_help() {
    let good = module(&[bands(&FOUR)]);
    compile(&good);
    let case = |from: &str, to: &str, code: &str, place: &str| {
        assert!(good.contains(from), "`{from}` is in the module");
        assert_refused(&good.replacen(from, to, 1), code, place);
    };
    let no_version = "    versions: []\n";
    let versions = &good[good.find("    versions:").expect("versions")..];
    case(versions, no_version, "interval_table_no_versions", "");
    case("    input: x\n", "", "interval_table_missing_key", "");
    case(
        "    input: x\n",
        "    input: [x]\n",
        "interval_table_shape",
        "",
    );
    case(
        "boundary_dtype: Decimal",
        "boundary_dtype: Text",
        "interval_table_boundary_dtype",
        "",
    );
    case(
        "{ dtype: Rate }",
        "{ dtype: Judgment }",
        "interval_table_column_dtype",
        "",
    );
    case(
        "{ dtype: Rate }",
        "{ dtype: Rates }",
        "interval_table_column_dtype",
        "",
    );
    case(
        "{ dtype: Rate }",
        "{ dtype: Rate, units: USD }",
        "interval_table_unknown_key",
        "",
    );
    // Keys other kinds take, which would do nothing here.
    for key in [
        "dtype: Rate",
        "formula: '1'",
        "indexed_by: x",
        "unit: USD",
        "columsn: {}",
    ] {
        case(
            "    input: x\n",
            &format!("    input: x\n    {key}\n"),
            "interval_table_unknown_key",
            "",
        );
    }
    case(
        "      - effective_from: 2020-01-01\n",
        "      - effective_from: 2020-01-01\n        formula: '1'\n",
        "interval_table_unknown_key",
        VERSION,
    );
    let rows = "    input: x\n    rows: { upper_inclusve: true }\n";
    case("    input: x\n", rows, "interval_table_unknown_key", "");
}

#[test]
fn an_integer_table_measures_whole_numbers() {
    let integer = |rows: &[&str]| {
        module(&[
            table("bands", "Integer", "", rows),
            rule("band", "Integer", "bands.band(x)"),
        ])
    };
    // 1-10 and 11-20 leave no whole number between them.
    let closed = "lower_inclusive: true, upper_inclusive: true, values: { rate: 0.1 }";
    let ages = integer(&[
        &format!("key: 1, lower: 1, upper: 10, {closed}"),
        &format!("key: 2, lower: 11, upper: 20, {closed}"),
    ]);
    let artifact = compile(&ages);
    assert_eq!(
        values(&artifact, "band", &["1", "10", "11", "20"]),
        ["1", "1", "2", "2"]
    );
    assert!(error(&artifact, "band", "10.5").contains("no row that covers 10.5"));
    assert_refused(
        &integer(&[
            &format!("key: 1, lower: 1, upper: 10, {closed}"),
            &format!("key: 2, lower: 12, upper: 20, {closed}"),
        ]),
        "interval_table_gap",
        &format!("{VERSION}, rows 1 and 2"),
    );
    // No whole number lies strictly between 3 and 4.
    assert_refused(
        &integer(&["key: 1, lower: 3, upper: 4, lower_inclusive: false, values: { rate: 0.1 }"]),
        "interval_table_empty_row",
        &format!("{VERSION}, row 1"),
    );
    assert_refused(
        &integer(&["key: 1, lower: 1.5, upper: 4, values: { rate: 0.1 }"]),
        "interval_table_bound_type",
        &format!("{VERSION}, row 1"),
    );
}

/// Without `kind: interval_table` a list under `values` has no meaning, and a
/// rule whose `kind` is absent or misspelt is told that it has none.
#[test]
fn a_list_of_rows_without_the_kind_is_refused() {
    let table = bands(&FOUR);
    assert!(table.contains("    kind: interval_table\n"), "{table}");
    for (kind, start) in [
        ("", "rule `bands` has no `kind` but a list under `values`"),
        (
            "    kindd: interval_table\n",
            "rule `bands` has no `kind` but a list under `values`",
        ),
        (
            "    kind: parameter\n",
            "rule `bands` has a list under `values`",
        ),
    ] {
        let message = refusal(&module(
            &[table.replace("    kind: interval_table\n", kind)],
        ));
        assert!(message.contains(start), "{message}");
    }
}

/// A date cell keeps to the dates a version can have, however the table
/// arrives. A year of more than four digits is written with a sign, which the
/// Python client, for one, does not read.
#[test]
fn a_date_cell_has_a_year_of_four_digits() {
    let due = |date: &str| {
        format!(
            "format: rulespec/v1\nrules:\n  - name: bands\n    kind: interval_table\n    input: x\n    boundary_dtype: Decimal\n    columns: {{ due: {{ dtype: Date }} }}\n    versions:\n      - effective_from: 2020-01-01\n        values:\n          - {{ key: 1, lower: 0, upper: 10, values: {{ due: '{date}' }} }}\n"
        )
    };
    compile(&due("0000-01-01"));
    compile(&due("9999-12-31"));
    let good = compile(&due("2026-04-15"));
    let written = serde_json::to_string(&good).unwrap();
    for date in ["-0001-12-31", "+10000-01-01"] {
        let refused = |message: String| {
            let expected = format!(
                "[interval_table_value_type] interval table `bands`{VERSION}, row 1: column `due` holds {date}, outside the dates a cell can take (0000-01-01 to 9999-12-31)"
            );
            assert!(message.contains(&expected), "{message}");
        };
        refused(refusal(&due(date)));
        refused(
            CompiledProgramArtifact::from_json_str(&written.replace("2026-04-15", date))
                .expect_err("the loader refuses it")
                .to_string(),
        );
        let change = format!(
            r#"[{{"kind": "set_value", "table": "bands", "key": 1, "column": "due", "value": {{"kind": "date", "value": "{date}"}}}}]"#
        );
        refused(
            good.clone()
                .with_interval_table_overrides(&reform(&change))
                .expect_err("an override cannot bring it in")
                .to_string(),
        );
    }
}

#[test]
fn a_gap_the_law_leaves_is_declared_and_reading_it_is_an_error() {
    let rows = [
        "key: 1, lower: 0, upper: 10, values: { rate: 0.1 }",
        "key: 2, lower: 15, upper: 20, values: { rate: 0.2 }",
    ];
    let artifact = compile(&module(&[
        table("bands", "Decimal", "    allow_gaps: true\n", &rows),
        rule("rate", "Rate", r#"bands.value(x, "rate")"#),
    ]));
    assert_eq!(values(&artifact, "rate", &["9.99", "15"]), ["0.1", "0.2"]);
    for x in ["-0.01", "10", "12.5", "20"] {
        assert_eq!(
            error(&artifact, "rate", x),
            format!(
                "interval table `bands` has no row that covers {x} in its version effective from 2020-01-01"
            )
        );
    }
}

#[test]
fn a_formula_that_cannot_read_a_table_does_not_compile() {
    let refused = |formula: &str, code: &str, place: &str| {
        let text = "  - name: labels\n    kind: interval_table\n    input: x\n    boundary_dtype: Decimal\n    columns: { name: { dtype: Text } }\n    versions:\n      - effective_from: 2020-01-01\n        values:\n          - { key: 1, lower: 0, upper: 9, values: { name: low } }\n";
        let module = module(&[bands(&FOUR), text.to_string(), rule("out", "Rate", formula)]);
        let message = refusal(&module);
        let expected = format!("[{code}] interval table {place}");
        assert!(
            message.contains(&expected),
            "{formula}: expected `{expected}` in\n{message}"
        );
        assert!(
            message.contains("`out`"),
            "{formula}: names the rule\n{message}"
        );
    };
    refused(
        "absent.band(x)",
        "interval_table_unknown_table",
        "`absent`: ",
    );
    refused(
        r#"bands.value(x, "rates")"#,
        "interval_table_unknown_column",
        "`bands`: ",
    );
    refused(
        r#"labels.marginal(x, "name")"#,
        "interval_table_column_not_numeric",
        "`labels`: ",
    );
    let open = format!("`bands`{VERSION}, row 4: ");
    refused(
        r#"bands.interpolate(x, "rate", "rate")"#,
        "interval_table_open_row_read",
        &open,
    );
    refused("bands.upper(x)", "interval_table_open_row_read", &open);
    // The table's name is not a value: it would be an undeclared input.
    refused("bands", "interval_table_name_read", "`bands`: ");
    refused("bands * x", "interval_table_name_read", "`bands`: ");
    // An index reads a parameter.
    let indexed = refusal(&module(&[bands(&FOUR), rule("out", "Rate", "bands[x]")]));
    assert!(
        indexed.contains("`bands` is not a parameter table"),
        "{indexed}"
    );
}

#[test]
fn a_call_with_the_wrong_shape_is_a_formula_error() {
    for (formula, needle) in [
        ("bands.bnad(x)", "bnad"),
        ("bands.band()", "band"),
        ("bands.band(x, x)", "band"),
        ("bands.value(x)", "value"),
        ("bands.value(x, rate)", "value"),
        (r#"bands.interpolate(x, "rate")"#, "interpolate"),
        ("bands.band(x).rate", ""),
        ("if bands.band(x): 1 else: 0", "is not a judgment"),
    ] {
        let message = refusal(&module(&[bands(&FOUR), rule("out", "Rate", formula)]));
        assert!(message.contains(needle), "{formula}: {message}");
    }
}

#[test]
fn a_table_shares_its_name_with_nothing() {
    let parameter = "  - name: bands\n    kind: parameter\n    dtype: Rate\n    versions:\n      - effective_from: 2020-01-01\n        formula: '0.5'\n";
    for other in [
        parameter.to_string(),
        rule("bands", "Rate", "x"),
        bands(&FOUR),
    ] {
        let message = refusal(&module(&[bands(&FOUR), other]));
        assert!(message.contains("bands"), "{message}");
    }
}

/// The names formulas reserve are refused for a table as for a parameter.
#[test]
fn a_table_cannot_take_a_name_formulas_reserve() {
    for name in ["period_start", "anchor", "match"] {
        let message = refusal(&module(&[bands(&FOUR).replace("bands", name)]));
        assert!(
            message.contains("reserved_declaration_name"),
            "{name}: {message}"
        );
    }
    let message = refusal(&module(&[
        bands(&FOUR).replace("name: bands", "name: my bands")
    ]));
    assert!(message.contains("identifier"), "{message}");
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

#[test]
fn interpolation_gives_a_rows_own_ends_and_its_line_between() {
    // ACA-shaped: each row starts where the one below finishes, and the
    // middle row owns both of its ends.
    let rows = [
        "key: 1, lower: 100, upper: 150, values: { start: 0.02, finish: 0.04 }",
        "key: 2, lower: 150, upper: 200, upper_inclusive: true, values: { start: 0.04, finish: 0.065 }",
        "key: 3, lower: 200, lower_inclusive: false, upper: 300, upper_inclusive: true, values: { start: 0.07, finish: 0.07 }",
    ];
    let table = table("bands", "Decimal", "", &rows).replace(
        "      rate: { dtype: Rate }\n",
        "      start: { dtype: Rate }\n      finish: { dtype: Rate }\n",
    );
    let artifact = compile(&module(&[
        table,
        rule(
            "share",
            "Rate",
            r#"bands.interpolate(x, "start", "finish")"#,
        ),
    ]));
    assert_eq!(
        values(
            &artifact,
            "share",
            &["100", "125", "150", "175", "200", "200.01", "300"]
        ),
        ["0.02", "0.03", "0.04", "0.0525", "0.065", "0.07", "0.07"]
    );
}

/// The 2025 federal income tax schedule for an unmarried individual (Rev.
/// Proc. 2024-40) prints the tax at the foot of each bracket. Those printed
/// amounts, not the rates, are the check.
#[test]
fn marginal_gives_a_published_schedules_own_base_amounts() {
    let printed = [
        ("0", "0", "0.10"),
        ("11925", "1192.50", "0.12"),
        ("48475", "5578.50", "0.22"),
        ("103350", "17651", "0.24"),
        ("197300", "40199", "0.32"),
        ("250525", "57231", "0.35"),
        ("626350", "188769.75", "0.37"),
    ];
    let rows: Vec<String> = printed
        .iter()
        .enumerate()
        .map(|(index, (over, _, rate))| {
            let not_over = printed.get(index + 1).map_or("null", |next| next.0);
            format!("key: {index}, lower: {over}, upper: {not_over}, values: {{ rate: {rate} }}")
        })
        .collect();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    // "Over $11,925 but not over $48,475", with zero in the first bracket.
    let extra = "    rows: { lower_inclusive: false, upper_inclusive: true }\n";
    let table = table("bands", "Money", extra, &rows)
        .replace("key: 0, ", "key: 0, lower_inclusive: true, ");
    let artifact = compile(&module(&[
        table,
        rule("tax", "Money", r#"bands.marginal(x, "rate")"#),
    ]));
    for (over, base, rate) in printed {
        let above = decimal(over) + Decimal::ONE_THOUSAND;
        assert_eq!(
            values(&artifact, "tax", &[over, &above.to_string()]),
            [
                decimal(base).normalize().to_string(),
                (decimal(base) + Decimal::ONE_THOUSAND * decimal(rate))
                    .normalize()
                    .to_string()
            ],
            "the bracket over {over}"
        );
    }
}

#[test]
fn marginal_needs_a_floor_and_rows_that_touch() {
    let tax = rule("tax", "Money", r#"bands.marginal(x, "rate")"#);
    let open_below = ["key: 1, lower: null, upper: 10, values: { rate: 0.1 }"];
    assert_refused(
        &module(&[bands(&open_below), tax.clone()]),
        "interval_table_open_row_read",
        &format!("{VERSION}, row 1"),
    );
    let apart = [
        "key: 1, lower: 0, upper: 10, values: { rate: 0.1 }",
        "key: 2, lower: 15, upper: 20, values: { rate: 0.2 }",
    ];
    assert_refused(
        &module(&[
            table("bands", "Decimal", "    allow_gaps: true\n", &apart),
            tax.clone(),
        ]),
        "interval_table_marginal_gap",
        &format!("{VERSION}, rows 1 and 2"),
    );
    // Rows that meet at 10 but both leave it out: what is above 10 has a
    // rate, and 10 itself has none.
    let missed = [
        "key: 1, lower: 0, upper: 10, values: { rate: 0.1 }",
        "key: 2, lower: 10, lower_inclusive: false, upper: 20, upper_inclusive: true, values: { rate: 0.2 }",
    ];
    let missed = table("bands", "Decimal", "    allow_gaps: true\n", &missed);
    assert_refused(
        &module(&[missed.clone(), tax.clone()]),
        "interval_table_marginal_gap",
        &format!("{VERSION}, rows 1 and 2"),
    );
    // Its other operations still work.
    compile(&module(&[
        missed,
        rule("rate", "Rate", r#"bands.value(x, "rate")"#),
    ]));
    // Whole-number rows 1-10 and 11-20 hold every whole number, but nothing
    // says what the unit between 10 and 11 is taxed at.
    let closed = "upper_inclusive: true, values: { rate: 0.1 }";
    let whole = [
        format!("key: 1, lower: 1, upper: 10, {closed}"),
        format!("key: 2, lower: 11, upper: 20, {closed}"),
    ];
    assert_refused(
        &module(&[table("bands", "Integer", "", &[&whole[0], &whole[1]]), tax]),
        "interval_table_marginal_gap",
        &format!("{VERSION}, rows 1 and 2"),
    );
}

#[test]
fn an_operation_works_anywhere_a_value_does() {
    let artifact = compile(&module(&[
        bands(&FOUR),
        rule("net", "Money", "x - 5"),
        rule("rate", "Rate", r#"bands.value(net, "rate")"#),
        rule(
            "nested",
            "Rate",
            r#"bands.value(bands.lower(x) + 10, "rate")"#,
        ),
        rule(
            "tax",
            "Money",
            r#"max(0, bands.marginal(max(0, x), "rate") - 1)"#,
        ),
        rule("top", "Bool", r#"if bands.band(x) == 4: true else: false"#),
    ]));
    assert_eq!(
        values(&artifact, "rate", &["5", "14.99", "15", "45"]),
        ["0.1", "0.1", "0.2", "0.4"]
    );
    assert_eq!(
        values(&artifact, "nested", &["0", "10", "20", "39"]),
        ["0.2", "0.3", "0.3", "0.3"]
    );
    assert_eq!(
        values(&artifact, "tax", &["-3", "10", "20", "50"]),
        ["0", "0", "2", "12"]
    );
    assert_eq!(
        values(&artifact, "top", &["39.99", "40"]),
        ["false", "true"]
    );
}

/// A Bool, Text or Date cell keeps its type in every evaluator, and a Bool
/// one is a judgment where a formula wants one.
#[test]
fn a_cell_keeps_its_columns_type() {
    let table = "  - name: bands\n    kind: interval_table\n    input: x\n    boundary_dtype: Decimal\n    columns:\n      exempt: { dtype: Bool }\n      label: { dtype: Text }\n      count: { dtype: Integer }\n      due: { dtype: Date }\n      amount: { dtype: Money }\n    versions:\n      - effective_from: 2020-01-01\n        values:\n          - { key: 1, lower: 0, upper: 10, values: { exempt: true, label: '1', count: 3, due: 2026-04-15, amount: 5 } }\n          - { key: 2, lower: 10, upper: 20, values: { exempt: false, label: high, count: 4, due: 2026-06-15, amount: '7.50' } }\n".to_string();
    let artifact = compile(&module(&[
        table,
        rule("exempt", "Bool", r#"bands.value(x, "exempt")"#),
        rule("label", "Text", r#"bands.value(x, "label")"#),
        rule("count", "Integer", r#"bands.value(x, "count")"#),
        rule("due", "Date", r#"bands.value(x, "due")"#),
        rule("amount", "Money", r#"bands.value(x, "amount")"#),
        rule(
            "owes",
            "Judgment",
            r#"bands.value(x, "exempt") == false and bands.value(x, "label") == "high""#,
        ),
        rule("tax", "Money", "if owes: 1 else: 0"),
    ]));
    let read = |output: &str| {
        evaluate(
            &artifact,
            &year(2026),
            &[output],
            &[decimal("5"), decimal("15")],
        )
        .expect("both values are covered")
        .remove(0)
    };
    assert_eq!(read("exempt"), ["bool true", "bool false"]);
    assert_eq!(read("label"), ["text 1", "text high"]);
    assert_eq!(read("count"), ["integer 3", "integer 4"]);
    assert_eq!(read("due"), ["date 2026-04-15", "date 2026-06-15"]);
    assert_eq!(read("amount"), ["decimal 5", "decimal 7.5"]);
    assert_eq!(read("tax"), ["decimal 0", "decimal 1"]);
}

/// A read in a branch no row takes is not a read.
#[test]
fn only_the_rows_that_reach_a_read_can_fail_it() {
    let artifact = compile(&module(&[
        bands(&FOUR),
        rule(
            "rate",
            "Rate",
            r#"if x < 0: 0 else: bands.value(x, "rate")"#,
        ),
    ]));
    assert_eq!(
        values(&artifact, "rate", &["-5", "5", "-1", "45"]),
        ["0", "0.1", "0", "0.4"]
    );
}

/// Only the `f64` mode has values that are not numbers. One is in no row,
/// not even a row open at both ends.
#[test]
fn a_float_that_is_not_a_number_is_in_no_row() {
    let artifact = compile(&module(&[
        bands(&["key: 1, lower: null, upper: null, values: { rate: 0.1 }"]),
        rule("band", "Integer", "bands.band(x)"),
    ]));
    let dense = DenseCompiledProgram::from_artifact(&artifact, Some("Person")).expect("dense");
    let run = |x: f64| {
        let batch = DenseBatchSpec {
            row_count: 1,
            inputs: HashMap::from([("x".to_string(), DenseColumn::Float(vec![x]))]),
            relations: HashMap::new(),
        };
        dense
            .execute_f64(
                &year(2026).to_model().unwrap(),
                batch,
                &["band".to_string()],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    assert_eq!(run(-1e300), Ok(()));
    assert_eq!(run(f64::INFINITY), Ok(()));
    let error = run(f64::NAN).expect_err("NaN is in no row");
    assert!(error.contains("no row that covers NaN"), "{error}");
}

/// 2^53 and the whole number after it are one `f64`. That mode would read
/// 2^53 in row 3, which starts one above it, so it does not read the version
/// at all, whatever the value is.
#[test]
fn a_version_whose_bounds_merge_as_floats_is_not_read_as_floats() {
    let rows = [
        "key: 1, lower: 0, upper: 9007199254740992, values: { rate: 0.1 }",
        "key: 2, lower: 9007199254740992, upper: 9007199254740993, values: { rate: 0.2 }",
        "key: 3, lower: 9007199254740993, upper: null, values: { rate: 0.3 }",
    ];
    let later = "      - effective_from: 2027-01-01\n        values:\n          - { key: 9, lower: 0, upper: null, values: { rate: 0.5 } }\n";
    let artifact = compile(&module(&[
        bands(&rows) + later,
        rule("rate", "Rate", r#"bands.value(x, "rate")"#),
        rule("double", "Money", "x * 2"),
    ]));
    let dense = DenseCompiledProgram::from_artifact(&artifact, Some("Person")).expect("dense");
    let batch = |x: &str| DenseBatchSpec {
        row_count: 1,
        inputs: HashMap::from([("x".to_string(), DenseColumn::Decimal(vec![decimal(x)]))]),
        relations: HashMap::new(),
    };
    let names = |output: &str| vec![output.to_string()];
    let period = |of: i32| year(of).to_model().expect("a period");

    // Decimals tell the two apart, in every evaluator that has them.
    for (x, rate) in [
        ("9007199254740991", "0.1"),
        ("9007199254740992", "0.2"),
        ("9007199254740993", "0.3"),
    ] {
        let exact = dense
            .execute(&period(2026), batch(x), &names("rate"))
            .expect("the decimal mode answers");
        match &exact.outputs["rate"] {
            DenseOutputValue::Scalar(DenseColumn::Decimal(rates)) => {
                assert_eq!(rates, &[decimal(rate)], "x = {x}");
            }
            other => panic!("expected decimals, got {other:?}"),
        }
        let explained = execute_request(request(
            &artifact.program,
            ExecutionMode::Explain,
            &year(2026),
            &["rate"],
            &[decimal(x)],
        ))
        .expect("explain answers");
        let explained = serde_json::to_value(&explained.results[0].outputs["rate"]).unwrap();
        assert_eq!(explained["value"]["value"], json!(rate), "x = {x}");
    }

    for x in ["5", "9007199254740992", "9007199254740993"] {
        let error = dense
            .execute_f64(&period(2026), batch(x), &names("rate"))
            .map(|_| ())
            .expect_err("the version is refused")
            .to_string();
        assert!(
            error.contains(
                "interval table `bands` cannot be read as f64 in its version effective from 2020-01-01: its bounds 9007199254740992 and 9007199254740993 are different numbers"
            ),
            "{error}"
        );
    }
    // Nothing else in the program is: neither another version of the table
    // nor a rule that does not read it.
    for (of, output) in [(2027, "rate"), (2026, "double")] {
        dense
            .execute_f64(&period(of), batch("5"), &names(output))
            .unwrap_or_else(|error| panic!("{output} in {of}: {error}"));
    }
}

#[test]
fn an_overflowing_schedule_fails_only_where_it_overflows() {
    // Quoted: YAML reads no bare integer this large, here or for a parameter.
    let huge = "7000000000000000000000000000";
    let rows = [
        "key: 1, lower: 0, upper: 1000, values: { rate: 0.1 }".to_string(),
        format!("key: 2, lower: 1000, upper: '{huge}', values: {{ rate: 1000 }}"),
        format!("key: 3, lower: '{huge}', upper: null, values: {{ rate: 1 }}"),
    ];
    let artifact = compile(&module(&[
        bands(&[&rows[0], &rows[1], &rows[2]]),
        rule("tax", "Money", r#"bands.marginal(x, "rate")"#),
    ]));
    assert_eq!(values(&artifact, "tax", &["1000", "1001"]), ["100", "1100"]);
    let run = |mode| {
        let program = &artifact.program;
        execute_request(request(
            program,
            mode,
            &year(2026),
            &["tax"],
            &[decimal(huge)],
        ))
        .expect_err("the base above row 2 does not fit a decimal")
        .to_string()
    };
    assert_eq!(run(ExecutionMode::Explain), run(ExecutionMode::Fast));
}

// ---------------------------------------------------------------------------
// Exact fractions
// ---------------------------------------------------------------------------

/// The 28 digits a third is written with, a little below it.
const THIRD: &str = "0.3333333333333333333333333333";

/// Row 1 up to those digits, them included, and row 2 above them.
fn split_at_a_third() -> String {
    let rows = [
        format!(
            "key: 1, lower: 0, upper: '{THIRD}', upper_inclusive: true, values: {{ rate: 0.1 }}"
        ),
        format!(
            "key: 2, lower: '{THIRD}', lower_inclusive: false, upper: 1, values: {{ rate: 0.2 }}"
        ),
    ];
    bands(&[&rows[0], &rows[1]])
}

/// A third is above the bound, though it is written with the same digits. The
/// second value asked is three times the bound, so its third is the bound.
/// `f64` cannot tell the two apart.
#[test]
fn the_exact_value_picks_the_row_and_not_its_digits() {
    let artifact = compile(&module(&[
        split_at_a_third(),
        rule("share", "Rate", "x / 3"),
        rule("band", "Integer", "bands.band(share)"),
        rule("rate", "Rate", r#"bands.value(x / 3, "rate")"#),
        rule("tax", "Rate", r#"bands.marginal(share, "rate")"#),
    ]));
    let xs = ["1", "0.9999999999999999999999999999"].map(decimal);
    let read = |output: &str| {
        evaluate_exact(&artifact, &year(2026), &[output], &xs)
            .expect("both values are covered")
            .remove(0)
    };
    let digits = format!("decimal {THIRD}");
    assert_eq!(read("share"), [digits.as_str(), digits.as_str()]);
    assert_eq!(read("band"), ["integer 2", "integer 1"]);
    assert_eq!(read("rate"), ["decimal 0.2", "decimal 0.1"]);
    // Above the bound, but by less than 28 digits can show.
    let tax = "decimal 0.0333333333333333333333333333";
    assert_eq!(read("tax"), [tax, tax]);
}

/// `interpolate` divides, and `marginal` can be given a fraction. Both hand on
/// the exact value, so three thirds of an answer are the whole of it.
#[test]
fn an_operation_hands_on_an_exact_fraction() {
    let rows = [
        "key: 1, lower: 0, upper: 1, values: { rate: 0.1, start: 0, finish: 0 }",
        "key: 2, lower: 1, upper: 4, upper_inclusive: true, values: { rate: 0.2, start: 0, finish: 1 }",
    ];
    let table = bands(&rows).replace(
        "      rate: { dtype: Rate }\n",
        "      rate: { dtype: Rate }\n      start: { dtype: Rate }\n      finish: { dtype: Rate }\n",
    );
    let artifact = compile(&module(&[
        table,
        rule(
            "share",
            "Rate",
            r#"bands.interpolate(x, "start", "finish")"#,
        ),
        rule("whole", "Rate", "share * 3"),
        rule(
            "nested",
            "Rate",
            r#"bands.interpolate(1 + share, "start", "finish") * 9"#,
        ),
        rule("tax", "Money", r#"bands.marginal(x / 3, "rate") * 3"#),
    ]));
    assert_eq!(values(&artifact, "share", &["2", "4"]), [THIRD, "1"]);
    // The 28 digits would give 0.9999999999999999999999999999.
    assert_eq!(values(&artifact, "whole", &["2", "4"]), ["1", "3"]);
    assert_eq!(values(&artifact, "nested", &["2"]), ["1"]);
    // 0.1 + (4 / 3 - 1) * 0.2, three times.
    assert_eq!(values(&artifact, "tax", &["2", "4"]), ["0.2", "0.5"]);
}

/// A fraction's digits can be those of a bound that a row includes, so the
/// error says that the value is a fraction. The `f64` mode has no fractions,
/// and its nearest number is in the row.
#[test]
fn an_uncovered_fraction_is_named_as_one() {
    let row = format!(
        "key: 1, lower: 0, upper: '{THIRD}', upper_inclusive: true, values: {{ rate: 0.1 }}"
    );
    let artifact = compile(&module(&[
        bands(&[row.as_str()]),
        rule("rate", "Rate", r#"bands.value(x / 3, "rate")"#),
        rule("plain", "Rate", r#"bands.value(x, "rate")"#),
    ]));
    let no_row = |value: &str| {
        format!(
            "interval table `bands` has no row that covers {value} in its version effective from 2020-01-01"
        )
    };
    assert_eq!(values(&artifact, "plain", &[THIRD]), ["0.1"]);
    assert_eq!(
        evaluate_exact(&artifact, &year(2026), &["rate"], &[Decimal::ONE]),
        Err(no_row(&format!("a fraction written as {THIRD}")))
    );
    assert_eq!(error(&artifact, "rate", "3"), no_row("1"));
}

/// Two reads are one read when they looked up one exact value.
#[test]
fn the_trace_tells_two_values_with_the_same_digits_apart() {
    let formula = format!("bands.band(x / 3) + bands.band(x * 2 / 6) + bands.band({THIRD})");
    let artifact = compile(&module(&[
        split_at_a_third(),
        rule("bands_read", "Integer", &formula),
    ]));
    let response = execute_request(request(
        &artifact.program,
        ExecutionMode::Explain,
        &year(2026),
        &["bands_read"],
        &[Decimal::ONE],
    ))
    .expect("answers");
    let trace = serde_json::to_value(&response.results[0].trace).unwrap();
    let reads = trace["bands_read"]["interval_table_reads"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|read| (read["input"].clone(), read["key"].clone()))
        .collect::<Vec<_>>();
    assert_eq!(reads, [(json!(THIRD), json!(2)), (json!(THIRD), json!(1))]);
}

// ---------------------------------------------------------------------------
// Versions
// ---------------------------------------------------------------------------

/// The table with a second version from 2027 and a rate on every row of it.
fn versioned() -> String {
    bands(&FOUR)
        + "      - effective_from: 2027-01-01\n        effective_to: 2027-12-31\n        values:\n          - { key: 9, lower: 0, upper: null, values: { rate: 0.5 } }\n"
}

#[test]
fn the_date_picks_the_whole_table_and_then_the_value_picks_the_row() {
    let artifact = compile(&module(&[
        versioned(),
        rule("rate", "Rate", r#"bands.value(x, "rate")"#),
        rule("band", "Integer", "bands.band(x)"),
    ]));
    let at = |period: i32| {
        evaluate(
            &artifact,
            &year(period),
            &["rate", "band"],
            &[decimal("15")],
        )
        .map(|values| (values[0][0].clone(), values[1][0].clone()))
    };
    let answer =
        |rate: &str, band: &str| Ok((format!("decimal {rate}"), format!("integer {band}")));
    assert_eq!(at(2020), answer("0.2", "2"));
    assert_eq!(at(2026), answer("0.2", "2"));
    assert_eq!(at(2027), answer("0.5", "9"));
    // The first version is open-ended, so it applies again, as an open
    // parameter version does.
    assert_eq!(at(2028), answer("0.2", "2"));
    // The rules start in 2020 too, so to reach the table before its first
    // version the rules must start earlier.
    let mut program = artifact.program.clone();
    for rule in &mut program.derived {
        for version in &mut rule.versions {
            version.effective_from = date("2000-01-01");
        }
    }
    let early = CompiledProgramArtifact::compile(program).expect("compiles");
    assert_eq!(
        evaluate(&early, &year(2019), &["band"], &[decimal("15")]),
        Err("interval table `bands` has no version at 2019-01-01".to_string())
    );
}

/// The period's first day picks the version, as it picks a parameter's.
#[test]
fn a_version_that_starts_inside_a_period_waits_for_the_next_one() {
    let artifact = compile(&module(&[
        versioned()
            .replace("2027-01-01", "2027-07-01")
            .replace("2027-12-31", "2028-06-30"),
        rule("band", "Integer", "bands.band(x)"),
    ]));
    let at = |period: i32| evaluate(&artifact, &year(period), &["band"], &[decimal("15")]);
    assert_eq!(at(2027), Ok(vec![vec!["integer 2".to_string()]]));
    assert_eq!(at(2028), Ok(vec![vec!["integer 9".to_string()]]));
}

/// The loader checks a module's dates. An artifact and an override bring a
/// version's dates in without it.
#[test]
fn a_version_has_a_year_of_four_digits() {
    let good = compile(&module(&[
        bands(&FOUR).replace(
            "      - effective_from: 2020-01-01\n",
            "      - effective_from: 2020-01-01\n        effective_to: 2026-04-15\n",
        ),
        rule("band", "Integer", "bands.band(x)"),
    ]));
    let written = serde_json::to_value(&good).unwrap();
    for (field, date) in [
        ("effective_from", "-0001-12-31"),
        ("effective_to", "+10000-01-01"),
    ] {
        let refused = |message: String| {
            for part in [
                "[interval_table_version_dates] interval table `bands`, version effective from ",
                &format!(
                    ": has {field} {date}, outside the dates a version can take (0000-01-01 to 9999-12-31)"
                ),
            ] {
                assert!(message.contains(part), "{message}");
            }
        };
        let mut artifact = written.clone();
        let version = &mut artifact["program"]["interval_tables"][0]["versions"][0];
        version[field] = json!(date);
        let change = json!([{ "kind": "replace_table", "table": "bands", "versions": [version] }]);
        refused(
            CompiledProgramArtifact::from_json_str(&artifact.to_string())
                .expect_err("the loader refuses it")
                .to_string(),
        );
        refused(
            good.clone()
                .with_interval_table_overrides(&reform(&change.to_string()))
                .expect_err("an override cannot bring it in")
                .to_string(),
        );
    }
}

#[test]
fn versions_that_apply_on_one_date_do_not_compile() {
    let overlapping = versioned().replace(
        "      - effective_from: 2020-01-01\n",
        "      - effective_from: 2020-01-01\n        effective_to: 2027-06-30\n",
    );
    let message = refusal(&module(&[overlapping]));
    assert!(message.contains("bands"), "{message}");

    // The same check on a program that never was RuleSpec.
    let mut program = compile(&module(&[versioned()])).program;
    program.interval_tables[0].versions[0].effective_to = Some(date("2027-06-30"));
    let message = program
        .to_program()
        .expect_err("overlapping versions")
        .to_string();
    assert!(
        message.contains("[interval_table_version_dates]"),
        "{message}"
    );
}

// ---------------------------------------------------------------------------
// Related rows and lifetimes
// ---------------------------------------------------------------------------

#[test]
fn a_table_reads_each_related_row() {
    let household = |name: &str, dtype: &str, formula: &str| {
        rule(name, dtype, formula).replace("entity: Person", "entity: Household")
    };
    let artifact = compile(&module(&[
        bands(&FOUR),
        "  - name: member_of_household\n    kind: data_relation\n    data_relation:\n      arity: 2\n      arguments: [Person, Household]\n".to_string(),
        rule("tax", "Money", r#"bands.marginal(x, "rate")"#),
        rule("top", "Judgment", "bands.band(x) >= 3"),
        household("total", "Money", "sum(member_of_household.tax)"),
        household("many", "Integer", "count_where(member_of_household, top)"),
        "  - name: earner_of_household\n    kind: derived_relation\n    derived_relation:\n      arity: 2\n      source_relation: member_of_household\n      slot_entities: [Person, Household]\n      current_slot: 1\n      related_slot: 0\n    versions:\n      - effective_from: 2020-01-01\n        formula: bands.band(x) >= 3\n".to_string(),
        household("earners", "Integer", "len(earner_of_household)"),
    ]));
    let incomes = ["5", "25", "45", "0", "100"];
    let interval = json!({ "start": "2026-01-01", "end": "2026-12-31" });
    let homes = [0, 0, 1, 1, 1];
    let inputs: Vec<Value> = incomes
        .iter()
        .enumerate()
        .map(|(person, x)| {
            json!({ "name": "x", "entity": "Person", "entity_id": format!("p{person}"),
                    "interval": interval, "value": { "kind": "decimal", "value": x } })
        })
        .collect();
    let relations: Vec<Value> = homes
        .iter()
        .enumerate()
        .map(|(person, home)| {
            json!({ "name": "member_of_household", "interval": interval,
                    "tuple": [format!("p{person}"), format!("h{home}")] })
        })
        .collect();
    let queries: Vec<Value> = (0..2)
        .map(|home| {
            json!({ "entity_id": format!("h{home}"), "outputs": ["total", "many", "earners"],
                    "period": { "period_kind": "tax_year", "start": "2026-01-01", "end": "2026-12-31" } })
        })
        .collect();
    let mut answers = Vec::new();
    for mode in ["explain", "fast"] {
        let request: CompiledExecutionRequest = serde_json::from_value(json!({
            "mode": mode, "queries": queries,
            "dataset": { "inputs": inputs, "relations": relations },
        }))
        .expect("a request");
        let response = execute_compiled_request(artifact.clone(), request).expect("answers");
        answers.push(
            response
                .results
                .iter()
                .map(|result| {
                    let value = |output: &str| {
                        let output = serde_json::to_value(&result.outputs[output]).unwrap();
                        output["value"]["value"]
                            .to_string()
                            .trim_matches('"')
                            .parse::<Decimal>()
                            .unwrap()
                    };
                    (value("total"), value("many"), value("earners"))
                })
                .collect::<Vec<_>>(),
        );
    }
    // 0.5 + (1 + 2 + 1.5); (1 + 2 + 6 + 2) + 0 + (1 + 2 + 6 + 24).
    let expected = vec![
        (decimal("5"), Decimal::ONE, Decimal::ONE),
        (decimal("44"), Decimal::TWO, Decimal::TWO),
    ];
    assert_eq!(answers, [expected.clone(), expected.clone()]);

    let dense = DenseCompiledProgram::from_artifact(&artifact, Some("Household")).expect("dense");
    let key = DenseRelationKey {
        name: "member_of_household".to_string(),
        current_slot: 1,
        related_slot: 0,
    };
    let column = |float: bool| {
        if float {
            DenseColumn::Float(incomes.iter().map(|x| x.parse().unwrap()).collect())
        } else {
            DenseColumn::Decimal(incomes.iter().map(|x| decimal(x)).collect())
        }
    };
    let batch = |float: bool| DenseBatchSpec {
        row_count: 2,
        inputs: HashMap::new(),
        relations: HashMap::from([(
            key.clone(),
            DenseRelationBatchSpec {
                offsets: vec![0, 2, 5],
                inputs: HashMap::from([("x".to_string(), column(float))]),
                ..Default::default()
            },
        )]),
    };
    let period = year(2026).to_model().unwrap();
    let outputs = ["total", "many", "earners"].map(str::to_string);
    let result = dense
        .execute(&period, batch(false), &outputs)
        .expect("dense answers");
    match (&result.outputs["total"], &result.outputs["many"]) {
        (
            DenseOutputValue::Scalar(DenseColumn::Decimal(totals)),
            DenseOutputValue::Scalar(DenseColumn::Integer(many)),
        ) => {
            assert_eq!(
                totals,
                &expected.iter().map(|row| row.0).collect::<Vec<_>>()
            );
            assert_eq!(many, &[1, 2]);
        }
        other => panic!("unexpected columns {other:?}"),
    }
    let result = dense
        .execute_f64(&period, batch(true), &outputs)
        .expect("f64 answers");
    match &result.outputs["total"] {
        DenseOutputValue::Scalar(DenseColumn::Float(totals)) => {
            assert!((totals[0] - 5.0).abs() < 1e-9 && (totals[1] - 44.0).abs() < 1e-9);
        }
        other => panic!("unexpected column {other:?}"),
    }
}

/// Inside a reduction each period reads its own version of the table;
/// outside one, the last period's law applies, as for a parameter.
#[test]
fn a_lifetime_reads_each_periods_version() {
    let parameter = "  - name: flat\n    kind: parameter\n    dtype: Rate\n    versions:\n      - { effective_from: 2020-01-01, effective_to: 2026-12-31, formula: '0.2' }\n      - { effective_from: 2027-01-01, formula: '0.5' }\n";
    let artifact = compile(&module(&[
        versioned(),
        parameter.to_string(),
        rule(
            "total",
            "Rate",
            r#"sum_over_periods(bands.value(x, "rate"))"#,
        ),
        rule(
            "last",
            "Rate",
            r#"bands.value(sum_over_periods(x), "rate")"#,
        ),
        rule("last_flat", "Rate", "flat * sum_over_periods(x)"),
    ]));
    let dense = DenseCompiledProgram::from_artifact(&artifact, Some("Person")).expect("dense");
    let periods = [
        year(2026).to_model().unwrap(),
        year(2027).to_model().unwrap(),
    ];
    let batch = |xs: [f64; 2]| DenseBatchSpec {
        row_count: 2,
        inputs: HashMap::from([("x".to_string(), DenseColumn::Float(xs.to_vec()))]),
        relations: HashMap::new(),
    };
    let outputs = ["total", "last", "last_flat"].map(str::to_string);
    let result = dense
        .execute_lifetime_f64(
            &periods,
            vec![batch([15.0, 45.0]), batch([15.0, 1.0])],
            &outputs,
        )
        .expect("a lifetime answers");
    let column = |output: &str| match &result.outputs[output] {
        DenseOutputValue::Scalar(DenseColumn::Float(values)) => values.clone(),
        other => panic!("unexpected column {other:?}"),
    };
    assert_eq!(column("total"), [0.2 + 0.5, 0.4 + 0.5]);
    assert_eq!(column("last"), [0.5, 0.5]);
    assert_eq!(column("last_flat"), [15.0, 23.0]);
}

/// A top-N count that reads a table outside its own reduction reads it in
/// every period, and the periods must agree.
#[test]
fn a_top_n_count_reads_a_table_every_period_agrees_on() {
    let compile_with = |table: String| {
        let artifact = compile(&module(&[
            table,
            rule(
                "best",
                "Money",
                "sum_top_n_over_periods(x, bands.band(count_over_periods(x) * 10))",
            ),
        ]));
        DenseCompiledProgram::from_artifact(&artifact, Some("Person")).expect("dense")
    };
    let periods = [2025, 2026, 2027].map(|start| year(start).to_model().unwrap());
    let batches = |xs: [f64; 3]| {
        xs.map(|x| DenseBatchSpec {
            row_count: 1,
            inputs: HashMap::from([("x".to_string(), DenseColumn::Float(vec![x]))]),
            relations: HashMap::new(),
        })
        .to_vec()
    };
    let outputs = ["best".to_string()];
    let run = |program: &DenseCompiledProgram, xs| {
        program
            .execute_lifetime_f64(&periods, batches(xs), &outputs)
            .map(|result| match &result.outputs["best"] {
                DenseOutputValue::Scalar(DenseColumn::Float(values)) => values[0],
                other => panic!("unexpected column {other:?}"),
            })
            .map_err(|error| error.to_string())
    };
    // One positive year reads 10, band 2; two read 20, band 3.
    let steady = compile_with(bands(&FOUR));
    assert_eq!(run(&steady, [7.0, 0.0, 0.0]), Ok(7.0));
    assert_eq!(run(&steady, [7.0, 0.0, 9.0]), Ok(16.0));
    // From 2027 every value is in band 9.
    let error = run(&compile_with(versioned()), [7.0, 0.0, 9.0]).expect_err("2027 disagrees");
    assert!(error.contains("period"), "{error}");
}

/// Under a calculation date, the law of that date reads every period, and the
/// plan names the version it chose.
#[test]
fn a_fixed_law_lifetime_reads_one_version_and_names_it() {
    let artifact = compile(&module(&[
        versioned(),
        rule(
            "total",
            "Rate",
            r#"sum_over_periods(bands.value(x, "rate"))"#,
        ),
    ]));
    let plan = |start: i32| {
        CalculationLifetimePlan::from_artifact(&artifact, "Person", year(start).to_model().unwrap())
    };
    let run = |start: i32| {
        let plan = plan(start).expect("a plan");
        let periods = [2018, 2019].map(|start| year(start).to_model().unwrap());
        let batches = ["15", "45"]
            .map(|x| DenseBatchSpec {
                row_count: 1,
                inputs: HashMap::from([("x".to_string(), DenseColumn::Decimal(vec![decimal(x)]))]),
                relations: HashMap::new(),
            })
            .to_vec();
        let result = plan
            .execute(&periods, batches, &["total".to_string()])
            .expect("answers");
        let total = match &result.outputs["total"] {
            DenseOutputValue::Scalar(DenseColumn::Decimal(values)) => values[0].normalize(),
            other => panic!("unexpected column {other:?}"),
        };
        let versions = serde_json::to_value(plan.selected_versions()).unwrap();
        (total.to_string(), versions[1].clone())
    };
    // Neither observed year has a version of its own.
    let (total, version) = run(2026);
    assert_eq!(total, "0.6");
    assert_eq!(version["version_index"], json!(0));
    let (total, version) = run(2027);
    assert_eq!(total, "1");
    assert_eq!(
        version,
        json!({ "kind": "interval_table", "name": "bands", "id": null, "version_index": 1,
                "effective_from": "2027-01-01", "effective_to": "2027-12-31" })
    );
}

// ---------------------------------------------------------------------------
// Overrides
// ---------------------------------------------------------------------------

fn reform(rules: &str) -> Vec<IntervalTableOverride> {
    overrides_from_json(rules).expect("overrides")
}

fn schedule() -> CompiledProgramArtifact {
    compile(&module(&[
        bands(&FOUR),
        rule("rate", "Rate", r#"bands.value(x, "rate")"#),
        rule("tax", "Money", r#"bands.marginal(x, "rate")"#),
    ]))
}

const XS: [&str; 9] = ["0", "9.99", "10", "14", "20", "25", "40", "60", "1000"];

#[test]
fn moving_a_bound_and_changing_a_cell_equal_the_module_that_says_so() {
    let reformed = schedule()
        .with_interval_table_overrides(&reform(
            r#"[{"kind": "set_bound", "table": "bands", "key": 1, "end": "upper", "value": "14"},
                {"kind": "set_bound", "table": "bands", "key": 2, "end": "lower", "value": "14"},
                {"kind": "set_value", "table": "bands", "key": 3, "column": "rate",
                 "value": {"kind": "decimal", "value": "0.35"}}]"#,
        ))
        .expect("a good table");
    let declared = [
        "key: 1, lower: 0, upper: 14, values: { rate: 0.1 }",
        "key: 2, lower: 14, upper: 20, values: { rate: 0.2 }",
        "key: 3, lower: 20, upper: 40, values: { rate: 0.35 }",
        FOUR[3],
    ];
    let declared = compile(&module(&[
        bands(&declared),
        rule("tax", "Money", r#"bands.marginal(x, "rate")"#),
    ]));
    assert_eq!(values(&reformed, "tax", &XS), values(&declared, "tax", &XS));
    assert_ne!(
        values(&reformed, "tax", &XS),
        values(&schedule(), "tax", &XS)
    );
    // Its modules no longer compile to it, so it names none.
    assert!(schedule().source_closure.is_some());
    assert!(reformed.source_closure.is_none());
}

/// Handing a shared bound from one row to the other moves no bound.
#[test]
fn an_override_can_change_which_row_owns_a_bound() {
    let reformed = schedule()
        .with_interval_table_overrides(&reform(
            r#"[{"kind": "set_bound", "table": "bands", "key": 1, "end": "upper", "value": "10", "inclusive": true},
                {"kind": "set_bound", "table": "bands", "key": 2, "end": "lower", "value": "10", "inclusive": false}]"#,
        ))
        .expect("a good table");
    let xs = ["9.99", "10", "10.01"];
    assert_eq!(values(&schedule(), "rate", &xs), ["0.1", "0.2", "0.2"]);
    assert_eq!(values(&reformed, "rate", &xs), ["0.1", "0.1", "0.2"]);
    assert_eq!(
        values(&reformed, "tax", &xs),
        values(&schedule(), "tax", &xs)
    );
}

/// Overrides apply before pins, and neither hides the other.
#[test]
fn a_request_can_reform_a_table_and_pin_a_rule() {
    let artifact = schedule();
    let ordinary = request(
        &artifact.program,
        ExecutionMode::Explain,
        &year(2026),
        &["rate", "tax"],
        &[decimal("15")],
    );
    for mode in ["explain", "fast"] {
        let request: CompiledExecutionRequest = serde_json::from_value(json!({
            "mode": mode, "dataset": ordinary.dataset, "queries": ordinary.queries,
            "pins": [{ "rule": "tax", "value": { "kind": "integer", "value": 7 } }],
            "interval_table_overrides": [{ "kind": "set_value", "table": "bands", "key": 2,
                "column": "rate", "value": { "kind": "decimal", "value": "0.25" } }],
        }))
        .expect("a request");
        let response = execute_compiled_request(artifact.clone(), request).expect("answers");
        let outputs = serde_json::to_value(&response.results[0].outputs).unwrap();
        assert_eq!(outputs["rate"]["value"]["value"], json!("0.25"), "{mode}");
        assert_eq!(outputs["tax"]["value"]["value"], json!(7), "{mode}");
    }
}

const SEVEN: [&str; 7] = [
    "key: 1, lower: 0, upper: 5, values: { rate: 0.05 }",
    "key: 2, lower: 5, upper: 10, values: { rate: 0.1 }",
    "key: 3, lower: 10, upper: 12, values: { rate: 0.15 }",
    "key: 4, lower: 12, upper: 20, values: { rate: 0.2 }",
    "key: 5, lower: 20, upper: 30, values: { rate: 0.25 }",
    "key: 6, lower: 30, upper: 70, values: { rate: 0.3 }",
    "key: 7, lower: 70, upper: null, values: { rate: 0.45 }",
];

#[test]
fn a_four_row_table_replaced_by_seven_rows_is_the_module_with_seven() {
    let declared = compile(&module(&[
        bands(&SEVEN),
        rule("rate", "Rate", r#"bands.value(x, "rate")"#),
        rule("tax", "Money", r#"bands.marginal(x, "rate")"#),
    ]));
    let versions = serde_json::to_value(&declared.program.interval_tables[0].versions).unwrap();
    let replace = json!([{ "kind": "replace_table", "table": "bands", "versions": versions }]);
    let reformed = schedule()
        .with_interval_table_overrides(&reform(&replace.to_string()))
        .expect("a good table");
    assert_eq!(
        serde_json::to_value(&reformed.program).unwrap(),
        serde_json::to_value(&declared.program).unwrap()
    );
    for output in ["rate", "tax"] {
        assert_eq!(
            values(&reformed, output, &XS),
            values(&declared, output, &XS)
        );
    }

    // The same change made by a request.
    for mode in ["explain", "fast"] {
        let run = |artifact: &CompiledProgramArtifact, overrides: Value| {
            let ordinary = request(
                &artifact.program,
                ExecutionMode::Explain,
                &year(2026),
                &["rate", "tax"],
                &XS.map(decimal),
            );
            let request: CompiledExecutionRequest = serde_json::from_value(json!({
                "mode": mode, "dataset": ordinary.dataset, "queries": ordinary.queries,
                "interval_table_overrides": overrides,
            }))
            .expect("a request");
            let response = execute_compiled_request(artifact.clone(), request).expect("answers");
            response
                .results
                .iter()
                .map(|result| serde_json::to_value(&result.outputs).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            run(&schedule(), replace.clone()),
            run(&declared, json!([])),
            "{mode}"
        );
        assert_ne!(
            run(&schedule(), json!([])),
            run(&declared, json!([])),
            "{mode}"
        );
    }
}

#[test]
fn an_override_meets_every_check_a_module_does() {
    let refused = |rules: &str, code: &str, place: &str| {
        let message = schedule()
            .with_interval_table_overrides(&reform(rules))
            .err()
            .unwrap_or_else(|| panic!("{rules} is refused"))
            .to_string();
        let expected = format!("[{code}] interval table {place}");
        assert!(
            message.contains(&expected),
            "expected `{expected}` in\n{message}"
        );
        // The request route gives the same refusal.
        let ordinary = request(
            &schedule().program,
            ExecutionMode::Explain,
            &year(2026),
            &["tax"],
            &[Decimal::ONE],
        );
        let request: CompiledExecutionRequest = serde_json::from_value(json!({
            "mode": "explain", "dataset": ordinary.dataset, "queries": ordinary.queries,
            "interval_table_overrides": serde_json::from_str::<Value>(rules).unwrap(),
        }))
        .expect("a request");
        let request_error = execute_compiled_request(schedule(), request)
            .expect_err("a refused override fails the request")
            .to_string();
        assert!(request_error.contains(&expected), "{request_error}");
    };
    let bound = |key: i64, end: &str, value: &str| {
        format!(
            r#"[{{"kind": "set_bound", "table": "bands", "key": {key}, "end": "{end}", "value": "{value}"}}]"#
        )
    };
    let bands = format!("`bands`{VERSION}, ");
    // Moving one of the two ends rows share.
    refused(
        &bound(1, "upper", "14"),
        "interval_table_overlapping_rows",
        &format!("{bands}rows 1 and 2: "),
    );
    refused(
        &bound(1, "upper", "8"),
        "interval_table_gap",
        &format!("{bands}rows 1 and 2: "),
    );
    refused(
        &bound(1, "upper", "-1"),
        "interval_table_inverted_bounds",
        &format!("{bands}row 1: "),
    );
    refused(
        &bound(1, "upper", "ten"),
        "interval_table_bound_type",
        &format!("{bands}row 1: "),
    );
    refused(
        &bound(9, "upper", "10"),
        "interval_table_unknown_row",
        &format!("{bands}row 9: "),
    );
    refused(
        r#"[{"kind": "set_value", "table": "bands", "key": 1, "column": "rate", "value": {"kind": "text", "value": "high"}}]"#,
        "interval_table_value_type",
        &format!("{bands}row 1: "),
    );
    refused(
        r#"[{"kind": "set_value", "table": "bands", "key": 1, "column": "rates", "value": {"kind": "integer", "value": 1}}]"#,
        "interval_table_unknown_column",
        "`bands`",
    );
    refused(
        r#"[{"kind": "replace_table", "table": "band", "versions": []}]"#,
        "interval_table_unknown_table",
        "`band`: ",
    );
    refused(
        r#"[{"kind": "replace_table", "table": "bands", "versions": []}]"#,
        "interval_table_no_versions",
        "`bands`: ",
    );
    refused(
        r#"[{"kind": "set_value", "table": "bands", "effective_from": "2021-01-01", "key": 1, "column": "rate", "value": {"kind": "integer", "value": 1}}]"#,
        "interval_table_unknown_version",
        "`bands`, version effective from 2021-01-01, row 1: ",
    );
    // `marginal` reads the table, and needs its floor.
    refused(
        r#"[{"kind": "replace_table", "table": "bands", "versions": [{"effective_from": "2020-01-01", "values": [
            {"key": 1, "lower": null, "upper": null, "values": {"rate": {"kind": "decimal", "value": "0.1"}}}]}]}]"#,
        "interval_table_open_row_read",
        &format!("{bands}row 1: "),
    );
    assert!(overrides_from_json(r#"[{"kind": "set_bound", "table": "t", "key": 1, "end": "upper", "value": "1", "inclusiv": true}]"#).is_err());
    // As in a module, a bound left out is a mistake and not an open end.
    let message = overrides_from_json(
        r#"[{"kind": "replace_table", "table": "bands", "versions": [{"effective_from": "2020-01-01", "values": [
            {"key": 1, "lower": "0", "values": {"rate": {"kind": "decimal", "value": "0.1"}}}]}]}]"#,
    )
    .expect_err("no upper bound")
    .to_string();
    assert!(message.contains("missing field `upper`"), "{message}");
}

#[test]
fn an_override_of_a_table_with_versions_says_which() {
    let artifact = compile(&module(&[
        versioned(),
        rule("rate", "Rate", r#"bands.value(x, "rate")"#),
    ]));
    let change = |date: &str| {
        reform(&format!(
            r#"[{{"kind": "set_value", "table": "bands", {date}"key": 9, "column": "rate", "value": {{"kind": "decimal", "value": "0.6"}}}}]"#
        ))
    };
    let message = artifact
        .clone()
        .with_interval_table_overrides(&change(""))
        .expect_err("two versions")
        .to_string();
    assert!(
        message.contains("[interval_table_unknown_version]"),
        "{message}"
    );
    assert!(message.contains("2020-01-01, 2027-01-01"), "{message}");
    let reformed = artifact
        .with_interval_table_overrides(&change(r#""effective_from": "2027-01-01", "#))
        .expect("one row of one version");
    let at = |period: i32| evaluate(&reformed, &year(period), &["rate"], &[decimal("15")]);
    assert_eq!(at(2026), Ok(vec![vec!["decimal 0.2".to_string()]]));
    assert_eq!(at(2027), Ok(vec![vec!["decimal 0.6".to_string()]]));
}

/// A reference that is one table's name and another's public id names
/// neither, whichever of the two is declared first. A module cannot write
/// such a pair, but a program built in Rust or an artifact can.
#[test]
fn one_reference_never_names_two_tables() {
    const ID: &str = "zz:policies/a#bands";
    let artifact = compile(&module(&[
        bands(&FOUR),
        table("other", "Decimal", "", &SEVEN),
        rule("rate", "Rate", r#"bands.value(x, "rate")"#),
    ]));
    let change = reform(&format!(
        r#"[{{"kind": "set_value", "table": "{ID}", "key": 1, "column": "rate",
             "value": {{"kind": "decimal", "value": "0.9"}}}}]"#
    ));
    let ambiguous = |message: String| {
        assert!(
            message.contains("[interval_table_ambiguous_reference] interval table `"),
            "{message}"
        );
    };
    let mut program = artifact.program.clone();
    for table in &mut program.interval_tables {
        if table.name == "bands" {
            table.id = Some(ID.to_string());
        }
    }
    apply_overrides(&mut program.clone(), &change).expect("the id names one table");
    CompiledProgramArtifact::compile(program.clone()).expect("each reference names one table");
    for table in &mut program.interval_tables {
        if table.name == "other" {
            table.name = ID.to_string();
        }
    }
    for _ in 0..2 {
        program.interval_tables.reverse();
        ambiguous(
            CompiledProgramArtifact::compile(program.clone())
                .expect_err("compilation refuses it")
                .to_string(),
        );
        let mut written = serde_json::to_value(&artifact).unwrap();
        written["program"]["interval_tables"] =
            serde_json::to_value(&program.interval_tables).unwrap();
        ambiguous(
            CompiledProgramArtifact::from_json_str(&written.to_string())
                .expect_err("the loader refuses it")
                .to_string(),
        );
        ambiguous(
            execute_request(request(
                &program,
                ExecutionMode::Explain,
                &year(2026),
                &["rate"],
                &[Decimal::ONE],
            ))
            .expect_err("a request refuses it")
            .to_string(),
        );
        ambiguous(
            apply_overrides(&mut program.clone(), &change)
                .expect_err("an override of it is refused")
                .to_string(),
        );
    }
}

/// A caller that keeps its program after a refusal keeps the one it had.
#[test]
fn a_refused_override_leaves_the_program_as_it_was() {
    let mut program = schedule().program;
    let written = |program: &ProgramSpec| serde_json::to_value(program).unwrap();
    let before = written(&program);
    let good = r#"{"kind": "set_value", "table": "bands", "key": 1, "column": "rate",
                   "value": {"kind": "decimal", "value": "0.15"}}"#;
    let cases = [
        // Every row exists, and two of them now overlap.
        (
            "interval_table_overlapping_rows",
            format!(
                r#"[{good}, {{"kind": "set_bound", "table": "bands", "key": 1, "end": "upper", "value": "14"}}]"#
            ),
        ),
        // A good table that a formula of this program cannot read.
        (
            "interval_table_open_row_read",
            r#"[{"kind": "replace_table", "table": "bands", "versions": [{"effective_from": "2020-01-01", "values": [
                {"key": 1, "lower": null, "upper": null, "values": {"rate": {"kind": "decimal", "value": "0.1"}}}]}]}]"#
                .to_string(),
        ),
        (
            "interval_table_unknown_row",
            format!(r#"[{good}, {}]"#, good.replace(r#""key": 1"#, r#""key": 5"#)),
        ),
    ];
    for (code, changes) in cases {
        let message = apply_overrides(&mut program, &reform(&changes))
            .expect_err("the result is refused")
            .to_string();
        assert!(message.contains(&format!("[{code}]")), "{message}");
        assert_eq!(written(&program), before, "{code}");
    }
    apply_overrides(&mut program, &reform(&format!("[{good}]"))).expect("a good table");
    assert_ne!(written(&program), before);
}

// ---------------------------------------------------------------------------
// Trace, artifact and modules
// ---------------------------------------------------------------------------

#[test]
fn the_trace_shows_the_rows_an_operation_used() {
    let artifact = compile(&module(&[
        bands(&FOUR),
        rule("rate", "Rate", r#"bands.value(x, "rate")"#),
        rule(
            "tax",
            "Money",
            r#"bands.marginal(x, "rate") + bands.marginal(x, "rate")"#,
        ),
    ]));
    let response = execute_request(request(
        &artifact.program,
        ExecutionMode::Explain,
        &year(2026),
        &["rate", "tax"],
        &[decimal("25")],
    ))
    .expect("answers");
    let trace = serde_json::to_value(&response.results[0].trace).unwrap();
    let row = |key: i64, lower: &str, upper: &str, rate: &str| {
        json!({ "key": key, "lower": lower, "upper": upper, "lower_inclusive": true,
                "upper_inclusive": false, "values": { "rate": { "kind": "decimal", "value": rate } } })
    };
    assert_eq!(
        trace["rate"]["interval_table_reads"],
        json!([{
            "table": "bands", "name": "bands", "op": { "kind": "value", "column": "rate" },
            "input": "25", "key": 3, "rows": [row(3, "20", "40", "0.3")],
            "value": { "kind": "decimal", "value": "0.3" }, "effective_from": "2020-01-01"
        }])
    );
    // One read, though the formula says it twice, with the rows it summed.
    let reads = trace["tax"]["interval_table_reads"].as_array().unwrap();
    assert_eq!(reads.len(), 1);
    assert_eq!(
        reads[0]["rows"],
        json!([
            row(1, "0", "10", "0.1"),
            row(2, "10", "20", "0.2"),
            row(3, "20", "40", "0.3")
        ])
    );
    assert_eq!(
        reads[0]["value"],
        json!({ "kind": "decimal", "value": "4.5" })
    );
    let formula = trace["rate"].to_string();
    assert!(
        formula.contains(r#"bands.value(input(\"x\"), \"rate\")"#),
        "{formula}"
    );
}

#[test]
fn the_artifact_carries_and_lists_the_table_and_reads_back() {
    let artifact = schedule();
    assert_eq!(artifact.artifact_format_version, ARTIFACT_FORMAT_VERSION);
    let written = serde_json::to_string(&artifact).unwrap();
    let json: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(
        json["program"]["interface"]["interval_tables"],
        json!([{ "name": "bands", "id": null, "boundary_dtype": "decimal",
                 "columns": { "rate": { "dtype": "decimal", "unit": null } } }])
    );
    let reread = CompiledProgramArtifact::from_json_str(&written).expect("it loads");
    assert_eq!(serde_json::to_string(&reread).unwrap(), written);
    assert_eq!(values(&reread, "tax", &XS), values(&artifact, "tax", &XS));

    // A hand-edited artifact meets the same checks.
    let mut overlapping = json.clone();
    overlapping["program"]["interval_tables"][0]["versions"][0]["values"][0]["upper"] = json!("15");
    let message = CompiledProgramArtifact::from_json_str(&overlapping.to_string())
        .expect_err("overlapping rows")
        .to_string();
    assert!(
        message.contains("[interval_table_overlapping_rows]"),
        "{message}"
    );
    let mut unlisted = json;
    unlisted["program"]["interface"]
        .as_object_mut()
        .unwrap()
        .remove("interval_tables");
    let message = CompiledProgramArtifact::from_json_str(&unlisted.to_string())
        .expect_err("the interface lists every table")
        .to_string();
    assert!(message.contains("program.interface"), "{message}");
}

/// The provenance checks read these keys as citations wherever they stand,
/// so no column can have one, and the refusal says that and not that a
/// citation is malformed.
#[test]
fn a_column_cannot_have_a_provenance_keys_name() {
    let good = module(&[bands(&FOUR)]);
    let artifact = compile(&good);
    let written = serde_json::to_string(&artifact).unwrap();
    for name in [
        "corpus_citation_path",
        "corpus_citation_paths",
        "source_sha256",
        "source_verification",
    ] {
        let refused = |message: String| {
            assert!(
                message.contains(&format!(
                    "[interval_table_reserved_column] interval table `bands`: a column cannot be named `{name}`, because that key is checked as a citation of the law"
                )),
                "{message}"
            );
        };
        refused(refusal(&good.replace("rate:", &format!("{name}:"))));
        refused(
            CompiledProgramArtifact::from_json_str(
                &written.replace(r#""rate""#, &format!("{name:?}")),
            )
            .expect_err("the loader refuses it")
            .to_string(),
        );
        let mut program = artifact.program.clone();
        let table = &mut program.interval_tables[0];
        let column = table.columns.remove("rate").expect("the column");
        table.columns.insert(name.to_string(), column);
        for row in &mut table.versions[0].values {
            let cell = row.values.remove("rate").expect("its cell");
            row.values.insert(name.to_string(), cell);
        }
        refused(
            CompiledProgramArtifact::compile(program)
                .expect_err("compilation refuses it")
                .to_string(),
        );
    }
    compile(&good.replace("rate:", "citation:"));
}

/// One engine build writes a program without a table as if there were no
/// tables: no artifact, explanation or response has a field for them.
#[test]
fn a_program_without_a_table_says_nothing_about_tables() {
    let double = rule("double", "Money", "x * 2");
    let without = compile(&module(std::slice::from_ref(&double)));
    let with = compile(&module(&[bands(&FOUR), double]));
    let answers = |artifact: &CompiledProgramArtifact| {
        [ExecutionMode::Explain, ExecutionMode::Fast].map(|mode| {
            let response = execute_request(request(
                &artifact.program,
                mode,
                &year(2026),
                &["double"],
                &[decimal("5")],
            ))
            .expect("answers");
            serde_json::to_string(&response).unwrap()
        })
    };
    let written = serde_json::to_string(&without).unwrap();
    let responses = answers(&without);
    assert!(responses[0].contains(r#""trace""#), "{}", responses[0]);
    for text in responses.iter().chain([&written]) {
        assert!(!text.contains("interval_table"), "{text}");
    }
    // A table nothing reads adds its two lists to the artifact, changes the
    // record of the source, and leaves the rest and every answer alone.
    assert_eq!(responses, answers(&with));
    let mut with = serde_json::to_value(&with).unwrap();
    let mut without: Value = serde_json::from_str(&written).unwrap();
    for at in ["/program", "/program/interface"] {
        let object = with.pointer_mut(at).and_then(Value::as_object_mut);
        let tables = object.expect("an object").remove("interval_tables");
        assert_eq!(tables.expect("a list")[0]["name"], json!("bands"));
    }
    for artifact in [&mut with, &mut without] {
        let artifact = artifact.as_object_mut().expect("an object");
        artifact.remove("source_closure").expect("its source");
    }
    assert_eq!(with, without);
}

/// What `program.interface` held before there were interval tables.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EarlierInterface {
    entities: Vec<InterfaceEntity>,
    inputs: Vec<InterfaceInput>,
    relations: Vec<InterfaceRelation>,
}

/// An engine that does not know tables refuses a program that has one,
/// because its interface has no such key, and reads every other program's.
#[test]
fn an_interface_without_the_field_refuses_an_artifact_with_a_table() {
    let interface = |artifact: &CompiledProgramArtifact| {
        serde_json::to_value(artifact).unwrap()["program"]["interface"].clone()
    };
    let without = compile(&module(&[rule("double", "Money", "x * 2")]));
    let earlier: EarlierInterface = serde_json::from_value(interface(&without)).expect("it reads");
    assert_eq!(
        (
            earlier.entities.len(),
            earlier.inputs.len(),
            earlier.relations.len()
        ),
        (1, 1, 0)
    );
    let error = serde_json::from_value::<EarlierInterface>(interface(&schedule()))
        .map(|_| ())
        .expect_err("it has a table")
        .to_string();
    assert!(error.contains("unknown field `interval_tables`"), "{error}");
}

/// Compile the last of these files of the made-up country `zz`.
fn compile_last(
    label: &str,
    files: &[(&str, String)],
) -> Result<CompiledProgramArtifact, CompileError> {
    let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
        "axiom-rules-engine-interval-table-{label}-{}",
        std::process::id()
    ));
    let country = root.join("rulespec-zz");
    for (path, text) in files {
        let path = country.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
    }
    let roots = CanonicalRuleSpecRoots::new([&country]).expect("a canonical root");
    let last = country.join(files.last().expect("a file").0);
    let compiled = CompiledProgramArtifact::from_rulespec_file(&last, &roots);
    std::fs::remove_dir_all(&root).unwrap();
    compiled
}

const NATIONAL: &str = "zz/policies/national/bands.yaml";

/// The national table with these rows, which a state may set.
fn national(rows: &[&str]) -> String {
    module(&[
        bands(rows),
        "  - name: bands_delegation\n    kind: source_relation\n    source_relation:\n      type: delegates\n      target: zz:policies/national/bands#bands\n      authority: federal\n".to_string(),
    ])
}

/// A state module whose own table, with these rows, takes the place of the
/// national one that its `rate` reads.
fn setter(rows: &[&str]) -> String {
    let inclusive = "    rows: { lower_inclusive: false, upper_inclusive: true }\n";
    format!(
        "format: rulespec/v1\nimports:\n  - zz:policies/national/bands\nrules:\n{}{}{}",
        table("state_bands", "Decimal", inclusive, rows),
        "  - name: state_sets_bands\n    kind: source_relation\n    source_relation:\n      type: sets\n      target: zz:policies/national/bands#bands\n      authority: state\n      value: zz-aa:policies/state/own#state_bands\n      basis:\n        delegation: zz:policies/national/bands#bands_delegation\n",
        rule("rate", "Rate", r#"bands.value(x, "rate")"#)
    )
}

const STATE: [&str; 2] = [
    "key: 1, lower: 0, upper: 30, values: { rate: 0.01 }",
    "key: 2, lower: 30, upper: null, values: { rate: 0.02 }",
];

/// A table declared in one module is read by another, under its public id,
/// and a `sets` relation puts a state's table in a federal table's place.
#[test]
fn a_table_crosses_modules_and_can_be_set_by_another() {
    let reader = format!(
        "format: rulespec/v1\nimports:\n  - zz:policies/national/bands\nrules:\n{}",
        rule("rate", "Rate", r#"bands.value(x, "rate")"#)
    );
    let reader = compile_last(
        "reader",
        &[
            (NATIONAL, national(&FOUR)),
            ("zz-aa/policies/state/tax.yaml", reader),
        ],
    )
    .unwrap_or_else(|error| panic!("the reader compiles: {error}"));
    let setter = compile_last(
        "setter",
        &[
            (NATIONAL, national(&FOUR)),
            ("zz-aa/policies/state/own.yaml", setter(&STATE)),
        ],
    )
    .unwrap_or_else(|error| panic!("the setter compiles: {error}"));
    assert_eq!(
        reader.program.interval_tables[0].id.as_deref(),
        Some("zz:policies/national/bands#bands")
    );
    // Run the formula, in both modes. A request names a rule and an input by
    // their public ids.
    let rate = |artifact: &CompiledProgramArtifact, module: &str, x: &str| {
        let output = format!("zz-aa:policies/state/{module}#rate");
        let [explain, fast] = [ExecutionMode::Explain, ExecutionMode::Fast].map(|mode| {
            let mut asked = request(
                &artifact.program,
                mode,
                &year(2026),
                &[output.as_str()],
                &[decimal(x)],
            );
            for input in &mut asked.dataset.inputs {
                input.name = format!("zz-aa:policies/state/{module}#input.x");
            }
            execute_request(asked)
                .map(|response| {
                    let answer = serde_json::to_value(&response.results[0].outputs).unwrap();
                    answer[&output]["value"]["value"].clone()
                })
                .map_err(|error| error.to_string())
        });
        assert_eq!(explain, fast, "{module}, explain and fast, x = {x}");
        explain
    };
    for (x, expected) in [("0", "0.1"), ("30", "0.3"), ("40", "0.4")] {
        assert_eq!(rate(&reader, "tax", x), Ok(json!(expected)), "x = {x}");
    }
    // The state's rows keep the state's inclusivity: 30 is in row 1 and 0 in
    // none.
    for (x, expected) in [("0.01", "0.01"), ("30", "0.01"), ("30.01", "0.02")] {
        assert_eq!(rate(&setter, "own", x), Ok(json!(expected)), "x = {x}");
    }
    let message = rate(&setter, "own", "0").expect_err("0 is in no row");
    assert!(
        message.contains("interval table `bands` has no row that covers 0"),
        "{message}"
    );

    // An override finds the table by its public id too.
    let by_id = reader
        .with_interval_table_overrides(&reform(
            r#"[{"kind": "set_value", "table": "zz:policies/national/bands#bands", "key": 1,
                 "column": "rate", "value": {"kind": "decimal", "value": "0.9"}}]"#,
        ))
        .expect("the public id names it");
    assert_eq!(rate(&by_id, "tax", "0"), Ok(json!("0.9")));
}

/// A `sets` replaces the rows of the national table, which must not hide
/// that those rows were wrong.
#[test]
fn a_table_is_checked_as_declared_before_sets_replaces_it() {
    let overlapping = [
        "key: 1, lower: 0, upper: 20, values: { rate: 0.1 }",
        "key: 2, lower: 10, upper: null, values: { rate: 0.2 }",
    ];
    let own = "zz-aa/policies/state/own.yaml";
    for (label, rows, state, module) in [
        (
            "bad-national",
            &overlapping[..],
            &STATE[..],
            "zz:policies/national/bands",
        ),
        (
            "bad-state",
            &FOUR[..],
            &overlapping[..],
            "zz-aa:policies/state/own",
        ),
    ] {
        let message = compile_last(label, &[(NATIONAL, national(rows)), (own, setter(state))])
            .map(|_| ())
            .expect_err("two rows overlap")
            .to_string();
        assert!(
            message.contains("[interval_table_overlapping_rows]")
                && message.contains(&format!("RuleSpec module `{module}`")),
            "{message}"
        );
    }
}

/// A `Program` built in Rust skips the compile-time checks, so an evaluator
/// can meet a table that is not there.
#[test]
fn a_program_built_without_its_table_fails_by_name() {
    let artifact = schedule();
    let mut program = artifact.program.to_program().unwrap();
    program.interval_tables.clear();
    let ordinary = request(
        &artifact.program,
        ExecutionMode::Explain,
        &year(2026),
        &["rate"],
        &[Decimal::ONE],
    );
    let dataset = ordinary.dataset.to_dataset().unwrap();
    let mut engine = Engine::new(&program, &dataset);
    let error = engine
        .evaluate_scalar("rate", "p0", &year(2026).to_model().unwrap())
        .expect_err("no table")
        .to_string();
    assert_eq!(error, "unknown interval table: bands");
}

/// Overriding a table compiles the program again without its modules,
/// and keeps the list from the first compile.
#[test]
fn an_override_keeps_the_list_of_undeclared_inputs() {
    let names = |artifact: &CompiledProgramArtifact| {
        artifact
            .inferred_inputs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&schedule()), ["x"]);
    let reformed = schedule()
        .with_interval_table_overrides(&reform(
            r#"[{"kind": "set_value", "table": "bands", "key": 3, "column": "rate",
                 "value": {"kind": "decimal", "value": "0.35"}}]"#,
        ))
        .expect("a good table");
    assert_eq!(names(&reformed), ["x"]);
}
