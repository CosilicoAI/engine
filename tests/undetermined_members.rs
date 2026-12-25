//! A member output says which members it cannot decide, and why (#220). It
//! used to leave them out, so a household with an unanswered question read as
//! a smaller one.

use axiom_rules_engine::api::{CompiledExecutionRequest, execute_compiled_request};
use axiom_rules_engine::compile::CompiledProgramArtifact as Artifact;
use axiom_rules_engine::source::{ModuleSource, SourceError};
use serde_json::{Value, json};

const MODULE: &str = "us:policies/example/unit";
const TEXT: &str = "
format: rulespec/v1
inputs:
  - {name: refused, entity: Household, dtype: Boolean}
rules:
  - {name: person_income, kind: derived, entity: Person, dtype: Integer, period: Month,
     effective_from: 2026-01-01, formula: pay}
  - {name: tax_income, kind: derived, entity: TaxUnit, dtype: Integer, period: Month,
     effective_from: 2026-01-01, formula: pay}
  - {name: total, kind: derived, entity: Person, dtype: Integer, period: Month,
     effective_from: 2026-01-01, formula: sum(decision.base)}
  - {name: decision, kind: data_relation,
     data_relation: {arity: 2, arguments: [Person, Household]}}
  - {name: projected, kind: derived, entity: Person, dtype: Boolean, period: Month,
     effective_from: 2026-01-01, formula: 'only_related(decision, refused)'}
  - {name: most, kind: derived, entity: Person, dtype: Integer, period: Month,
     effective_from: 2026-01-01, formula: max(decision.base)}
  - {name: willing_home, kind: derived_relation, derived_relation: {arity: 2,
     source_relation: decision, slot_entities: [Person, Household], current_slot: 0,
     related_slot: 1}, versions: [{effective_from: 2026-01-01, formula: not refused}]}
  - {name: willing_base, kind: derived, entity: Person, dtype: Integer, period: Month,
     effective_from: 2026-01-01, formula: only(willing_home.base)}
  - {name: member_of_household, kind: data_relation,
     data_relation: {arity: 2, arguments: [Person, Household]}}
  - {name: in_unit, kind: derived, entity: Person, dtype: Judgment, period: Month,
     effective_from: 2026-01-01, formula: prepares_meals_with_household}
  - {name: share, kind: derived, entity: Person, dtype: Decimal, period: Month,
     effective_from: 2026-01-01, formula: income / 2}
  - {name: unit, kind: derived_relation, derived_relation: {arity: 2,
     source_relation: member_of_household, entity: Unit, member_relation: members},
     versions: [{effective_from: 2026-01-01, formula: in_unit}]}
  - {name: unit_size, kind: derived, entity: Unit, dtype: Integer, period: Month,
     effective_from: 2026-01-01, formula: len(members)}
  - {name: bedrooms_each, kind: derived, entity: Household, dtype: Decimal, period: Month,
     effective_from: 2026-01-01, formula: bedrooms}
  - {name: filers, kind: derived, entity: TaxUnit, dtype: Integer, period: Month,
     effective_from: 2026-01-01, formula: filer_count}
";

struct Module;

impl ModuleSource for Module {
    fn load(&self, target: &str) -> Result<Option<String>, SourceError> {
        Ok((target == MODULE).then(|| TEXT.to_string()))
    }
}

fn fact(name: &str, entity: &str, entity_id: &str, value: Value) -> Value {
    json!({"name": format!("{MODULE}#input.{name}"), "entity": entity, "entity_id": entity_id,
        "interval": {"start": "2026-01-01", "end": "2026-02-01"}, "value": value})
}

fn answer(person: &str, yes: bool) -> Value {
    let value = json!({"kind": "bool", "value": yes});
    fact("prepares_meals_with_household", "Person", person, value)
}

/// The result of asking `outputs` at `h1`, which has members `p1`, `p2` and
/// `p3`. Fast must give the same one.
fn ask(facts: &[Value], outputs: &[&str]) -> Result<Value, String> {
    let interval = json!({"start": "2026-01-01", "end": "2026-02-01"});
    let relations = ["p1", "p2", "p3"]
        .map(|person| json!({"name": format!("{MODULE}#relation.member_of_household"), "tuple": [person, "h1"], "interval": interval}));
    run(facts, &relations, outputs)
}

fn decision(person: &str, household: &str) -> Value {
    json!({"name": format!("{MODULE}#relation.decision"), "tuple": [person, household],
        "interval": {"start": "2026-01-01", "end": "2026-02-01"}})
}

fn run(facts: &[Value], relations: &[Value], outputs: &[&str]) -> Result<Value, String> {
    run_with_binding(facts, relations, outputs, "strict")
}

fn run_with_binding(
    facts: &[Value],
    relations: &[Value],
    outputs: &[&str],
    binding: &str,
) -> Result<Value, String> {
    let mut inputs = vec![fact(
        "bedrooms",
        "Household",
        "h1",
        json!({"kind": "integer", "value": 2}),
    )];
    inputs.extend(facts.iter().cloned());
    let outputs = outputs
        .iter()
        .map(|name| format!("{MODULE}#{name}"))
        .collect::<Vec<_>>();
    let [explain, fast] = ["explain", "fast"].map(|mode| {
        let artifact = Artifact::from_rulespec_with_source(MODULE, &Module).unwrap();
        let request = json!({"relation_binding":binding, "mode": mode, "dataset": {"inputs": inputs, "relations": relations},
            "queries": [{"entity_id": "h1", "outputs": outputs, "period":
                {"period_kind": "month", "start": "2026-01-01", "end": "2026-02-01"}}]});
        let request: CompiledExecutionRequest = serde_json::from_value(request).unwrap();
        let response = execute_compiled_request(artifact, request).map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(&response.results[0]).unwrap())
    });
    assert_eq!(explain, fast);
    explain
}

#[test]
fn an_undecided_member_is_shown_with_the_fact_it_lacks() {
    let result = ask(&[answer("p1", true), answer("p2", false)], &["in_unit"]).unwrap();
    let id = format!("{MODULE}#in_unit");
    let node = |person: &str, outcome: &str| {
        json!({"kind": "judgment", "name": "in_unit", "id": id, "entity_id": person,
            "unit": null, "outcome": outcome, "dependencies": [],
            "executed_expression": "(input(\"prepares_meals_with_household\") == true)"})
    };
    let mut unknown = node("p3", "undetermined");
    unknown
        .as_object_mut()
        .unwrap()
        .remove("executed_expression");
    let lacks = json!({"input": format!("{MODULE}#input.prepares_meals_with_household"),
        "entity_id": "p3", "start": "2026-01-01", "end": "2026-02-01"});
    assert_eq!(
        result,
        json!({"entity_id": "h1", "period":
                {"period_kind": "month", "start": "2026-01-01", "end": "2026-02-01"},
            "outputs": {}, "trace": {},
            "instance_trace": {&id: {"p1": node("p1", "holds"), "p2": node("p2", "not_holds"),
                "p3": unknown}},
            "undetermined_instances": {&id: {"p3": lacks}}})
    );
    // A household whose facts are all known has no such key.
    let facts = [("p1", true), ("p2", false), ("p3", true)].map(|(p, yes)| answer(p, yes));
    let result = ask(&facts, &["in_unit"]).unwrap();
    assert_eq!(result["instance_trace"][&id]["p3"], node("p3", "holds"));
    assert!(result.get("undetermined_instances").is_none());
    // Counting the unit still fails, and names the same fact.
    let error = ask(&[answer("p1", true), answer("p2", false)], &["unit_size"]).unwrap_err();
    assert!(
        error.contains("#input.prepares_meals_with_household` for entity `p3`"),
        "{error}"
    );
}

/// An amount has no undetermined value, so only the list names the member.
#[test]
fn an_amount_that_cannot_be_computed_is_listed() {
    let income = |person| {
        fact(
            "income",
            "Person",
            person,
            json!({"kind": "integer", "value": 10}),
        )
    };
    let result = ask(&[income("p1"), income("p3")], &["share"]).unwrap();
    let id = format!("{MODULE}#share");
    let members = result["instance_trace"][&id].as_object().unwrap();
    assert_eq!(members.keys().collect::<Vec<_>>(), ["p1", "p3"]);
    let lacks = &result["undetermined_instances"][&id];
    assert_eq!(lacks["p2"]["input"], format!("{MODULE}#input.income"));
    assert_eq!(lacks.as_object().unwrap().len(), 1);
}

/// `p3` is a tax unit's id too. It was in no list, though its answer is known.
#[test]
fn an_id_used_for_two_kinds_is_a_member_of_each() {
    let filers = fact(
        "filer_count",
        "TaxUnit",
        "p3",
        json!({"kind": "integer", "value": 1}),
    );
    let mut facts = ["p1", "p2", "p3"]
        .map(|person| answer(person, true))
        .to_vec();
    facts.push(filers);
    let result = ask(&facts, &["in_unit", "filers"]).unwrap();
    let members = |rule: &str| {
        let nodes = &result["instance_trace"][format!("{MODULE}#{rule}")];
        nodes
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(members("in_unit"), ["p1", "p2", "p3"]);
    assert_eq!(members("filers"), ["p3"]);
    assert!(result.get("undetermined_instances").is_none());
}

#[test]
fn historical_records_and_relations_do_not_add_members() {
    let mut person = answer("x", true);
    let mut unit = fact(
        "filer_count",
        "TaxUnit",
        "x",
        json!({"kind":"integer","value":1}),
    );
    let mut relation = decision("x", "h1");
    for record in [&mut person, &mut unit, &mut relation] {
        record["interval"] = json!({"start":"2025-01-01","end":"2025-02-01"});
    }
    let facts = [
        answer("p", true),
        person,
        unit,
        fact(
            "refused",
            "Household",
            "h1",
            json!({"kind":"bool","value":true}),
        ),
    ];
    let relations = [decision("p", "h1"), relation];
    let direct = run(&facts, &relations, &["in_unit"]).unwrap();
    assert!(direct.get("undetermined_instances").is_none(), "{direct}");
    let projected = run(&facts, &relations, &["projected"]).unwrap();
    assert_eq!(
        projected["instance_trace"][format!("{MODULE}#projected")]["p"]["value"]["value"],
        true
    );
    // Without `p`, the rule is answered at the household, as for no person.
    let alone = run(&facts[1..], &relations[1..], &["total"]).unwrap();
    let id = format!("{MODULE}#total");
    assert_eq!(alone["outputs"][&id]["value"]["value"], "0");
}

/// `p2` moves in on January 15, so no record of `p2` covers the month. The
/// records of `gone` end with December, and those of `later` start in February.
#[test]
fn a_member_who_moves_in_during_the_period_is_shown() {
    let from = |mut record: Value, start: &str, end: &str| {
        record["interval"] = json!({"start": start, "end": end});
        record
    };
    let mut facts = vec![answer("p1", true)];
    let mut relations = vec![decision("p1", "h1")];
    for (person, start, end) in [
        ("p2", "2026-01-15", "2026-02-01"),
        ("gone", "2025-01-01", "2026-01-01"),
        ("later", "2026-02-01", "2026-12-31"),
    ] {
        facts.push(from(answer(person, true), start, end));
        relations.push(from(decision(person, "h1"), start, end));
    }
    let result = run(&facts, &relations, &["in_unit", "total"]).unwrap();
    let rule = |field: &str, name: &str| result[field][format!("{MODULE}#{name}")].clone();
    let members = rule("instance_trace", "in_unit");
    assert_eq!(members["p1"]["outcome"], "holds");
    assert_eq!(members["p2"]["outcome"], "undetermined");
    assert_eq!(members.as_object().unwrap().len(), 2, "{members}");
    assert_eq!(
        rule("undetermined_instances", "in_unit"),
        json!({"p2": {"input": format!("{MODULE}#input.prepares_meals_with_household"),
            "entity_id": "p2", "start": "2026-01-01", "end": "2026-02-01"}})
    );
    // A rule that needs no fact of `p2` answers there, and `p1` lacks one.
    let totals = rule("instance_trace", "total");
    assert_eq!(totals["p2"]["value"]["value"], "0", "{totals}");
    assert_eq!(totals.as_object().unwrap().len(), 1, "{totals}");
    let lacks = rule("undetermined_instances", "total");
    assert_eq!(lacks["p1"]["entity_id"], "h1", "{lacks}");
    assert_eq!(lacks.as_object().unwrap().len(), 1, "{lacks}");
}

#[test]
fn ordinary_amount_keeps_the_missing_household_fact() {
    let result = run(&[], &[decision("p2", "k")], &["total"]).unwrap();
    let id = format!("{MODULE}#total");
    assert_eq!(result["outputs"][&id]["value"]["value"], "0");
    assert_eq!(
        result["undetermined_instances"][&id]["p2"],
        json!({
        "input":format!("{MODULE}#input.base"),"entity_id":"k",
        "start":"2026-01-01","end":"2026-02-01"})
    );
}

#[test]
fn ordinary_judgment_keeps_all_unanswered_members() {
    let mut household = answer("h1", true);
    household["entity"] = json!("Household");
    let result = ask(&[household], &["in_unit"]).unwrap();
    let id = format!("{MODULE}#in_unit");
    assert_eq!(result["outputs"][&id]["outcome"], "holds");
    for person in ["p1", "p2", "p3"] {
        assert_eq!(
            result["undetermined_instances"][&id][person]["entity_id"],
            person
        );
        assert_eq!(
            result["instance_trace"][&id][person]["outcome"],
            "undetermined"
        );
    }
}

#[test]
fn a_missing_fact_names_the_related_household() {
    let base = fact(
        "base",
        "Household",
        "h1",
        json!({"kind":"integer","value":8}),
    );
    let result = run(
        &[base],
        &[decision("p1", "h1"), decision("p2", "k")],
        &["total"],
    )
    .unwrap();
    let id = format!("{MODULE}#total");
    assert_eq!(result["instance_trace"][&id]["p1"]["value"]["value"], "8");
    assert_eq!(
        result["undetermined_instances"][&id]["p2"]["entity_id"],
        "k"
    );
}

/// Lenient binding keeps tuples that name the household first.
#[test]
fn a_tuple_in_the_wrong_order_makes_no_household_a_person() {
    let bedrooms = json!({"kind":"integer","value":1});
    let result = run_with_binding(
        &[
            answer("p", true),
            fact("bedrooms", "Household", "h2", bedrooms),
        ],
        &[decision("h1", "k"), decision("h2", "p")],
        &["in_unit"],
        "lenient",
    )
    .unwrap();
    assert!(result.get("undetermined_instances").is_none(), "{result}");
    assert_eq!(
        result["instance_trace"][format!("{MODULE}#in_unit")]["p"]["outcome"],
        "holds"
    );
}

/// `p2` has no household for the whole month, and the rule needs exactly one.
/// The id is a tax unit's too, so main left it out.
#[test]
fn a_member_without_the_related_entity_is_listed() {
    let household = |id: &str, name: &str, value| fact(name, "Household", id, value);
    let facts = [
        household("h1", "refused", json!({"kind":"bool","value":true})),
        household("h1", "base", json!({"kind":"integer","value":8})),
        household("k", "refused", json!({"kind":"bool","value":false})),
        household("k", "base", json!({"kind":"integer","value":9})),
        answer("p2", true),
        fact(
            "filer_count",
            "TaxUnit",
            "p2",
            json!({"kind":"integer","value":1}),
        ),
    ];
    let mut moves_in = decision("p2", "h1");
    moves_in["interval"]["start"] = json!("2026-01-15");
    let id = format!("{MODULE}#projected");
    for relations in [vec![], vec![moves_in]] {
        let relations = [relations, vec![decision("p1", "h1")]].concat();
        let result = run(&facts, &relations, &["projected"]).unwrap();
        assert_eq!(result["instance_trace"][&id]["p1"]["value"]["value"], true);
        assert_eq!(
            result["undetermined_instances"][&id],
            json!({"p2": {"relation": format!("{MODULE}#relation.decision"),
                "entity_id": "p2", "start": "2026-01-01", "end": "2026-02-01"}})
        );
    }
    let homes = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(p, h)| decision(p, h))
            .collect::<Vec<_>>()
    };
    for (relations, rule, message) in [
        // Nobody answers, so the request fails as before. The error is the
        // member's: the household has no such tuple either.
        (
            homes(&[]),
            "projected",
            "#relation.decision` from `p2` over 2026-01-01",
        ),
        // These are errors of another sort. In the last, `h1` refused, so the
        // filter and not a missing record leaves `p1` without a home.
        (
            homes(&[("p1", "h1"), ("p2", "h1"), ("p2", "k")]),
            "projected",
            "ambiguous relation",
        ),
        (homes(&[("p1", "h1")]), "most", "guard it with a count"),
        (
            homes(&[("p1", "h1"), ("p2", "k")]),
            "willing_base",
            "willing_home` from `p1`",
        ),
    ] {
        let error = run(&facts, &relations, &[rule]).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
}

/// Only `p0`, who left with 2025, has an answer. It is no longer shown, and the
/// household does not answer in its place.
#[test]
fn an_answer_outside_the_period_is_not_replaced_by_the_households() {
    let mut left = decision("p0", "h1");
    left["interval"] = json!({"start":"2025-01-01","end":"2026-01-01"});
    let id = format!("{MODULE}#total");
    let result = run(&[], &[left.clone()], &["total"]).unwrap();
    assert_eq!(result["outputs"], json!({}));
    assert_eq!(result["instance_trace"], json!({&id: {}}));
    let error = run(&[], &[left.clone()], &["projected"]).unwrap_err();
    assert!(error.contains("from `p0`"), "{error}");
    let result = run(&[], &[left, decision("p1", "h1")], &["total"]).unwrap();
    assert_eq!(result["outputs"], json!({}));
    let lacks = &result["undetermined_instances"][&id];
    assert_eq!(lacks["p1"]["input"], format!("{MODULE}#input.base"));
}

#[test]
fn two_kinds_with_one_id_read_the_same_input() {
    let extra = fact(
        "income",
        "Person",
        "p2",
        json!({"kind":"integer","value":1}),
    );
    let pay = fact(
        "pay",
        "TaxUnit",
        "p2",
        json!({"kind":"integer","value":999}),
    );
    let result = run(&[extra, pay], &[], &["person_income", "tax_income"]).unwrap();
    for rule in ["person_income", "tax_income"] {
        assert_eq!(
            result["instance_trace"][format!("{MODULE}#{rule}")]["p2"]["value"]["value"],
            999
        );
    }
}
