from __future__ import annotations

import json

import pytest

from axiom_rules_engine import cli, concepts

SEARCH = ["concepts", "search", "sample"]
LIST = ["concepts", "list"]
OPTIONS = ["--root", "/nonexistent/rulespec-zz", "--json"]


@pytest.mark.parametrize("command", [SEARCH, LIST], ids=["search", "list"])
@pytest.mark.parametrize("args", [["--limit", "-1"], ["--limit=-1"], ["--limit", "abc"]])
def test_invalid_limit_stops_before_discovery(command, args, monkeypatch, capsys) -> None:
    def unexpected_discovery(roots):
        pytest.fail("invalid limit reached concept discovery")

    monkeypatch.setattr(concepts, "discover_concepts", unexpected_discovery)
    with pytest.raises(SystemExit) as exc:
        cli.main([*command, *OPTIONS, *args])

    assert exc.value.code == 2
    assert "argument --limit" in capsys.readouterr().err


@pytest.mark.parametrize(
    "command, args, expected_count",
    [
        (SEARCH, [], 20),
        (LIST, [], 21),
        (SEARCH, ["--limit", "0"], 0),
        (LIST, ["--limit", "0"], 0),
        (SEARCH, ["--limit", "2"], 2),
        (LIST, ["--limit", "2"], 2),
    ],
)
def test_concept_limit_json(command, args, expected_count, monkeypatch, capsys) -> None:
    records = [
        concepts.ConceptRecord(
            concept_id=f"zz:sample/{i:02d}",
            label=f"Sample {i}",
            kind="module",
            status="encoded",
            source_file="sample.yaml",
        )
        for i in range(21)
    ]
    monkeypatch.setattr(concepts, "discover_concepts", lambda roots: records)

    assert cli.main([*command, *OPTIONS, *args]) == 0
    result = json.loads(capsys.readouterr().out)
    assert result == [record.to_dict() for record in records[:expected_count]]
