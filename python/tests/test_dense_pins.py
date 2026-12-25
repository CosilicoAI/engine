"""Parameter pins on a synthetic program, checked against request rule pins."""

import json
import subprocess
from decimal import Decimal
from pathlib import Path

import numpy as np
import pytest
from axiom_rules_engine import (
    AxiomRulesEngine,
    CompiledDenseProgram,
    DenseRelationBatch,
)

pytest.importorskip("axiom_rules_engine_dense")
BINARY = Path(__file__).resolve().parents[2] / "target/debug/axiom-rules-engine"
PREFIX = "us:policies/tests/pins#"
MODULE = """\
format: rulespec/v1
rules:
  - name: count
    kind: parameter
    dtype: Integer
    versions:
      - {effective_from: 2025-01-01, effective_to: 2025-11-30, formula: '2'}
      - {effective_from: 2026-01-01, formula: '3'}
  - name: rate
    kind: parameter
    dtype: Rate
    versions:
      - {effective_from: 2025-01-01, formula: '0.5'}
  - name: amounts
    kind: parameter
    dtype: Integer
    indexed_by: n
    versions:
      - effective_from: 2025-01-01
        values: {1: 10, 2: 20}
  - name: quantity
    kind: derived
    entity: Person
    dtype: Integer
    versions:
      - {effective_from: 2025-01-01, formula: count}
  - name: factor
    kind: derived
    entity: Person
    dtype: Rate
    versions:
      - {effective_from: 2025-01-01, formula: rate}
  - name: amount
    kind: derived
    entity: Person
    dtype: Integer
    versions:
      - {effective_from: 2025-01-01, formula: 'amounts[n]'}
  - name: total
    kind: derived
    entity: Person
    dtype: Rate
    versions:
      - {effective_from: 2025-01-01, formula: 'quantity * factor + amount'}
"""


@pytest.fixture
def module(tmp_path):
    root = tmp_path / "rulespec-us"
    path = root / "us/policies/tests/pins.yaml"
    path.parent.mkdir(parents=True)
    path.write_text(MODULE)
    return (
        CompiledDenseProgram.from_file(path, rulespec_roots=[root], entity="Person"),
        path,
        root,
    )


@pytest.mark.parametrize("method", ["execute", "execute_f64"])
@pytest.mark.parametrize("year,baseline", [(2025, 11), (2026, 11.5)])
@pytest.mark.skipif(not BINARY.exists(), reason="requires cargo build")
def test_parameter_pins_match_request(module, method, year, baseline, tmp_path):
    _, path, root = module
    artifact = tmp_path / "compiled.json"
    AxiomRulesEngine(BINARY).compile(
        program_path=path, rulespec_roots=(root,), output_path=artifact
    )
    program = CompiledDenseProgram.from_artifact_file(artifact, entity="Person")

    def literal(rule, kind, value):
        return {"rule": rule, "value": {"kind": kind, "value": value}}

    period = {
        "period_kind": "tax_year",
        "start": f"{year}-01-01",
        "end": f"{year}-12-31",
    }
    pins = {
        PREFIX + "count": 7,
        PREFIX + "rate": Decimal("0.125"),
        PREFIX + "amounts": {1: 31, 2: 42},
    }
    expected = []
    for key in (1, 2):
        # Request pins address derived rules. Pin each reader to the same
        # literal that the parameter supplies for this person's table key.
        request = {
            "mode": "explain",
            "pins": [
                literal("quantity", "integer", pins[PREFIX + "count"]),
                literal("factor", "decimal", str(pins[PREFIX + "rate"])),
                literal("amount", "integer", pins[PREFIX + "amounts"][key]),
            ],
            "dataset": {"inputs": []},
            "queries": [
                {"entity_id": "p", "outputs": [PREFIX + "total"], "period": period}
            ],
        }
        response = subprocess.check_output(
            [BINARY, "run-compiled", "--artifact", artifact],
            input=json.dumps(request),
            text=True,
        )
        outputs = json.loads(response)["results"][0]["outputs"]
        expected.append(float(outputs[PREFIX + "total"]["value"]["value"]))

    def run(**kwargs):
        return getattr(program, method)(
            **period, inputs={"n": np.array([1, 2])}, outputs=["total"], **kwargs
        )["outputs"]["total"]

    original = run()
    np.testing.assert_array_equal(original, [baseline, baseline + 10])
    np.testing.assert_array_equal(run(pins=pins), expected)
    assert run(pins={}).tobytes() == run().tobytes() == original.tobytes()


@pytest.mark.parametrize("rule", ["typo", "total", "n"])
def test_reject_non_parameter(module, rule):
    program, _, _ = module
    with pytest.raises(ValueError, match=rule):
        program.execute(
            period_kind="tax_year",
            start="2026-01-01",
            end="2026-12-31",
            inputs={"n": [1]},
            pins={PREFIX + rule: 9},
        )


def test_pins_preserve_version_gaps_and_missing_keys(module):
    program, _, _ = module
    period = {"period_kind": "month", "start": "2025-12-01", "end": "2025-12-31"}
    for output, pins, name in [
        ("quantity", {PREFIX + "count": 7}, "count"),
        ("amount", {PREFIX + "amounts": {2: 99}}, "amounts"),
    ]:
        with pytest.raises(RuntimeError, match=name):
            program.execute(**period, inputs={"n": [1]}, outputs=[output], pins=pins)


@pytest.mark.parametrize(
    "name,value", [("count", {0: 1}), ("amounts", 2), ("rate", "oops")]
)
def test_reject_bad_pin(module, name, value):
    program, _, _ = module
    with pytest.raises(ValueError):
        program.execute_f64(
            period_kind="tax_year",
            start="2026-01-01",
            end="2026-12-31",
            inputs={"n": [1]},
            pins={PREFIX + name: value},
        )


def test_related_parameter_read(module):
    _, path, root = module
    with path.open("a") as stream:
        stream.write("""\
  - name: members
    kind: data_relation
    data_relation:
      arity: 2
      arguments: [Person, Household]
  - name: combined
    kind: derived
    entity: Household
    dtype: Integer
    versions:
      - {effective_from: 2025-01-01, formula: 'sum(members.amount)'}
""")
    program = CompiledDenseProgram.from_file(
        path, rulespec_roots=[root], entity="Household"
    )
    (relation,) = program.relations
    result = program.execute(
        period_kind="tax_year",
        start="2026-01-01",
        end="2026-12-31",
        inputs={},
        relations={
            relation.key: DenseRelationBatch(
                offsets=np.array([0, 2]), inputs={"n": [1, 2]}
            )
        },
        pins={PREFIX + "amounts": {1: 31, 2: 42}},
    )
    np.testing.assert_array_equal(result["outputs"]["combined"], [73])
