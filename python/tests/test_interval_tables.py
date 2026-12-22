"""Interval tables from Python: concept discovery reads a module that has one,
the models carry what the engine writes, and a list of overrides reaches the
engine by both of its routes."""
from __future__ import annotations

import os
from decimal import Decimal
from pathlib import Path

import numpy as np
import pytest
import yaml
from pydantic import TypeAdapter, ValidationError

from axiom_rules_engine import (
    AxiomRulesEngine,
    CompiledDenseProgram,
    CompiledProgram,
    Dataset,
    ExecutionQuery,
    IntervalRow,
    IntervalTableOverride,
    IntervalTableVersion,
    ReplaceIntervalTable,
    SetIntervalBound,
    SetIntervalValue,
)
from axiom_rules_engine.concepts import _infer_input_names, discover_concepts
from axiom_rules_engine.dense import NativeCompiledDenseProgram

BINARY = Path(__file__).resolve().parents[2] / "target" / "debug" / "axiom-rules-engine"
needs_binary = pytest.mark.skipif(
    not BINARY.exists() and not os.environ.get("CI"),
    reason="the engine binary is not built (cargo build)",
)
needs_dense = pytest.mark.skipif(
    NativeCompiledDenseProgram is None,
    reason="axiom_rules_engine_dense extension is not built",
)

MODULE = """format: rulespec/v1
rules:
  - name: bands
    kind: interval_table
    input: income
    boundary_dtype: Money
    columns:
      rate: { dtype: Rate }
    versions:
      - effective_from: 2020-01-01
        values:
          - { key: 1, lower: 0, upper: 10, values: { rate: 0.1 } }
          - { key: 2, lower: 10, upper: null, values: { rate: 0.2 } }
  - name: tax
    kind: derived
    entity: Person
    dtype: Money
    period: Year
    versions:
      - effective_from: 2020-01-01
        formula: bands.marginal(max(0, wages - deduction), "rate")
"""

# The same reform twice: once as the two ends two rows share and a cell, once
# as a whole table.
STEPS: list[IntervalTableOverride] = [
    SetIntervalBound(table="bands", key=1, end="upper", value="20"),
    SetIntervalBound(table="bands", key=2, end="lower", value="20"),
    SetIntervalValue(
        table="bands", key=2, column="rate", value={"kind": "decimal", "value": "0.5"}
    ),
]
WHOLE: list[IntervalTableOverride] = [
    ReplaceIntervalTable(
        table="bands",
        versions=[
            IntervalTableVersion(
                effective_from="2020-01-01",
                values=[
                    IntervalRow(
                        key=key,
                        lower=lower,
                        upper=upper,
                        values={"rate": {"kind": "decimal", "value": rate}},
                    )
                    for key, lower, upper, rate in [
                        (1, "0", "20", "0.1"),
                        (2, "20", None, "0.5"),
                    ]
                ],
            )
        ],
    )
]


def module(tmp_path: Path) -> tuple[Path, Path]:
    root = tmp_path.resolve() / "rulespec-zz"
    path = root / "zz/policies/bands.yaml"
    path.parent.mkdir(parents=True)
    path.write_text(MODULE)
    return root, path


def test_a_table_is_a_rule_and_not_an_input() -> None:
    rules = yaml.safe_load(MODULE)["rules"]
    assert _infer_input_names(rules) == {"wages", "deduction"}


def test_discovery_reads_a_module_with_a_table(tmp_path: Path) -> None:
    root, _ = module(tmp_path)
    concepts = {concept.concept_id for concept in discover_concepts([root])}
    assert {"zz:policies/bands#bands", "zz:policies/bands#tax"} <= concepts


def test_overrides_are_exact_and_round_trip() -> None:
    adapter = TypeAdapter(list[IntervalTableOverride])
    for overrides in (STEPS, WHOLE):
        written = adapter.dump_json(overrides)
        assert adapter.validate_json(written) == overrides
        assert adapter.validate_json(adapter.dump_json(overrides, exclude_none=True)) == overrides
    # An open end is written even where ``None`` is dropped.
    assert b'"upper":null' in adapter.dump_json(WHOLE, exclude_none=True)
    unbounded = {"kind": "replace_table", "table": "t", "versions": [
        {"effective_from": "2020-01-01", "values": [{"key": 1, "lower": "0"}]}
    ]}
    for bad in (
        unbounded,
        {"kind": "set_bound", "table": "t", "key": 1, "end": "top", "value": "1"},
        {"kind": "set_value", "table": "t", "key": 1, "columns": "rate"},
        {"kind": "replace_row", "table": "t"},
    ):
        with pytest.raises(ValidationError):
            adapter.validate_python([bad])


def compiled(tmp_path: Path) -> tuple[AxiomRulesEngine, CompiledProgram, Path]:
    root, path = module(tmp_path)
    engine = AxiomRulesEngine(binary_path=BINARY)
    artifact = tmp_path / "artifact.json"
    program = engine.compile(
        program_path=path, rulespec_roots=(root,), output_path=artifact
    )
    return engine, program, artifact


@needs_binary
def test_the_artifact_lists_its_tables_and_the_model_writes_it_back(
    tmp_path: Path,
) -> None:
    engine, program, artifact = compiled(tmp_path)
    (table,) = program.program.interface.interval_tables
    assert (table.name, table.boundary_dtype) == ("bands", "decimal")
    assert table.id == "zz:policies/bands#bands"
    assert table.columns["rate"].dtype == "decimal"
    # The engine loads what the model writes.
    artifact.write_text(program.model_dump_json())
    assert tax(engine, artifact, []) == Decimal(5)


def tax(
    engine: AxiomRulesEngine,
    artifact: Path,
    overrides: list[IntervalTableOverride],
) -> Decimal:
    interval = {"start": "2026-01-01", "end": "2026-12-31"}
    response = engine.run_compiled(
        mode="explain",
        artifact_path=artifact,
        dataset=Dataset.model_validate(
            {
                "inputs": [
                    {
                        "name": f"zz:policies/bands#input.{name}",
                        "entity": "Person",
                        "entity_id": "p",
                        "interval": interval,
                        "value": {"kind": "decimal", "value": value},
                    }
                    for name, value in {"wages": "35", "deduction": "5"}.items()
                ],
                "relations": [],
            }
        ),
        queries=[
            ExecutionQuery.model_validate(
                {
                    "entity_id": "p",
                    "period": {"period_kind": "tax_year", **interval},
                    "outputs": ["zz:policies/bands#tax"],
                }
            )
        ],
        interval_table_overrides=overrides,
    )
    return Decimal(response.results[0].outputs["zz:policies/bands#tax"].value.value)


@needs_binary
def test_a_request_reforms_a_table(tmp_path: Path) -> None:
    engine, _, artifact = compiled(tmp_path)
    # 1 + 20 * 0.2 on 30; then 2 + 10 * 0.5.
    assert tax(engine, artifact, []) == Decimal(5)
    assert tax(engine, artifact, STEPS) == Decimal(7)
    assert tax(engine, artifact, WHOLE) == Decimal(7)
    with pytest.raises(RuntimeError, match="interval_table_overlapping_rows"):
        tax(engine, artifact, STEPS[:1])
    with pytest.raises(RuntimeError, match="interval_table_unknown_table"):
        tax(engine, artifact, [WHOLE[0].model_copy(update={"table": "band"})])


@needs_dense
def test_a_dense_program_is_reformed_before_it_compiles(tmp_path: Path) -> None:
    root, path = module(tmp_path)

    def dense_tax(overrides: list[IntervalTableOverride]) -> float:
        program = CompiledDenseProgram.from_file(
            path,
            rulespec_roots=[root],
            entity="Person",
            interval_table_overrides=overrides,
        )
        result = program.execute(
            period_kind="tax_year",
            start="2026-01-01",
            end="2026-12-31",
            inputs={"wages": np.array([35.0]), "deduction": np.array([5.0])},
            outputs=["tax"],
        )
        return float(result["outputs"]["tax"][0])

    assert dense_tax([]) == 5.0
    assert dense_tax(STEPS) == dense_tax(WHOLE) == 7.0
    with pytest.raises(ValueError, match="interval_table_overlapping_rows"):
        dense_tax(STEPS[:1])
