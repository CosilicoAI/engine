//! Two versions of one rule never both claim a date (#124). Before, the last in
//! the document won, so its order decided the result.

use axiom_rules_engine::api::{ExecutionRequest, execute_request};
use axiom_rules_engine::compile::{CompileError, CompiledProgramArtifact};
use axiom_rules_engine::spec::{ProgramSpec, SpecError};
use proptest::prelude::*;
use serde_json::{Value, json};

type Dates<'a> = (&'a str, Option<&'a str>);

/// A program whose rule `amount` is of `kind`, and whose version `i` holds
/// `i + 1`. A module can't state such dates: its loader refuses them first.
fn program(kind: &str, versions: &[Dates<'_>]) -> ProgramSpec {
    let number = |index: usize| json!({"kind": "integer", "value": index + 1});
    let versions = versions
        .iter()
        .enumerate()
        .map(|(index, (from, to))| match kind {
            "parameters" => {
                json!({"effective_from": from, "effective_to": to, "values": {"0": number(index)}})
            }
            _ => json!({"effective_from": from, "effective_to": to, "semantics": "scalar",
                "expr": {"kind": "literal", "value": number(index)}}),
        })
        .collect::<Vec<_>>();
    let rule = match kind {
        "parameters" => json!({"name": "amount", "unit": null, "versions": versions}),
        _ => json!({"name": "amount", "entity": "Person", "dtype": "integer", "unit": null,
            "semantics": "scalar", "expr": {"kind": "literal", "value": number(99)}, "versions": versions}),
    };
    serde_json::from_value(json!({ kind: [rule] })).unwrap()
}

fn compile(kind: &str, versions: &[Dates<'_>]) -> Result<CompiledProgramArtifact, CompileError> {
    CompiledProgramArtifact::compile(program(kind, versions))
}

fn overlap(kind: &str, versions: &[Dates<'_>]) -> String {
    match compile(kind, versions) {
        Err(CompileError::Spec(error @ SpecError::OverlappingVersions { .. })) => error.to_string(),
        other => panic!("{kind} {versions:?}: {other:?}"),
    }
}

#[test]
fn versions_that_claim_one_date_are_refused_in_either_order() {
    for kind in ["parameters", "derived"] {
        for (first, second, claim) in [
            (
                ("2026-01-01", None),
                ("2026-01-01", None),
                "starts on 2026-01-01, another on 2026-01-01",
            ),
            (
                ("2026-01-01", None),
                ("2026-01-01", Some("2026-06-30")),
                "another on 2026-01-01",
            ),
            (
                ("2026-01-01", Some("2026-06-30")),
                ("2026-06-30", None),
                "starts on 2026-01-01 and ends on 2026-06-30, another on 2026-06-30",
            ),
        ] {
            for versions in [[first, second], [second, first]] {
                let error = overlap(kind, &versions);
                assert!(
                    error.contains("rule `amount`") && error.contains(claim),
                    "{error}"
                );
            }
        }
        // The later start is not beside the version it overlaps.
        overlap(
            kind,
            &[
                ("2026-01-01", Some("2026-12-31")),
                ("2025-01-01", None),
                ("2026-03-01", None),
            ],
        );
    }
}

#[test]
fn a_bounded_version_interrupts_an_open_one() {
    let versions = [("2025-01-01", None), ("2026-01-01", Some("2026-06-30"))];
    let artifact = compile("derived", &versions).unwrap();
    let program = serde_json::to_value(&artifact.program).unwrap();
    for (date, value) in [("2025-06-01", 1), ("2026-03-01", 2), ("2026-07-01", 1)] {
        let response = execute_request(request(&program, date)).unwrap();
        let output = serde_json::to_value(&response.results[0].outputs["amount"]).unwrap();
        assert_eq!(output["value"]["value"], value, "{date}");
    }
}

/// Sixteen thousand versions that say the same take one pass, not one per pair.
#[test]
fn many_equal_versions_are_checked_in_one_pass() {
    let mut program = program("parameters", &[("2025-01-01", None)]);
    let version = program.parameters[0].versions[0].clone();
    program.parameters[0].versions = vec![version; 16_000];
    let start = std::time::Instant::now();
    program.validate_effective_ranges().unwrap();
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}

fn request(program: &Value, date: &str) -> ExecutionRequest {
    serde_json::from_value(json!({
        "mode": "explain", "program": program, "dataset": {},
        "queries": [{"entity_id": "p", "outputs": ["amount"],
            "period": {"period_kind": "tax_year", "start": date, "end": date}}],
    }))
    .unwrap()
}

#[test]
fn a_stored_artifact_and_a_requests_program_are_checked() {
    let artifact = compile("derived", &[("2025-01-01", None), ("2026-01-01", None)]).unwrap();
    let mut stored = serde_json::to_value(&artifact).unwrap();
    stored["program"]["derived"][0]["versions"][1]["effective_from"] = json!("2025-01-01");
    let error = CompiledProgramArtifact::from_json_str(&stored.to_string()).unwrap_err();
    assert!(
        error.to_string().contains("two versions for 2025-01-01"),
        "{error}"
    );
    let error = execute_request(request(&stored["program"], "2026-01-01")).unwrap_err();
    assert!(
        error.to_string().contains("two versions for 2025-01-01"),
        "{error}"
    );
}

#[test]
fn merged_parameters_may_still_repeat_the_same_values() {
    let artifact = compile("parameters", &[("2025-01-01", None)]).unwrap();
    let mut program = artifact.program;
    let mut again = program.parameters[0].clone();
    again.versions[0].effective_to = Some("2025-12-31".parse().unwrap());
    program.parameters.push(again);
    let artifact = CompiledProgramArtifact::compile(program).unwrap();
    assert_eq!(artifact.program.parameters[0].versions.len(), 2);
    let stored = serde_json::to_string(&artifact).unwrap();
    CompiledProgramArtifact::from_json_str(&stored).unwrap();
}

proptest! {
    /// Refused exactly when two versions start together or a stated end
    /// reaches a later start. Otherwise the document's order says nothing.
    #[test]
    fn order_never_decides(ranges in prop::collection::vec((1u32..13, prop::option::of(0u32..6)), 1..5)) {
        let dates = ranges.iter()
            .map(|(from, length)| (*from, length.map(|length| (from + length).min(12))))
            .collect::<Vec<_>>();
        let text = dates.iter()
            .map(|(from, to)| (format!("2026-{from:02}-01"), to.map(|to| format!("2026-{to:02}-01"))))
            .collect::<Vec<_>>();
        let versions = text.iter().map(|(from, to)| (from.as_str(), to.as_deref())).collect::<Vec<_>>();
        let clash = dates.iter().enumerate().any(|(i, a)| dates.iter().enumerate().any(|(j, b)| {
            i != j && (a.0 == b.0 || (a.0 < b.0 && a.1.is_some_and(|end| end >= b.0)))
        }));
        prop_assert_eq!(matches!(
            compile("parameters", &versions), Err(CompileError::Spec(SpecError::OverlappingVersions { .. }))
        ), clash);
        let Ok(artifact) = compile("derived", &versions) else {
            prop_assert!(clash);
            return Ok(());
        };
        prop_assert!(!clash);
        let program = serde_json::to_value(&artifact.program).unwrap();
        let mut reversed = program.clone();
        reversed["derived"][0]["versions"].as_array_mut().unwrap().reverse();
        for month in 1..13 {
            let date = format!("2026-{month:02}-01");
            let run = |program| execute_request(request(program, &date))
                .map(|response| serde_json::to_value(&response.results[0].outputs["amount"]).unwrap()["value"].clone())
                .map_err(|error| error.to_string());
            prop_assert_eq!(run(&program), run(&reversed), "{}", date);
        }
    }
}

/// The value of `amount` on `date`, answered by `mode` itself: a fast request
/// that falls back to explain fails here.
fn amount_on(mode: &str, versions: &[Dates<'_>], date: &str) -> Result<Value, String> {
    let artifact = compile("derived", versions).map_err(|error| error.to_string())?;
    let program = serde_json::to_value(&artifact.program).unwrap();
    let mut asked = request(&program, date);
    asked.mode = serde_json::from_value(json!(mode)).unwrap();
    let response = execute_request(asked).map_err(|error| error.to_string())?;
    let metadata = &response.metadata;
    assert_eq!(metadata.actual_mode, metadata.requested_mode, "{date}");
    let output = serde_json::to_value(&response.results[0].outputs["amount"]).unwrap();
    Ok(output["value"]["value"].clone())
}

/// A parameter is checked by its own call, not by the derived rule's.
#[test]
fn a_requests_program_with_a_clashing_parameter_is_refused() {
    let clash = program("parameters", &[("2026-01-01", None), ("2026-01-01", None)]);
    let clash = serde_json::to_value(clash).unwrap();
    let error = execute_request(request(&clash, "2026-01-01")).unwrap_err();
    assert!(
        error.to_string().contains("two versions for 2026-01-01"),
        "{error}"
    );
}

/// The version that overlaps is not the neighbour: an equal, shorter version
/// sits between. A check of neighbours only would let this through.
#[test]
fn an_equal_version_between_does_not_hide_an_overlap() {
    let mut program = program(
        "parameters",
        &[
            ("2025-01-01", Some("2025-12-31")),
            ("2025-03-01", Some("2025-04-30")),
            ("2025-06-01", None),
        ],
    );
    let versions = &mut program.parameters[0].versions;
    versions[1].values = versions[0].values.clone();
    let error = CompiledProgramArtifact::compile(program)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("starts on 2025-01-01 and ends on 2025-12-31, another on 2025-06-01"),
        "{error}"
    );
}

/// Versions that meet, one ending the day before the next starts, are fine,
/// and each date reads its own.
#[test]
fn versions_that_meet_are_accepted() {
    let versions = [("2026-07-01", None), ("2026-01-01", Some("2026-06-30"))];
    compile("parameters", &versions).unwrap();
    for mode in ["explain", "fast"] {
        for (date, value) in [("2026-06-30", 2), ("2026-07-01", 1)] {
            assert_eq!(
                amount_on(mode, &versions, date).unwrap(),
                json!(value),
                "{mode} {date}"
            );
        }
        let error = amount_on(mode, &versions, "2025-12-31").unwrap_err();
        assert!(
            error.contains("no formula version at 2025-12-31"),
            "{mode}: {error}"
        );
    }
}

/// Fast picks its version by its own call, so it is asked as well as explain.
#[test]
fn fast_reads_an_interrupted_open_version_as_explain_does() {
    let versions = [("2025-01-01", None), ("2026-01-01", Some("2026-06-30"))];
    for (date, value) in [
        ("2025-12-31", 1),
        ("2026-01-01", 2),
        ("2026-06-30", 2),
        ("2026-07-01", 1),
    ] {
        for mode in ["explain", "fast"] {
            assert_eq!(
                amount_on(mode, &versions, date).unwrap(),
                json!(value),
                "{mode} {date}"
            );
        }
    }
}

/// An end before its own start keeps its own error, beside a clash too.
#[test]
fn an_end_before_the_start_is_still_its_own_error() {
    for kind in ["parameters", "derived"] {
        let versions = [("2026-05-01", None), ("2026-05-01", Some("2026-04-30"))];
        assert!(
            matches!(
                compile(kind, &versions),
                Err(CompileError::Spec(SpecError::InvalidEffectiveRange { .. }))
            ),
            "{kind}"
        );
    }
}

/// Two declarations of one parameter that meet both stay. Where they overlap
/// with different values, the merge refuses them with its own error.
#[test]
fn merging_two_declarations_answers_as_before() {
    let merged = |first: Dates<'_>, second: Dates<'_>| {
        let mut both = program("parameters", &[first]);
        // `program` gives version `i` the value `i + 1`, so this one holds 2.
        let mut other = program("parameters", &[("2000-01-01", Some("2000-01-01")), second]);
        other.parameters[0].versions.remove(0);
        both.parameters.append(&mut other.parameters);
        CompiledProgramArtifact::compile(both)
    };
    let artifact = merged(("2025-01-01", Some("2025-12-31")), ("2026-01-01", None)).unwrap();
    assert_eq!(artifact.program.parameters[0].versions.len(), 2);
    for (first, second) in [
        (("2025-01-01", None), ("2026-01-01", None)),
        (("2025-01-01", None), ("2025-01-01", None)),
        (("2025-01-01", Some("2026-01-01")), ("2026-01-01", None)),
    ] {
        assert!(
            matches!(
                merged(first, second),
                Err(CompileError::ConflictingParameterDeclarations { .. })
            ),
            "{first:?} {second:?}"
        );
    }
}

/// A module still meets the loader's own error, which names the rule's file.
#[test]
fn a_module_keeps_the_loaders_error() {
    let module = |first: &str| {
        format!(
            "format: rulespec/v1
rules:
  - name: amount
    kind: derived
    entity: Person
    dtype: Integer
    period: Year
    versions:
      - {first}
        formula: 1
      - effective_from: 2026-01-01
        formula: 2
"
        )
    };
    for (first, message) in [
        (
            "effective_from: 2026-01-01",
            "more than one version effective from 2026-01-01",
        ),
        (
            "effective_from: 2025-01-01\n        effective_to: 2026-01-01",
            "overlapping explicit version ranges",
        ),
    ] {
        let error = CompiledProgramArtifact::from_rulespec_str(&module(first)).unwrap_err();
        assert!(matches!(error, CompileError::RuleSpec { .. }), "{error:?}");
        assert!(error.to_string().contains(message), "{error}");
    }
    CompiledProgramArtifact::from_rulespec_str(&module(
        "effective_from: 2025-01-01\n        effective_to: 2025-12-31",
    ))
    .unwrap();
}

/// A stored artifact whose parameter was edited to clash no longer loads.
#[test]
fn a_stored_parameter_clash_is_refused_on_load() {
    let versions = [("2025-01-01", Some("2025-12-31")), ("2026-01-01", None)];
    let artifact = compile("parameters", &versions).unwrap();
    let mut stored = serde_json::to_value(&artifact).unwrap();
    CompiledProgramArtifact::from_json_str(&stored.to_string()).unwrap();
    stored["program"]["parameters"][0]["versions"][0]["effective_to"] = json!("2026-01-01");
    let error = CompiledProgramArtifact::from_json_str(&stored.to_string()).unwrap_err();
    assert!(
        error.to_string().contains("two versions for 2026-01-01"),
        "{error}"
    );
}
