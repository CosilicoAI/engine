//! Which records make an id a member, and what its member outputs then say
//! (#220): a day at either edge of the period, a record that holds no day, a
//! tuple that names somebody on its other side, and main's own answers where
//! every member has records of the whole period.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use axiom_rules_engine::api::{ExecutionRequest, execute_request};
use axiom_rules_engine::engine::{Engine, EvalError};
use axiom_rules_engine::spec::{JudgmentOutcomeSpec, ScalarValueSpec};
use chrono::{Duration, NaiveDate};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use serde_json::{Value, json};

/// Days that cover January 2026, whichever way its end is written.
const WHOLE: (&str, &str) = ("2025-06-01", "2026-12-31");

fn program() -> Value {
    let input = |name: &str| json!({"kind": "input", "name": name});
    let derived = |name: &str| json!({"kind": "derived", "name": name});
    let above_zero = |left: Value| {
        json!({"kind": "comparison", "op": "gt", "left": left,
            "right": {"kind": "literal", "value": {"kind": "integer", "value": 0}}})
    };
    // A Person reads slot 0 and finds slot 1. A Household reads slot 1.
    let count = |relation: &str, current: usize| {
        json!({"kind": "count_related", "relation": relation, "current_slot": current,
            "related_slot": 1 - current})
    };
    let read = |kind: &str, relation: &str, current: usize, value: Value| {
        json!({"kind": kind, "relation": relation, "current_slot": current,
            "related_slot": 1 - current, "value": value})
    };
    let mut earning_parent = read("single_related", "parent", 0, input("pay"));
    earning_parent["where"] = above_zero(input("pay"));
    let rule = |name: &str, entity: &str, dtype: &str, expr: Value| {
        let semantics = if dtype == "judgment" {
            "judgment"
        } else {
            "scalar"
        };
        json!({"name": name, "entity": entity, "dtype": dtype, "semantics": semantics,
            "expr": expr})
    };
    json!({
        "relations": [
            {"name": "lives_in", "arity": 2, "slot_entities": ["Person", "Household"]},
            {"name": "parent", "arity": 2, "slot_entities": ["Person", "Person"]},
            {"name": "supported", "arity": 2, "slot_entities": ["Person", "Household"],
                "derivation": {"source_relation": "lives_in", "current_slot": 1,
                    "related_slot": 0, "slot_entities": ["Person", "Household"],
                    "predicate": above_zero(derived("parent_pay"))}},
        ],
        "derived": [
            rule("older", "Person", "integer", input("age")),
            rule("income", "Person", "integer", input("pay")),
            rule("earns", "Person", "judgment", above_zero(input("pay"))),
            rule("homes", "Person", "integer", count("lives_in", 0)),
            rule("all_rent", "Person", "decimal",
                read("sum_related", "lives_in", 0, derived("rent_due"))),
            rule("home_rent", "Person", "integer",
                read("single_related", "lives_in", 0, input("rent"))),
            rule("parent_pay", "Person", "integer",
                read("single_related", "parent", 0, input("pay"))),
            rule("earning_parent_pay", "Person", "integer", earning_parent),
            rule("supported_at_home", "Person", "decimal",
                read("sum_related", "lives_in", 0, derived("supported_people"))),
            rule("rent_due", "Household", "integer", input("rent")),
            rule("total_pay", "Household", "decimal",
                read("sum_related", "lives_in", 1, derived("income"))),
            rule("supported_people", "Household", "integer", count("supported", 1)),
        ],
    })
}

fn fact(name: &str, entity: &str, id: &str, days: (&str, &str), value: i64) -> Value {
    json!({"name": name, "entity": entity, "entity_id": id,
        "interval": {"start": days.0, "end": days.1},
        "value": {"kind": "integer", "value": value}})
}

fn pay(id: &str, days: (&str, &str), value: i64) -> Value {
    fact("pay", "Person", id, days, value)
}

fn tuple(relation: &str, ids: [&str; 2], days: (&str, &str)) -> Value {
    json!({"name": relation, "tuple": ids, "interval": {"start": days.0, "end": days.1}})
}

/// Ask `outputs` at household `h`, in explain mode. Fast must say the same.
fn answer(
    inputs: &[Value],
    relations: &[Value],
    period: &Value,
    outputs: &[&str],
) -> (ExecutionRequest, Result<Value, String>) {
    let [explain, fast] = ["explain", "fast"].map(|mode| {
        let request = json!({"mode": mode, "program": program(),
            "dataset": {"inputs": inputs, "relations": relations},
            "queries": [{"entity_id": "h", "outputs": outputs, "period": period}]});
        serde_json::from_value::<ExecutionRequest>(request).unwrap()
    });
    let run = |request: ExecutionRequest| -> Result<Value, String> {
        let response = execute_request(request).map_err(|error| error.to_string())?;
        Ok(json!(response.results[0]))
    };
    let result = run(explain.clone());
    assert_eq!(result, run(fast));
    (explain, result)
}

/// The same for January 2026 up to `end`, at an `h` whose rent is 7.
fn january(
    inputs: &[Value],
    relations: &[Value],
    end: &str,
    outputs: &[&str],
) -> Result<Value, String> {
    let period = json!({"period_kind": "month", "start": "2026-01-01", "end": end});
    let rent = fact("rent", "Household", "h", WHOLE, 7);
    let inputs = [vec![rent], inputs.to_vec()].concat();
    answer(&inputs, relations, &period, outputs).1
}

fn ids(nodes: &Value) -> Vec<String> {
    let nodes = nodes.as_object();
    nodes.map_or_else(Vec::new, |nodes| nodes.keys().cloned().collect())
}

/// `p` has records of the whole month. All that is known of `q` is dated on one
/// day, so nothing answers a question about the month.
#[test]
fn a_member_known_on_any_one_day_of_the_period_is_shown() {
    for end in ["2026-01-31", "2026-02-01"] {
        for (day, shown) in [
            ("2025-12-31", false),
            ("2026-01-01", true),
            ("2026-01-02", true),
            ("2026-01-15", true),
            ("2026-01-31", true),
            ("2026-02-01", false),
        ] {
            let day = (day, day);
            for (record, relations) in [
                (Some(pay("q", day, 5)), vec![]),
                (None, vec![tuple("lives_in", ["q", "h"], day)]),
            ] {
                let mut inputs = vec![pay("p", WHOLE, 3)];
                inputs.extend(record);
                let result = january(&inputs, &relations, end, &["homes", "earns"]).unwrap();
                let people = if shown { vec!["p", "q"] } else { vec!["p"] };
                let members = &result["instance_trace"];
                assert_eq!(ids(&members["homes"]), people, "{day:?} {result}");
                assert_eq!(ids(&members["earns"]), people, "{day:?} {result}");
                let lacks = &result["undetermined_instances"];
                let expected = if shown {
                    assert_eq!(members["homes"]["q"]["value"]["value"], 0, "{result}");
                    assert_eq!(members["earns"]["q"]["outcome"], "undetermined");
                    json!({"earns": {"q": {"input": "pay", "entity_id": "q",
                        "start": "2026-01-01", "end": end}}})
                } else {
                    Value::Null
                };
                assert_eq!(*lacks, expected, "{day:?} {result}");
            }
        }
    }
}

#[test]
fn a_record_that_ends_before_it_starts_makes_nobody_a_member() {
    let reversed = ("2026-01-20", "2026-01-10");
    let q = pay("q", reversed, 5);
    let r = tuple("lives_in", ["r", "h"], reversed);
    for end in ["2026-01-31", "2026-02-01"] {
        let ask = |inputs: &[Value], relations: &[Value]| {
            january(inputs, relations, end, &["homes", "earns"]).unwrap()
        };
        let result = ask(&[pay("p", WHOLE, 3), q.clone()], std::slice::from_ref(&r));
        assert_eq!(ids(&result["instance_trace"]["homes"]), ["p"], "{result}");
        assert_eq!(ids(&result["instance_trace"]["earns"]), ["p"], "{result}");
        assert!(result.get("undetermined_instances").is_none(), "{result}");
        // One that holds a day still counts beside it. Nobody could answer
        // `earns` here, so that would fail the request.
        let day = ("2026-01-15", "2026-01-15");
        let result = january(&[pay("q", day, 5), q.clone()], &[], end, &["homes"]).unwrap();
        assert_eq!(ids(&result["instance_trace"]["homes"]), ["q"], "{result}");
    }
}

/// `a` is a child of `b`, or of itself. Neither tuple names a parent of `b`.
#[test]
fn a_parents_own_tuple_does_not_give_the_parent_one() {
    let people = [pay("a", WHOLE, 3), pay("b", WHOLE, 10)];
    let lacks = json!({"b": {"relation": "parent", "entity_id": "b",
        "start": "2026-01-01", "end": "2026-02-01"}});
    for (parent, value) in [("b", 10), ("a", 3)] {
        let relations = [tuple("parent", ["a", parent], WHOLE)];
        for rule in ["parent_pay", "earning_parent_pay"] {
            let result = january(&people, &relations, "2026-02-01", &[rule]).unwrap();
            let members = &result["instance_trace"][rule];
            assert_eq!(ids(members), ["a"], "{result}");
            assert_eq!(members["a"]["value"]["value"], value, "{result}");
            assert_eq!(result["undetermined_instances"][rule], lacks, "{result}");
        }
    }
    // `h` tests both its people for a parent, and keeps the error for the
    // second one who asks. `c` lives in `k`, where nobody lacks one.
    let relations = [
        tuple("parent", ["a", "b"], WHOLE),
        tuple("parent", ["c", "b"], WHOLE),
        tuple("lives_in", ["a", "h"], WHOLE),
        tuple("lives_in", ["b", "h"], WHOLE),
        tuple("lives_in", ["c", "k"], WHOLE),
    ];
    let rule = "supported_at_home";
    let result = january(&people, &relations, "2026-02-01", &[rule]).unwrap();
    let members = &result["instance_trace"][rule];
    assert_eq!(ids(members), ["c"], "{result}");
    assert_eq!(members["c"]["value"]["value"], "1", "{result}");
    assert_eq!(
        result["undetermined_instances"][rule],
        json!({"a": lacks["b"], "b": lacks["b"]})
    );
}

/// The parent of `a` is on record, and the filter turns them down. No fact is
/// missing, so the request fails, though `c` has an answer.
#[test]
fn a_filter_that_leaves_nobody_is_no_missing_tuple() {
    let people = [("a", 3), ("b", -1), ("c", 4)].map(|(id, value)| pay(id, WHOLE, value));
    let of_c = tuple("parent", ["c", "a"], WHOLE);
    let relations = [of_c.clone(), tuple("parent", ["a", "b"], WHOLE)];
    let rule = "earning_parent_pay";
    let error = january(&people, &relations, "2026-02-01", &[rule]).unwrap_err();
    let expected = "missing related entity for `parent` from `a` over 2026-01-01..2026-02-01";
    assert_eq!(error, expected);
    // Without that tuple, `a` lacks one as `b` does.
    let result = january(&people, &[of_c], "2026-02-01", &[rule]).unwrap();
    assert_eq!(ids(&result["instance_trace"][rule]), ["c"], "{result}");
    let lacks = &result["undetermined_instances"][rule];
    assert_eq!(ids(lacks), ["a", "b"], "{result}");
}

/// Nobody has an answer. What follows depends on what they lack.
#[test]
fn without_an_answer_a_missing_tuple_fails_and_a_missing_input_asks_the_household() {
    let ask = |inputs: &[Value], rule| january(inputs, &[], "2026-02-01", &[rule]);
    // The error names the member. The household has no home either.
    let error = ask(&[pay("p", WHOLE, 3), pay("q", WHOLE, 4)], "home_rent").unwrap_err();
    let expected = "missing related entity for `lives_in` from `p` over 2026-01-01..2026-02-01";
    assert_eq!(error, expected);
    // `gone` has no record in the period, and `p` lacks the input.
    let own = fact("pay", "Household", "h", WHOLE, 9);
    let gone = pay("gone", ("2025-01-01", "2025-12-31"), 5);
    let p = fact("age", "Person", "p", WHOLE, 40);
    let lacks = json!({"income": {"p": {"input": "pay", "entity_id": "p",
        "start": "2026-01-01", "end": "2026-02-01"}}});
    for (people, lacks) in [(vec![gone.clone()], Value::Null), (vec![gone, p], lacks)] {
        let inputs = [vec![own.clone()], people].concat();
        let result = ask(&inputs, "income").unwrap();
        assert_eq!(result["outputs"]["income"]["value"]["value"], 9, "{result}");
        assert_eq!(result["undetermined_instances"], lacks, "{result}");
    }
}

/// What main says to a request whose people are all of one kind.
#[derive(Default)]
struct Answers {
    outputs: BTreeMap<String, Value>,
    members: BTreeMap<String, BTreeMap<String, Value>>,
    left_out: BTreeMap<String, BTreeSet<String>>,
}

/// Main's member outputs, as at `ada0f2b5`: the rule is tried at every id that
/// the records give its kind and no other, whatever their dates. An id that
/// lacks an input is left out, any other error fails the request, and when
/// nobody answers, the rule runs at the query id.
fn mains_answers(request: &ExecutionRequest) -> Result<Answers, EvalError> {
    let program = request.program.to_program().unwrap();
    let data = request.dataset.to_dataset_for_program(&program).unwrap();
    let period = request.queries[0].period.to_model().unwrap();
    let mut kinds = BTreeMap::<String, BTreeSet<&str>>::new();
    for input in &request.dataset.inputs {
        let kinds = kinds.entry(input.entity_id.clone()).or_default();
        kinds.insert(&input.entity);
    }
    for record in &request.dataset.relations {
        let second = if record.name == "parent" {
            "Person"
        } else {
            "Household"
        };
        for (id, kind) in record.tuple.iter().zip(["Person", second]) {
            kinds.entry(id.clone()).or_default().insert(kind);
        }
    }
    let mut engine = Engine::new(&program, &data);
    let mut evaluate = |rule: &str, id: &str| -> Result<Value, EvalError> {
        if rule == "earns" {
            let outcome = engine.evaluate_judgment(rule, id, &period)?;
            return Ok(json!(JudgmentOutcomeSpec::from(outcome)));
        }
        let value = engine.evaluate_scalar(rule, id, &period)?;
        Ok(json!(ScalarValueSpec::from_model(value)))
    };
    let mut answers = Answers::default();
    for rule in &request.queries[0].outputs {
        if !["rent_due", "total_pay", "supported_people"].contains(&rule.as_str()) {
            let mut members = BTreeMap::new();
            let mut left_out = BTreeSet::new();
            for (id, kinds) in &kinds {
                if kinds.len() != 1 || !kinds.contains("Person") {
                    continue;
                }
                match evaluate(rule, id) {
                    Ok(value) => _ = members.insert(id.clone(), value),
                    Err(EvalError::MissingInput { .. }) => _ = left_out.insert(id.clone()),
                    Err(error) => return Err(error),
                }
            }
            let answered = !members.is_empty();
            answers.members.insert(rule.clone(), members);
            answers.left_out.insert(rule.clone(), left_out);
            if answered {
                continue;
            }
        }
        answers.outputs.insert(rule.clone(), evaluate(rule, "h")?);
    }
    Ok(answers)
}

/// The value or outcome of an output or a trace node.
fn told(node: &Value) -> Value {
    node.get("outcome").unwrap_or(&node["value"]).clone()
}

#[derive(Clone, Debug)]
struct Person {
    pay: Option<i64>,
    has_age: bool,
    homes: Vec<&'static str>,
    parent: Option<usize>,
    /// The days its records run beyond the period on either side.
    beyond: (i64, i64),
    /// Another record: days after the start of the period, and its length.
    stray: Option<(i64, i64)>,
}

fn person() -> impl Strategy<Value = Person> {
    let homes = prop_oneof![
        6 => Just(vec!["h"]),
        3 => Just(vec!["k"]),
        1 => Just(vec![]),
        1 => Just(vec!["h", "k"]),
    ];
    (
        prop::option::weighted(0.8, -3_i64..9),
        any::<bool>(),
        homes,
        prop::option::weighted(0.8, 0_usize..5),
        (0_i64..40, 0_i64..40),
        prop::option::of((-45_i64..45, -3_i64..3)),
    )
        .prop_map(|(pay, has_age, homes, parent, beyond, stray)| Person {
            pay,
            has_age,
            homes,
            parent,
            beyond,
            stray,
        })
}

/// Every member has records of the whole period, and some have others too.
/// Where main answers, the answers are main's, and whoever main leaves out is
/// on the new list. Where main fails, the request still fails, unless only a
/// tuple is missing and the list now says so. Each request has a member output,
/// so fast mode hands it to explain and gives the same trace.
#[test]
fn members_with_records_of_the_whole_period_get_mains_answers() {
    // The last three are the household's own.
    const RULES: [&str; 12] = [
        "older",
        "income",
        "earns",
        "homes",
        "all_rent",
        "home_rent",
        "parent_pay",
        "earning_parent_pay",
        "supported_at_home",
        "rent_due",
        "total_pay",
        "supported_people",
    ];
    // Each period as its two conventions write it, and a single day.
    const PERIODS: [(&str, &str, &str); 7] = [
        ("month", "2026-01-01", "2026-01-31"),
        ("month", "2026-01-01", "2026-02-01"),
        ("benefit_week", "2026-01-05", "2026-01-11"),
        ("benefit_week", "2026-01-05", "2026-01-12"),
        ("tax_year", "2026-04-06", "2027-04-05"),
        ("tax_year", "2026-04-06", "2027-04-06"),
        ("custom", "2026-01-05", "2026-01-05"),
    ];
    let cases = (
        prop::collection::vec(person(), 1..6),
        prop::array::uniform2(prop::option::weighted(0.9, 0_i64..20)),
        prop::sample::select(PERIODS.to_vec()),
        prop::sample::select(RULES[..9].to_vec()),
        prop::collection::vec(prop::sample::select(RULES.to_vec()), 0..3),
        any::<bool>(),
    );
    let config = Config {
        cases: 768,
        failure_persistence: None,
        ..Config::default()
    };
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[220; 32]);
    let (same, values, listed) = (Cell::new(0), Cell::new(0), Cell::new(0));
    let checked = TestRunner::new_with_rng(config, rng).run(
        &cases,
        |(people, rents, (kind, start, end), rule, others, backwards)| {
            let rules = [vec![rule], others].concat();
            let date = |text: &str| text.parse::<NaiveDate>().unwrap();
            let (first, last) = (date(start), date(end));
            let mut inputs = Vec::new();
            let mut relations = Vec::new();
            for (id, rent) in ["h", "k"].into_iter().zip(rents) {
                // The query id has a kind only when an input gives it one.
                if let Some(rent) = rent.or((id == "h").then_some(0)) {
                    inputs.push(fact("rent", "Household", id, (start, end), rent));
                }
            }
            let count = people.len();
            for (index, person) in people.iter().enumerate() {
                let id = format!("p{index}");
                let days = [
                    first - Duration::days(person.beyond.0),
                    last + Duration::days(person.beyond.1),
                ]
                .map(|day| day.to_string());
                let days = (days[0].as_str(), days[1].as_str());
                if person.has_age || person.homes.is_empty() {
                    inputs.push(fact("age", "Person", &id, days, 30));
                }
                if let Some(value) = person.pay {
                    inputs.push(pay(&id, days, value));
                }
                for home in &person.homes {
                    relations.push(tuple("lives_in", [&id, home], days));
                }
                if let Some(parent) = person.parent {
                    let parent = format!("p{}", parent % count);
                    relations.push(tuple("parent", [&id, &parent], days));
                }
                if let Some((from, length)) = person.stray {
                    let from = first + Duration::days(from);
                    let to = from + Duration::days(length);
                    // Main reads a record of the whole period, and refuses two
                    // amounts that start on one day.
                    let clashes =
                        person.pay.is_some() && from == first - Duration::days(person.beyond.0);
                    if (from > first || to < last) && !clashes {
                        let days = [from, to].map(|day| day.to_string());
                        let days = (days[0].as_str(), days[1].as_str());
                        inputs.push(pay(&id, days, 1000));
                        relations.push(tuple("lives_in", [&id, "k"], days));
                    }
                }
            }
            if backwards {
                inputs.reverse();
                relations.reverse();
            }
            let mut period = json!({"period_kind": kind, "start": start, "end": end});
            if kind == "custom" {
                period["name"] = json!("day");
            }
            let (request, here) = answer(&inputs, &relations, &period, &rules);
            let (main, here) = match (mains_answers(&request), here) {
                (Ok(main), Ok(here)) => (main, here),
                (Ok(_), Err(error)) => return Err(TestCaseError::fail(error)),
                (Err(EvalError::MissingRelation { .. }), here) => {
                    if let Ok(here) = here {
                        let lacks = here["undetermined_instances"].to_string();
                        prop_assert!(lacks.contains(r#""relation":"#), "{}", here);
                        listed.set(listed.get() + 1);
                    }
                    return Ok(());
                }
                (Err(main), here) => {
                    prop_assert_eq!(here, Err(main.to_string()));
                    return Ok(());
                }
            };
            let outputs = here["outputs"].as_object().unwrap();
            let outputs = outputs.iter().map(|(rule, it)| (rule.clone(), told(it)));
            prop_assert_eq!(outputs.collect::<BTreeMap<_, _>>(), main.outputs);
            for (rule, members) in &main.members {
                let lacks = &here["undetermined_instances"][rule];
                let left_out = ids(lacks).into_iter().collect::<BTreeSet<_>>();
                prop_assert_eq!(&left_out, &main.left_out[rule], "{}", here);
                let nodes = here["instance_trace"][rule].as_object();
                let answered = nodes
                    .into_iter()
                    .flatten()
                    .filter(|(id, _)| !left_out.contains(*id))
                    .map(|(id, node)| (id.clone(), told(node)))
                    .collect::<BTreeMap<_, _>>();
                prop_assert_eq!(&answered, members, "{}", here);
                values.set(values.get() + members.len());
            }
            same.set(same.get() + 1);
            Ok(())
        },
    );
    checked.unwrap();
    // The cases above reach every branch, not only the failing ones.
    let reached = (same.get(), values.get(), listed.get());
    assert!(
        reached.0 >= 150 && reached.1 >= 300 && reached.2 >= 50,
        "{reached:?}"
    );
}
