"""A result keeps the members that a member output could not decide."""
from __future__ import annotations

import pytest

from axiom_rules_engine.models import QueryResult

MODULE = "us:policies/example/unit"


@pytest.mark.parametrize(
    "lacking",
    [{"input": f"{MODULE}#input.prepares_meals"}, {"relation": f"{MODULE}#relation.lives_in"}],
)
def test_a_result_names_the_fact_a_member_lacks(lacking: dict[str, str]) -> None:
    rule = f"{MODULE}#in_unit"
    fact = {
        **lacking,
        "entity_id": "p3",
        "start": "2026-01-01",
        "end": "2026-02-01",
    }
    node = {"kind": "judgment", "name": "in_unit", "outcome": "undetermined"}
    result = {
        "entity_id": "h1",
        "period": {"period_kind": "month", "start": "2026-01-01", "end": "2026-02-01"},
        "outputs": {},
    }
    assert QueryResult.model_validate(result).undetermined_instances == {}
    result["instance_trace"] = {rule: {"p3": node}}
    result["undetermined_instances"] = {rule: {"p3": fact}}
    read = QueryResult.model_validate(result)
    assert read.instance_trace[rule]["p3"].outcome == "undetermined"
    lacks = read.undetermined_instances[rule]["p3"]
    assert lacks.model_dump(mode="json", exclude_none=True) == fact
