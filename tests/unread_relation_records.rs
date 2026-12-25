//! Relation records under a name the evaluated rules do not read (#118).

use axiom_rules_engine::api::execute_request;
use serde_json::{Value, json};

/// Two relations of one short name. The rules under test read the first.
const READ: &str = "us:policies/a#relation.member";
const OTHER: &str = "us:policies/b#relation.member";

fn relation(name: &str, slot_entities: &[&str]) -> Value {
    json!({"name": name, "arity": 2, "slot_entities": slot_entities})
}

fn count(relation: &str) -> Value {
    json!({"kind": "count_related", "relation": relation, "current_slot": 1, "related_slot": 0})
}

fn integer(value: i64) -> Value {
    json!({"kind": "literal", "value": {"kind": "integer", "value": value}})
}

fn always() -> Value {
    json!({"kind": "comparison", "left": integer(1), "op": "eq", "right": integer(1)})
}

/// `extra`, `READ`, `OTHER` and `roster`, with one Household rule, `answer`.
fn program(extra: Vec<Value>, expr: Value) -> Value {
    let kinds = ["Person", "Household"];
    let mut relations = extra;
    relations.extend([READ, OTHER, "roster"].map(|name| relation(name, &kinds)));
    json!({"relations": relations, "derived": [
        {"name": "answer", "entity": "Household", "dtype": "integer", "semantics": "scalar", "expr": expr},
        {"name": "age", "entity": "Person", "dtype": "integer", "semantics": "scalar", "expr": integer(9)},
        {"name": "own", "entity": "TaxUnit", "dtype": "integer", "semantics": "scalar",
            "expr": {"kind": "input", "name": "own"}},
    ]})
}

fn record(relation: &str, tuple: [&str; 2]) -> Value {
    json!({"name": relation, "tuple": tuple,
        "interval": {"start": "2026-01-01", "end": "2026-02-01"}})
}

/// `answer` for `h1` in January 2026 and the relations reported unread, which
/// explain and fast must agree on. The dataset uses `h1` for a tax unit too, so
/// binding does not know its kind.
fn run(program: &Value, records: &[Value], binding: &str) -> Result<(Value, Value), String> {
    let interval = json!({"start": "2026-01-01", "end": "2026-02-01"});
    let inputs = ["TaxUnit", "Household"].map(|entity| {
        json!({"name": "own", "entity": entity, "entity_id": "h1", "interval": interval,
            "value": {"kind": "integer", "value": 1}})
    });
    let [explain, fast] = ["explain", "fast"].map(|mode| {
        let request = json!({"mode": mode, "relation_binding": binding, "program": program,
            "dataset": {"relations": records, "inputs": inputs},
            "queries": [{"entity_id": "h1", "outputs": ["answer"], "period":
                {"period_kind": "month", "start": "2026-01-01", "end": "2026-02-01"}}]});
        let response = execute_request(serde_json::from_value(request).expect("a request"))
            .map_err(|error| error.to_string())?;
        let response = serde_json::to_value(response).expect("a response");
        assert_eq!(response["metadata"]["actual_mode"], mode);
        let value = response["results"][0]["outputs"]["answer"]["value"]["value"].clone();
        Ok((value, response["metadata"]["unread_relations"].clone()))
    });
    assert_eq!(explain, fast);
    explain
}

fn assert_refused(program: &Value, records: &[Value], names: [&str; 2]) {
    let error = run(program, records, "strict").expect_err("the name is wrong");
    for name in names {
        assert!(error.contains(&format!("`{name}`")), "{error}");
    }
}

#[test]
fn records_under_another_relations_name_are_refused() {
    let program = program(vec![], count(READ));
    let (right, wrong) = (record(READ, ["p1", "h1"]), record(OTHER, ["p1", "h1"]));
    assert_refused(&program, &[wrong.clone()], [READ, OTHER]);
    // Lenient binding answers as every request did before.
    let empty = Ok((json!(0), json!([OTHER])));
    assert_eq!(run(&program, &[wrong.clone()], "lenient"), empty);
    // The right name, both names and no records answer. Records that nothing
    // reads are reported, and a response that has none leaves the key out.
    for (records, value, unread) in [
        (vec![right.clone()], 1, Value::Null),
        (vec![right, wrong], 1, json!([OTHER])),
        (vec![], 0, Value::Null),
    ] {
        assert_eq!(
            run(&program, &records, "strict"),
            Ok((json!(value), unread))
        );
    }
}

#[test]
fn a_record_that_would_not_match_refuses_nothing() {
    let mut past = record(OTHER, ["p1", "h1"]);
    past["interval"] = json!({"start": "2025-01-01", "end": "2026-01-01"});
    // A record under the name the rule reads shows that the caller knows it,
    // so `h1` has no member there.
    let known = vec![record(READ, ["p2", "h2"]), record(OTHER, ["p1", "h1"])];
    for records in [vec![record(OTHER, ["p1", "h2"])], vec![past], known] {
        let answer = run(&program(vec![], count(READ)), &records, "strict");
        assert_eq!(answer, Ok((json!(0), json!([OTHER]))));
    }
}

/// A composition root's own relation has a bare name. The other's slots can
/// stand in another order or be undeclared, but not hold other kinds.
#[test]
fn a_namesake_has_the_same_short_name_and_kinds() {
    let root = relation("tie", &["Person", "Household"]);
    let id = "us:policies/b#relation.tie";
    for (kinds, tuple, refused) in [
        (vec!["Person", "Household"], ["p1", "h1"], true),
        (vec!["Household", "Person"], ["h1", "p1"], true),
        (vec![], ["p1", "h1"], true),
        (vec!["Person", "TaxUnit"], ["p1", "h1"], false),
    ] {
        let program = program(vec![root.clone(), relation(id, &kinds)], count("tie"));
        if refused {
            assert_refused(&program, &[record(id, tuple)], ["tie", id]);
        } else {
            let answer = run(&program, &[record(id, tuple)], "strict");
            assert_eq!(answer, Ok((json!(0), json!([id]))));
        }
    }
}

/// Evaluation does not reach the read, so a dataset without its records is
/// not refused for them.
#[test]
fn a_branch_or_version_that_is_not_evaluated_refuses_nothing() {
    let branch = json!({"kind": "if", "condition": always(),
        "then_expr": count(OTHER), "else_expr": count(READ)});
    let mut versions = program(vec![], count(OTHER));
    versions["derived"][0]["versions"] = json!([
        {"effective_from": "2020-01-01", "semantics": "scalar", "expr": count(READ)},
        {"effective_from": "2026-01-01", "semantics": "scalar", "expr": count(OTHER)},
    ]);
    for program in [program(vec![], branch), versions] {
        let answer = run(&program, &[record(OTHER, ["p1", "h1"])], "strict");
        assert_eq!(answer, Ok((json!(1), Value::Null)));
    }
}

/// Every construct that reads tuples refuses the wrong name, and reports
/// nothing it read as unread under the right one.
#[test]
fn every_read_of_a_relation_is_checked() {
    let over = |mut fields: Value| {
        fields["relation"] = json!(READ);
        fields["current_slot"] = json!(1);
        fields["related_slot"] = json!(0);
        fields["value"] = json!({"kind": "derived", "name": "age"});
        program(vec![], fields)
    };
    let selected = |source: &str, from: Value, predicate: Value| {
        let mut derivation = json!({"current_slot": 1, "related_slot": 0,
            "slot_entities": ["Person", "Household"], "predicate": predicate});
        derivation[source] = from;
        let selected = json!({"name": "selected", "arity": 2, "derivation": derivation});
        program(vec![selected], count("selected"))
    };
    let filter = |predicate| selected("source_relation", json!("roster"), predicate);
    let step = |relation, from, to| json!({"relation": relation, "from_slot": from, "to_slot": to});
    let path = [step(READ, 1, 0), step("roster", 0, 1), step("roster", 1, 0)];
    for program in [
        over(json!({"kind": "count_related"})),
        over(json!({"kind": "sum_related"})),
        over(json!({"kind": "extreme_related", "extreme": "max"})),
        over(json!({"kind": "single_related"})),
        selected("source_relation", json!(READ), always()),
        selected("source_path", json!(path), always()),
        filter(
            json!({"kind": "relation_member", "relation": READ, "current_slot": 1, "related_slot": 0}),
        ),
        filter(
            json!({"kind": "relation_atom", "relation": READ, "terms": ["candidate", "anchor"]}),
        ),
        filter(
            json!({"kind": "exists", "relation": READ, "terms": [{"var": 0}, "anchor"],
            "variable_slot": 0, "body": always()}),
        ),
    ] {
        let records = |member| ["roster", member].map(|name| record(name, ["p1", "h1"]));
        assert_refused(&program, &records(OTHER), [READ, OTHER]);
        let (value, unread) = run(&program, &records(READ), "strict").expect("the right name");
        assert!([json!(1), json!(9), json!("9")].contains(&value), "{value}");
        // `roster` is a source or a step of `selected`, or nothing reads it.
        let read = program["relations"][0].to_string().contains("roster");
        assert_eq!(unread, if read { Value::Null } else { json!(["roster"]) });
    }
}

fn filter(source: &str, predicate: Value) -> Value {
    json!({"name":"selected","arity":2,"derivation":{"source_relation":source,"current_slot":1,"related_slot":0,"slot_entities":["Person","Household"],"predicate":predicate}})
}

fn atom_program() -> Value {
    let atom = json!({"kind":"relation_atom","relation":READ,"terms":["candidate","anchor"]});
    program(vec![filter("roster", atom)], count("selected"))
}

#[test]
fn strict_only_programs_do_not_suggest_lenient_binding() {
    let records = [record("roster", ["p1", "h1"]), record(OTHER, ["p1", "h1"])];
    let error = run(&atom_program(), &records, "strict").unwrap_err();
    assert!(
        error.contains(OTHER) && !error.contains("lenient"),
        "{error}"
    );
    assert!(
        run(&atom_program(), &records, "lenient")
            .unwrap_err()
            .contains("lenient_binding_with_relation_roles")
    );
    assert!(
        run(&program(vec![], count(READ)), &records, "strict")
            .unwrap_err()
            .contains("lenient")
    );
}

#[test]
fn repeated_kinds_consume_distinct_positions() {
    let mut spec = program(vec![], count(READ));
    for i in [0, 1] {
        spec["relations"][i]["slot_entities"] = json!(["Household", "Household"]);
    }
    assert_refused(&spec, &[record(OTHER, ["h2", "h1"])], [READ, OTHER]);
}

#[test]
fn undeclared_kinds_still_require_equal_arity() {
    let mut spec = program(vec![], count(READ));
    spec["relations"][1] = json!({"name":OTHER,"arity":3});
    let mut tuple = record(OTHER, ["p1", "h1"]);
    tuple["tuple"] = json!(["p1", "h1", "p2"]);
    assert_eq!(
        run(&spec, &[tuple], "strict"),
        Ok((json!(0), json!([OTHER])))
    );
}

#[test]
fn raw_names_are_whole_unless_the_module_target_is_legal() {
    let raw = "nonsense#relation.member";
    let spec = program(vec![relation(raw, &["Person", "Household"])], count(READ));
    assert_eq!(
        run(&spec, &[record(raw, ["p1", "h1"])], "strict"),
        Ok((json!(0), json!([raw])))
    );
}
