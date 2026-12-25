from pydantic import TypeAdapter

from axiom_rules_engine.models import DerivedTraceNode


def test_admission_survives_trace_round_trip():
    adapter = TypeAdapter(DerivedTraceNode)
    member = {
        "relation": "eligible",
        "anchor_id": "h",
        "member_id": "p",
        "rules": [{
            "rule": "first",
            "entity_id": "p",
            "source": "Section a",
            "source_url": "https://example.org/a",
            "corpus_citation_path": "us/statute/a",
        }],
    }
    for node in [
        {"kind": "judgment", "name": "any", "outcome": "holds"},
        {"kind": "scalar", "name": "size", "dtype": "integer",
         "value": {"kind": "integer", "value": 1}},
    ]:
        assert "relation_members" not in adapter.validate_python(node).model_dump()
        trace = adapter.validate_python({**node, "relation_members": [member]})
        assert trace.model_dump()["relation_members"] == [member]
