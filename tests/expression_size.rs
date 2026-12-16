//! Check the per-expression node and payload limits before `match` lowering
//! and `exactly_one` conversion copy their operands. A wildcard-only match
//! also counts the subject that lowering checks and discards. Dense reuses
//! the last arm of a match without a wildcard for its fallback.
//!
//! The expression cases run in child copies of this binary. The monitor
//! polls RSS with a sleep between reads. It stops a child observed above
//! the cap, past the deadline, or still running after a failed read.
//! The monitor tests also exercise the reader directly.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use axiom_rules_engine::api::{
    CompiledExecutionRequest, ExecutionRequest, execute_compiled_request, execute_request,
};
use axiom_rules_engine::compile::CompiledProgramArtifact;
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseExecutionResult, DenseOutputValue,
    DenseRelationBatchSpec, DenseRelationKey,
};
use axiom_rules_engine::depth::count_visits;
use axiom_rules_engine::model::{Period, PeriodKind};
use axiom_rules_engine::spec::{MAX_EXPRESSION_SIZE, MAX_FORMULA_SIZE, PIN_NODES, ProgramSpec};
use serde_json::{Value, json};

/// RSS threshold in MiB. A child can grow between samples.
const CAP_MIB: u64 = 1024;
const TIMEOUT: Duration = Duration::from_secs(180);
const CASE: &str = "AXIOM_EXPRESSION_SIZE_CASE";

/// Deadline for the reader to exit and its stdout to close.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Run `case` in a child copy of this test binary, kill it if it grows past
/// `CAP_MIB` or `TIMEOUT`, and fail unless it passes.
fn in_capped_child(case: &str) {
    run_capped("child_case", case);
}

/// Read `pipe` to its end on a thread of its own, so a caller can wait for it
/// with a deadline.
fn drain(pipe: Option<impl Read + Send + 'static>) -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    if let Some(mut pipe) = pipe {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = pipe.read_to_string(&mut text);
            let _ = sender.send(text);
        });
    }
    receiver
}

/// The resident memory of process `pid`, in KB, as `ps` reports it.
fn resident_kb(pid: u32) -> Result<u64, String> {
    read_size("ps", &["-o", "rss=", "-p", &pid.to_string()])
}

/// Require a successful exit and a number on stdout. A descendant holding
/// stdout open also counts against the deadline. Only wait for stderr on error.
fn read_size(program: &str, args: &[&str]) -> Result<u64, String> {
    let deadline = Instant::now() + READ_TIMEOUT;
    let mut reader = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot run {program}: {error}"))?;
    let stdout = drain(reader.stdout.take());
    let stderr = drain(reader.stderr.take());
    let late = || format!("{program} did not answer within {READ_TIMEOUT:?}");
    let status = loop {
        if let Some(status) = reader
            .try_wait()
            .map_err(|error| format!("{program}: {error}"))?
        {
            break status;
        }
        if Instant::now() >= deadline {
            stop(&mut reader);
            return Err(late());
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    let stdout = stdout
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| late())?;
    if !status.success() {
        let stderr = stderr
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_default();
        return Err(format!("{program} exited with {status}: {}", stderr.trim()));
    }
    stdout
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("{program} printed {:?}, not a size", stdout.trim()))
}

/// Run test `test` of this binary in a child with `case` in its environment,
/// polling its resident memory; kill it and panic if it grows past `CAP_MIB`
/// or runs past `TIMEOUT`, and panic if it fails.
fn run_capped(test: &str, case: &str) {
    run_capped_reading(test, case, resident_kb);
}

/// Kill `child` and wait for it to exit.
fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// [`run_capped`], reading the child's memory with `read`. A read that fails
/// while the child is still running stops the child and fails the case: an
/// unmeasured child is never left to grow. The child's output goes through
/// pipes this process drains, not a file, so nothing is written to disk.
fn run_capped_reading(test: &str, case: &str, read: impl Fn(u32) -> Result<u64, String>) {
    let mut child = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            test,
            "--exact",
            "--include-ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CASE, case)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn child");
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let started = Instant::now();
    let failure = loop {
        if let Some(status) = child.try_wait().expect("poll child") {
            break (!status.success()).then(|| format!("exited with {status}"));
        }
        let rss_kb = match read(child.id()) {
            Ok(rss_kb) => rss_kb,
            // `ps` finds no process once the child has exited.
            Err(_) if child.try_wait().is_ok_and(|status| status.is_some()) => continue,
            Err(error) => {
                stop(&mut child);
                break Some(format!("could not have its memory read: {error}"));
            }
        };
        if rss_kb > CAP_MIB * 1024 {
            stop(&mut child);
            break Some(format!("grew past {CAP_MIB} MiB ({rss_kb} KB)"));
        }
        if started.elapsed() > TIMEOUT {
            stop(&mut child);
            break Some(format!("ran past {TIMEOUT:?}"));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if let Some(failure) = failure {
        // The child has exited, so its pipes close.
        let output = |pipe: Receiver<String>| pipe.recv_timeout(READ_TIMEOUT).unwrap_or_default();
        panic!(
            "case `{case}` {failure}:\n{}{}",
            output(stdout),
            output(stderr)
        );
    }
}

/// The cases, run only in a child (see [`in_capped_child`]).
#[test]
#[ignore = "run by the other tests in a memory-capped child process"]
fn child_case() {
    let case = std::env::var(CASE).expect("run by in_capped_child");
    match case.as_str() {
        "formula_exactly_one_40_deep" => formula_exactly_one_40_deep(),
        "json_exactly_one_131_deep" => json_exactly_one_131_deep(),
        "expanded_text" => expanded_text(),
        "match_text" => match_text(),
        "formula_match_subjects_nested" => formula_match_subjects_nested(),
        "predicate_match_subjects_nested" => predicate_match_subjects_nested(),
        "formula_at_the_size_bound" => formula_at_the_size_bound(),
        "exactly_one_near_the_size_bound" => exactly_one_near_the_size_bound(),
        "formula_match_with_only_a_wildcard" => formula_match_with_only_a_wildcard(),
        "dense_match_fallbacks_in_last_arms" => dense_match_fallbacks_in_last_arms(),
        other => panic!("unknown case {other}"),
    }
}

fn rulespec(dtype: &str, formula: &str) -> String {
    format!(
        "format: rulespec/v1\nrules:\n  - name: deep\n    kind: derived\n    entity: Household\n    dtype: {dtype}\n    period: Month\n    versions:\n      - effective_from: 2026-01-01\n        formula: \"{formula}\"\n"
    )
}

fn assert_too_large(error: impl std::fmt::Display, context: &str) {
    let message = error.to_string();
    assert!(
        message
            .contains("expands to at least 18,446,744,073,709,551,615 nodes; the limit is 100,000"),
        "{context}: expected the size error, got: {message}"
    );
}

/// Require the error from formula lowering, before conversion sees the tree.
fn assert_refused_by_lowering(nodes: &str, error: impl std::fmt::Display) {
    let message = error.to_string();
    assert!(
        message.contains(&format!(
            "the formula of `deep` expands to {nodes} nodes; the limit is 99,995; split it into named rules"
        )),
        "expected the lowering to refuse it, got: {message}"
    );
}

#[test]
fn json_bounds_declared_names_and_inferred_input_slots() {
    for bytes in [1024, 1025] {
        for kind in ["relation", "rule", "input", "input slot", "input id"] {
            let name = "x".repeat(bytes);
            let mut program = json!({
                "derived": [{"name":"d", "entity":"Household", "dtype":"integer",
                    "semantics":"scalar", "expr":{"kind":"input", "name":"x"}}],
            });
            match kind {
                "relation" => program["relations"] = json!([{"name":name, "arity":2}]),
                "rule" => program["derived"][0]["name"] = json!(name),
                "input" => {
                    program["input_declarations"] = json!([{
                        "input":name, "election":{"actor":"Person","provision":"us/statutes/1"}
                    }])
                }
                "input id" => {
                    program["derived"][0]["id"] = json!("us/statutes/example#d");
                    let prefix = "us/statutes/example#input.";
                    program["derived"][0]["expr"]["name"] = json!(&name[prefix.len()..]);
                }
                _ => program["derived"][0]["expr"]["name"] = json!(name),
            }
            let spec: ProgramSpec = serde_json::from_value(program).unwrap();
            let result = spec.check_expressions();
            if bytes == 1024 {
                result.unwrap();
            } else {
                let message = result.unwrap_err().to_string();
                assert!(
                    message.contains(kind) && message.contains("1024"),
                    "{message}"
                );
            }
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config { failure_persistence: None, ..Default::default() })]

    #[test]
    fn name_errors_stop_at_a_utf8_boundary(ascii in 60usize..68, extra in 0usize..16) {
        let name = format!("{}💡{}", "a".repeat(ascii), "z".repeat(960 + extra));
        let spec: ProgramSpec = serde_json::from_value(json!({
            "relations": [{"name":name, "arity":2}]
        })).unwrap();
        let result = spec.check_expressions();
        proptest::prop_assert_eq!(result.is_ok(), name.len() <= 1024);
        if let Err(error) = result {
            let end = (0..=64).rev().find(|&i| name.is_char_boundary(i)).unwrap();
            let message = error.to_string();
            proptest::prop_assert!(message.contains(&name[..end]));
            proptest::prop_assert!(!message.contains(&name[..end + name[end..].chars().next().unwrap().len_utf8()]));
        }
    }
}

fn period() -> Value {
    json!({"period_kind": "month", "start": "2026-01-01", "end": "2026-01-31"})
}

/// `deep`'s answer for household `h1` with `input` set, read from JSON text.
fn answer(mode: &str, program: &Value, input: (&str, Value)) -> Result<Value, String> {
    let request = json!({
        "mode": mode,
        "program": program,
        "dataset": {"inputs": [{
            "name": input.0, "entity": "Household", "entity_id": "h1",
            "interval": {"start": "2026-01-01", "end": "2026-01-31"}, "value": input.1,
        }], "relations": []},
        "queries": [{"entity_id": "h1", "period": period(), "outputs": ["deep"]}],
    })
    .to_string();
    let request = ExecutionRequest::from_json_str(&request).map_err(|error| error.to_string())?;
    let response = execute_request(request).map_err(|error| error.to_string())?;
    let output = serde_json::to_value(&response.results[0].outputs["deep"]).expect("serializes");
    Ok(output
        .get("value")
        .or_else(|| output.get("outcome"))
        .cloned()
        .expect("a value or an outcome"))
}

/// Each binary `exactly_one` copies the preceding expression twice. A
/// chain can pass the depth check and still exceed the node budget.
fn formula_exactly_one_40_deep() {
    let mut formula = "flag".to_string();
    for _ in 0..40 {
        formula = format!("exactly_one({formula}, flag)");
    }
    assert_refused_by_lowering(
        "15,393,162,788,853",
        CompiledProgramArtifact::from_rulespec_str(&rulespec("Judgment", &formula))
            .expect_err("refused"),
    );
}

/// Binary `exactly_one` wrappers around a reference at the JSON program's
/// expression depth limit. Refuse expansion at each entry point below.
fn json_exactly_one_131_deep() {
    let leaf = json!({"kind": "derived", "name": "x"});
    let mut expr = leaf.clone();
    for _ in 1..131 {
        expr = json!({"kind": "exactly_one", "items": [expr, leaf]});
    }
    let program = json!({"derived": [{
        "name": "deep", "entity": "Household", "dtype": "judgment", "unit": null,
        "semantics": "judgment", "expr": expr,
    }, {
        "name": "x", "entity": "Household", "dtype": "judgment", "unit": null,
        "semantics": "judgment",
        "expr": {"kind": "comparison", "left": {"kind": "input", "name": "flag"}, "op": "eq",
                 "right": {"kind": "literal", "value": {"kind": "bool", "value": true}}},
    }]});
    for mode in ["explain", "fast"] {
        assert_too_large(
            answer(
                mode,
                &program,
                ("flag", json!({"kind": "bool", "value": true})),
            )
            .expect_err("refused"),
            mode,
        );
    }
    let spec: ProgramSpec = serde_json::from_value(program.clone()).expect("program deserializes");
    assert_too_large(spec.to_program().expect_err("refused"), "to_program");
    assert_too_large(
        CompiledProgramArtifact::compile(spec).expect_err("refused"),
        "compile",
    );
    let base = CompiledProgramArtifact::from_rulespec_str(&rulespec("Judgment", "flag"))
        .expect("the base artifact compiles");
    let mut artifact = serde_json::to_value(&base).expect("artifact serializes");
    artifact["program"]["derived"] = program["derived"].clone();
    assert_too_large(
        CompiledProgramArtifact::from_json_str(&artifact.to_string()).expect_err("refused"),
        "artifact",
    );
}

// Eleven binary gates copy the first comparison 2,048 times. Keep a final
// comparison outside the gates to vary the total by a single UTF-8 byte.
fn expanded_text() {
    let comparison = |text: &str| {
        json!({
            "kind": "comparison", "op": "eq",
            "left": {"kind": "literal", "value": {"kind": "text", "value": text}},
            "right": {"kind": "literal", "value": {"kind": "text", "value": ""}},
        })
    };
    let program = |text: &str, tail: usize| -> ProgramSpec {
        let mut expr = comparison(text);
        for _ in 0..11 {
            expr = json!({"kind": "exactly_one", "items": [expr, comparison("")]});
        }
        serde_json::from_value(json!({"derived": [{
            "name": "deep", "entity": "Household", "dtype": "judgment",
            "semantics": "judgment", "expr": {
                "kind": "and", "items": [expr, comparison(&"x".repeat(tail))],
            },
        }]}))
        .expect("program deserializes")
    };
    let refused = |spec: ProgramSpec, bytes: &str| {
        let error = spec.to_program().expect_err("oversized text").to_string();
        assert_eq!(
            error,
            format!(
                "the expression of derived rule `deep` expands to {bytes} payload bytes; the limit is 6,400,000"
            )
        );
    };
    // Expanding this one literal would exceed the RSS threshold.
    refused(program(&"x".repeat(1024 * 1024), 0), "2,147,483,648");
    let text = "é".repeat(1562);
    assert_eq!(text.len() * 2048 + 2048, 6_400_000);
    for tail in [2047, 2048] {
        CompiledProgramArtifact::compile(program(&text, tail)).expect("within the byte limit");
    }
    refused(program(&text, 2049), "6,400,001");
}

fn match_text() {
    let refused = |dtype: &str, formula: &str, bytes: &str| {
        let error = CompiledProgramArtifact::from_rulespec_str(&rulespec(dtype, formula))
            .expect_err("oversized match")
            .to_string();
        assert!(
            error.contains(&format!("the formula of `deep` expands to {bytes} payload bytes; the limit is 6,400,000; split it into named rules")),
            "{error}"
        );
    };
    // Each concrete arm copies the subject. The outer wildcard discards
    // the entire expansion, so a check after lowering would miss it.
    let mut subject = format!("'{}'", "x".repeat(1024 * 1024));
    for _ in 0..11 {
        subject = format!("(match {subject}: 'a' => 'a' 'b' => 'b' _ => '')");
    }
    refused(
        "Integer",
        &format!("match {subject}: _ => 0"),
        "2,147,491,836",
    );

    // Without a wildcard both subject and pattern occur in the comparison
    // and fallback. Use binary gates to reach the limit from a short formula.
    let pattern = "é".repeat(1561);
    let mut gate = format!("(match 'xx': '{pattern}' => 1) == 1");
    for _ in 0..10 {
        gate = format!("exactly_one({gate}, false)");
    }
    assert_eq!(2 * (2 + pattern.len()) * 1024 + 2048, 6_400_000);
    let formula = |tail| format!("{gate} and '{}' == ''", "x".repeat(tail));
    for tail in [2047, 2048] {
        CompiledProgramArtifact::from_rulespec_str(&rulespec("Judgment", &formula(tail)))
            .expect("within the byte limit");
    }
    refused("Judgment", &formula(2049), "6,400,001");
}

/// Each level has ten concrete arms and a wildcard. Lowering must refuse
/// before copying the subject into the comparisons.
fn formula_match_subjects_nested() {
    let arms = (1..=10)
        .map(|arm| format!(" {arm} => {arm}"))
        .collect::<String>();
    let mut formula = "x".to_string();
    for _ in 0..8 {
        formula = format!("(match {formula}:{arms} _ => 0)");
    }
    assert_refused_by_lowering(
        "555,555,551",
        CompiledProgramArtifact::from_rulespec_str(&rulespec("Integer", &formula))
            .expect_err("refused"),
    );
}

/// The separate predicate lowering path must also name the relation and
/// refuse the expansion before copying the subject.
fn predicate_match_subjects_nested() {
    let arms = (1..=10)
        .map(|arm| format!(" {arm} => {arm}"))
        .collect::<String>();
    let mut subject = "age".to_string();
    for _ in 0..8 {
        subject = format!("(match {subject}:{arms} _ => 0)");
    }
    let module = format!(
        r#"format: rulespec/v1
rules:
  - name: member_of_household
    kind: data_relation
    data_relation:
      arity: 2
      arguments: [Person, Household]
  - name: snap_unit
    kind: derived_relation
    derived_relation:
      arity: 2
      source_relation: member_of_household
    versions:
      - effective_from: 2026-01-01
        formula: "{subject} > 1"
  - name: deep
    kind: derived
    entity: Household
    dtype: Integer
    versions:
      - effective_from: 2026-01-01
        formula: len(snap_unit)
"#
    );
    let error = CompiledProgramArtifact::from_rulespec_str(&module)
        .expect_err("refused")
        .to_string();
    assert!(
        error.contains(
            "the formula of `snap_unit` expands to 555,555,553 nodes; the limit is 99,995"
        ),
        "expected the lowering to refuse the predicate, got: {error}"
    );
}

/// `max(x, x, ...)` of `n` operands is `n + 1` nodes: at the formula bound
/// it compiles and answers, pinned or not, and one node past it is refused.
fn formula_at_the_size_bound() {
    let max_of = |operands: u64| {
        let operands = usize::try_from(operands).expect("fits");
        format!("max({})", vec!["x"; operands].join(", "))
    };
    assert_eq!(MAX_EXPRESSION_SIZE, 100_000);
    assert_eq!(MAX_FORMULA_SIZE, 99_995);
    assert_eq!(MAX_FORMULA_SIZE + PIN_NODES, MAX_EXPRESSION_SIZE);
    let at_bound = CompiledProgramArtifact::from_rulespec_str(&rulespec(
        "Integer",
        &max_of(MAX_FORMULA_SIZE - 1),
    ))
    .expect("a formula at the bound compiles");
    // A request that pins the rule: the pin adds `PIN_NODES`, which brings
    // the rule to exactly the program bound, and the pinned value answers.
    for mode in ["explain", "fast"] {
        let request: CompiledExecutionRequest = serde_json::from_value(json!({
            "mode": mode,
            "dataset": {"inputs": [{
                "name": "x", "entity": "Household", "entity_id": "h1",
                "interval": {"start": "2026-01-01", "end": "2026-01-31"},
                "value": {"kind": "integer", "value": 3},
            }], "relations": []},
            "queries": [{"entity_id": "h1", "period": period(), "outputs": ["deep"]}],
            "pins": [{"rule": "deep", "value": {"kind": "integer", "value": 7}}],
        }))
        .expect("request deserializes");
        let response = execute_compiled_request(at_bound.clone(), request)
            .unwrap_or_else(|error| panic!("{mode}: a pinned rule at the bound runs: {error}"));
        let output =
            serde_json::to_value(&response.results[0].outputs["deep"]).expect("serializes");
        assert_eq!(
            output["value"],
            json!({"kind": "integer", "value": 7}),
            "{mode}"
        );
    }
    let program = serde_json::to_value(&at_bound.program).expect("program serializes");
    for mode in ["explain", "fast"] {
        assert_eq!(
            answer(
                mode,
                &program,
                ("x", json!({"kind": "integer", "value": 3}))
            ),
            Ok(json!({"kind": "decimal", "value": "3"})),
            "{mode}"
        );
    }
    assert_refused_by_lowering(
        "99,996",
        CompiledProgramArtifact::from_rulespec_str(&rulespec("Integer", &max_of(MAX_FORMULA_SIZE)))
            .expect_err("one node past the bound is refused"),
    );
}

/// `exactly_one` of `n` inputs is `1 + n² + 3n²` nodes once converted: 158
/// operands are within the bound and answer, 159 are refused.
fn exactly_one_near_the_size_bound() {
    let exactly_one =
        |operands: usize| format!("exactly_one({})", vec!["flag"; operands].join(", "));
    let within =
        CompiledProgramArtifact::from_rulespec_str(&rulespec("Judgment", &exactly_one(158)))
            .expect("158 operands compile");
    let program = serde_json::to_value(&within.program).expect("program serializes");
    for mode in ["explain", "fast"] {
        assert_eq!(
            answer(
                mode,
                &program,
                ("flag", json!({"kind": "bool", "value": true}))
            ),
            Ok(json!("not_holds")),
            "{mode}"
        );
    }
    assert_refused_by_lowering(
        "101,125",
        CompiledProgramArtifact::from_rulespec_str(&rulespec("Judgment", &exactly_one(159)))
            .expect_err("159 operands are refused"),
    );
}

/// Every nested subject has two concrete arms and a wildcard. The outer
/// wildcard keeps only its result, but lowering still checks its subject.
fn formula_match_with_only_a_wildcard() {
    let mut subject = "x".to_string();
    for _ in 0..40 {
        subject = format!("(match {subject}: 0 => 0 1 => 0 _ => 0)");
    }
    assert_refused_by_lowering(
        "10,995,116,277,752",
        CompiledProgramArtifact::from_rulespec_str(&rulespec(
            "Integer",
            &format!("match {subject}: _ => 0"),
        ))
        .expect_err("refused"),
    );
}

/// `match x: 0 => (match x: 0 => (... 1))`, 40 deep and without `_`, for a
/// household and for each of its members, and over a household's lifetime
/// with a sum over the years innermost.
const FALLBACKS_IN_LAST_ARMS: &str = r#"
format: rulespec/v1
rules:
  - name: member_of_household
    kind: data_relation
    data_relation:
      arity: 2
      arguments: [Person, Household]
  - name: deep
    kind: derived
    entity: Household
    dtype: Integer
    versions:
      - effective_from: 2026-01-01
        formula: "NESTED"
  - name: member_deep
    kind: derived
    entity: Person
    dtype: Integer
    versions:
      - effective_from: 2026-01-01
        formula: "NESTED"
  - name: members_deep
    kind: derived
    entity: Household
    dtype: Integer
    versions:
      - effective_from: 2026-01-01
        formula: sum(member_of_household.member_deep)
  - name: lifetime_deep
    kind: derived
    entity: Household
    dtype: Integer
    period: Year
    versions:
      - effective_from: 2020-01-01
        formula: "LIFETIME"
"#;

/// A fallback needs the last arm's dtype even for an empty row selection.
/// Check nested fallbacks for household rows, related rows and a lifetime.
/// The lifetime chain ends in a reduction instead of a literal.
fn dense_match_fallbacks_in_last_arms() {
    let nest = |innermost: &str| {
        let mut nested = innermost.to_string();
        for _ in 0..40 {
            nested = format!("match x: 0 => ({nested})");
        }
        nested
    };
    let artifact = CompiledProgramArtifact::from_rulespec_str(
        &FALLBACKS_IN_LAST_ARMS
            .replace("NESTED", &nest("1"))
            .replace("LIFETIME", &nest("sum_over_periods(e)")),
    )
    .expect("the module compiles");
    let (dense, visits) = count_visits(|| {
        DenseCompiledProgram::from_artifact(&artifact, Some("Household")).expect("dense compiles")
    });
    // Bound total root compiler visits, including the sum in members_deep.
    // The counter does not instrument compilation of the related expression.
    assert!(visits <= 3 * 281, "dense compiled {visits} nodes");

    let period = Period {
        kind: PeriodKind::Month,
        start: chrono::NaiveDate::from_ymd_opt(2026, 1, 1).expect("date"),
        end: chrono::NaiveDate::from_ymd_opt(2026, 1, 31).expect("date"),
    };
    // Two households, the first with two members.
    let batch = |household_x: [i64; 2], member_x: [i64; 3]| DenseBatchSpec {
        row_count: 2,
        inputs: HashMap::from([
            ("x".to_string(), DenseColumn::Integer(household_x.to_vec())),
            ("e".to_string(), DenseColumn::Integer(vec![5, 7])),
        ]),
        relations: HashMap::from([(
            DenseRelationKey {
                name: "member_of_household".to_string(),
                current_slot: 1,
                related_slot: 0,
            },
            DenseRelationBatchSpec {
                offsets: vec![0, 2, 3],
                inputs: HashMap::from([("x".to_string(), DenseColumn::Integer(member_x.to_vec()))]),
                ..Default::default()
            },
        )]),
    };
    let outputs = ["deep".to_string(), "members_deep".to_string()];
    let (result, visits) =
        count_visits(|| dense.execute(&period, batch([0, 0], [0, 0, 0]), &outputs));
    let result = result.expect("every row reaches the innermost arm");
    // Aggregate visit ceiling for the household batch. Related evaluation
    // is covered by its results and the child limits.
    assert!(visits <= 281 * 41, "dense evaluated {visits} nodes");
    let integers = |result: &DenseExecutionResult, name: &str| match &result.outputs[name] {
        DenseOutputValue::Scalar(DenseColumn::Integer(values)) => values.clone(),
        DenseOutputValue::Scalar(DenseColumn::Decimal(values)) => values
            .iter()
            .map(|value| i64::try_from(*value).expect("integral"))
            .collect(),
        other => panic!("{name}: {other:?}"),
    };
    assert_eq!(integers(&result, "deep"), vec![1, 1]);
    assert_eq!(integers(&result, "members_deep"), vec![2, 1]);

    // Over two years, `e` summed innermost: 5 and 7 each year.
    let year = |year: i32| Period {
        kind: PeriodKind::TaxYear,
        start: chrono::NaiveDate::from_ymd_opt(year, 1, 1).expect("date"),
        end: chrono::NaiveDate::from_ymd_opt(year, 12, 31).expect("date"),
    };
    let years = [year(2024), year(2025)];
    let lifetime = ["lifetime_deep".to_string()];
    let (result, visits) = count_visits(|| {
        dense.execute_lifetime(
            &years,
            vec![batch([0, 0], [0, 0, 0]), batch([0, 0], [0, 0, 0])],
            &lifetime,
        )
    });
    let result = result.expect("every year reaches the innermost arm");
    assert!(
        visits <= 281 * 41,
        "dense evaluated {visits} nodes over a lifetime"
    );
    assert_eq!(integers(&result, "lifetime_deep"), vec![10, 14]);
    let lifetime_error = dense
        .execute_lifetime(
            &years,
            vec![batch([0, 1], [0, 0, 0]), batch([0, 1], [0, 0, 0])],
            &lifetime,
        )
        .expect_err("dense fails the uncovered household's lifetime")
        .to_string();
    assert!(
        lifetime_error.contains("`lifetime_deep` covers `x` = 1"),
        "{lifetime_error}"
    );

    // Compare the household error with explain. For member and lifetime
    // errors, check the rule name and the uncovered value directly.
    let program = serde_json::to_value(&artifact.program).expect("program serializes");
    let explained = answer(
        "explain",
        &program,
        ("x", json!({"kind": "integer", "value": 1})),
    )
    .expect_err("explain fails the uncovered household");
    let dense_error = dense
        .execute(&period, batch([1, 0], [0, 0, 0]), &["deep".to_string()])
        .expect_err("dense fails the uncovered household")
        .to_string();
    assert!(
        explained.contains(&dense_error),
        "dense: {dense_error}\nexplain: {explained}"
    );
    assert!(
        dense_error.contains("`deep` covers `x` = 1"),
        "{dense_error}"
    );
    let member_error = dense
        .execute(
            &period,
            batch([0, 0], [0, 1, 0]),
            &["members_deep".to_string()],
        )
        .expect_err("dense fails the household of the uncovered member")
        .to_string();
    assert!(
        member_error.contains("`member_deep` covers `x` = 1"),
        "{member_error}"
    );
}

#[test]
fn a_formula_of_nested_exactly_one_is_refused() {
    in_capped_child("formula_exactly_one_40_deep");
}

#[test]
fn a_program_of_nested_exactly_one_is_refused_wherever_it_enters() {
    in_capped_child("json_exactly_one_131_deep");
}

#[test]
fn exactly_one_counts_expanded_text_to_the_byte() {
    in_capped_child("expanded_text");
}

#[test]
fn match_counts_text_before_lowering_even_in_dropped_subjects() {
    in_capped_child("match_text");
}

#[test]
fn a_formula_of_nested_match_subjects_is_refused() {
    in_capped_child("formula_match_subjects_nested");
}

#[test]
fn a_derived_relation_predicate_of_nested_match_subjects_is_refused() {
    in_capped_child("predicate_match_subjects_nested");
}

#[test]
fn a_formula_at_the_size_bound_answers_and_one_node_past_it_is_refused() {
    in_capped_child("formula_at_the_size_bound");
}

#[test]
fn exactly_one_near_the_size_bound_answers_and_one_operand_more_is_refused() {
    in_capped_child("exactly_one_near_the_size_bound");
}

#[test]
fn a_match_with_only_a_wildcard_is_refused_for_the_subject_it_would_drop() {
    in_capped_child("formula_match_with_only_a_wildcard");
}

#[test]
fn dense_compiles_match_fallbacks_in_last_arms_once() {
    in_capped_child("dense_match_fallbacks_in_last_arms");
}

/// Whether process `pid` still exists, as `ps` sees it.
fn is_running(pid: u32) -> bool {
    Command::new("ps")
        .args(["-p", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// A child whose memory cannot be read is stopped, at once, and reported:
/// not left to run unmeasured.
#[test]
fn a_child_whose_memory_cannot_be_read_is_stopped() {
    if std::env::var(CASE).as_deref() == Ok("unread") {
        std::thread::sleep(TIMEOUT);
        return;
    }
    let child = AtomicU32::new(0);
    let started = Instant::now();
    let outcome = std::panic::catch_unwind(|| {
        run_capped_reading(
            "a_child_whose_memory_cannot_be_read_is_stopped",
            "unread",
            |pid| {
                child.store(pid, Ordering::SeqCst);
                Err("no reading".to_string())
            },
        );
    });
    let pid = child.load(Ordering::SeqCst);
    assert_ne!(pid, 0, "the child was never read");
    if is_running(pid) {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        panic!("the unmeasured child {pid} was left running");
    }
    let message = outcome
        .expect_err("the unmeasured child is stopped")
        .downcast::<String>()
        .map(|message| *message)
        .unwrap_or_default();
    assert!(
        message.contains("could not have its memory read: no reading"),
        "{message}"
    );
    assert!(
        started.elapsed() < TIMEOUT / 2,
        "stopped only after {:?}",
        started.elapsed()
    );
}

/// The deadline applies both to a reader that keeps running and to one
/// that leaves stdout open in a descendant.
#[test]
fn a_memory_read_that_does_not_finish_times_out() {
    for script in ["sleep 30 & echo 1", "sleep 30"] {
        let started = Instant::now();
        let error = read_size("sh", &["-c", script]).expect_err("the read times out");
        let took = started.elapsed();
        assert!(
            error.contains("did not answer within"),
            "`{script}`: {error}"
        );
        assert!(
            took >= READ_TIMEOUT && took < READ_TIMEOUT * 3,
            "`{script}` took {took:?}"
        );
    }
    assert_eq!(read_size("sh", &["-c", "echo 42"]), Ok(42));
    assert!(read_size("sh", &["-c", "echo many"]).is_err());
    assert!(read_size("sh", &["-c", "exit 3"]).is_err());
}

/// The cap works: a child that allocates past it is stopped and reported.
#[test]
fn a_child_that_grows_past_the_cap_is_stopped() {
    if std::env::var(CASE).as_deref() == Ok("grow") {
        let mut hoard: Vec<Vec<u8>> = Vec::new();
        loop {
            hoard.push(vec![1u8; 64 * 1024 * 1024]);
        }
    }
    let outcome = std::panic::catch_unwind(|| {
        run_capped("a_child_that_grows_past_the_cap_is_stopped", "grow");
    });
    let message = outcome
        .expect_err("the growing child is stopped")
        .downcast::<String>()
        .map(|message| *message)
        .unwrap_or_default();
    assert!(
        message.contains(&format!("grew past {CAP_MIB} MiB")),
        "{message}"
    );
}
