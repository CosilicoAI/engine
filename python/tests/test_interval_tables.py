"""Interval tables from Python: concept discovery reads a module that has one,
the models carry what the engine writes, and a list of overrides reaches the
engine by both of its routes."""
from __future__ import annotations

import copy
import json
import os
import typing
from datetime import date, datetime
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
    IntervalTable,
    IntervalTableOverride,
    IntervalTableVersion,
    Program,
    ReplaceIntervalTable,
    SetIntervalBound,
    SetIntervalValue,
    models,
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


BOUND = {"kind": "set_bound", "table": "t", "key": 1, "end": "upper", "value": "1"}
CELL = {
    "kind": "set_value",
    "table": "t",
    "key": 1,
    "column": "rate",
    "value": {"kind": "integer", "value": 1},
}
ROW = {"key": 1, "lower": "0", "upper": None}


def both_modes(annotation: typing.Any, value: typing.Any) -> list[typing.Callable]:
    """Read ``value`` as Python objects and, when JSON can say it, as JSON."""
    adapter = TypeAdapter(annotation)
    reads = [lambda: adapter.validate_python(value)]
    try:
        text = json.dumps(value)
    except TypeError:
        return reads
    return [*reads, lambda: adapter.validate_json(text)]


@pytest.mark.parametrize(
    ("annotation", "good"),
    [(IntervalRow, ROW), (SetIntervalBound, BOUND), (SetIntervalValue, CELL)],
    ids=["row", "set_bound", "set_value"],
)
def test_a_row_is_named_by_a_64_bit_integer_and_by_nothing_like_one(annotation, good) -> None:
    # Python and Pydantic both take `True` and "1" for 1, which would name a
    # row the caller did not.
    for key in (True, "1", 1.0, None, 2**63, -(2**63) - 1):
        for read in both_modes(annotation, {**good, "key": key}):
            with pytest.raises(ValidationError, match="key"):
                read()
    for key in (0, -1, 2**63 - 1, -(2**63)):
        for read in both_modes(annotation, {**good, "key": key}):
            assert read().key == key


@pytest.mark.parametrize(
    ("kind", "good", "bad"),
    [
        ("bool", [True, False], [1, 0, "true", 1.0]),
        ("integer", [1, -(2**63)], [True, "1", 1.0, 2**63]),
        (
            "decimal",
            ["0.1", 1, "-1_000.50", "+3", ".5", "5.", "1e3", "-7.6E-13", "1.5e+2"],
            # The engine reads only the digits 0 to 9.
            [0.1, True, "abc", "", ".", "-", "1e", "e3", "1.e3", ".5e3", "1_0e3", "1e0.5", "NaN", "Infinity", " 1", "1.2.3", chr(0xFF11)],
        ),
        ("text", ["1", "1E2"], [1, True, 1.0]),
        (
            "date",
            ["2026-01-01", "2024-02-29", "0000-02-29"],
            [20260101, "1 January 2026", True, "2026-02-30", "2026-13-01", "2026-00-10", "2026-01-00"],
        ),
    ],
)
def test_a_cell_holds_a_value_of_its_kind_and_is_not_converted(kind, good, bad) -> None:
    for held in good:
        cell = {"kind": kind, "value": held}
        for read in both_modes(IntervalRow, {**ROW, "values": {"c": cell}}):
            value = read().values["c"].value
            assert (type(value), value) == (type(held), held)
        for read in both_modes(SetIntervalValue, {**CELL, "value": cell}):
            assert read().value.value == held
    for held in bad:
        cell = {"kind": kind, "value": held}
        for read in (
            *both_modes(IntervalRow, {**ROW, "values": {"c": cell}}),
            *both_modes(SetIntervalValue, {**CELL, "value": cell}),
        ):
            with pytest.raises(ValidationError, match="is not the value of a cell"):
                read()


@pytest.mark.parametrize("kind", [["decimal"], {"decimal": 1}, 1, True, None, "money"])
def test_a_cell_whose_kind_is_no_kind_is_refused(kind) -> None:
    cell = {"kind": kind, "value": "0.1"}
    for read in (
        *both_modes(IntervalRow, {**ROW, "values": {"c": cell}}),
        *both_modes(SetIntervalValue, {**CELL, "value": cell}),
    ):
        with pytest.raises(ValidationError, match="kind"):
            read()


def test_a_ready_made_value_must_be_of_its_kind_too() -> None:
    for kind, held in (("decimal", "abc"), ("date", "2026-02-30")):
        with pytest.raises(ValidationError, match="is not the value of a cell"):
            SetIntervalValue(**{**CELL, "value": models.ScalarValue(kind=kind, value=held)})


def test_a_trace_without_a_table_has_no_table_field() -> None:
    adapter = TypeAdapter(dict[str, models.DerivedTraceNode])
    nodes = {
        "a": {
            "kind": "scalar",
            "name": "a",
            "dtype": "Decimal",
            "value": {"kind": "decimal", "value": "5"},
        },
        "b": {"kind": "judgment", "name": "b", "outcome": "holds"},
    }
    trace = adapter.validate_json(json.dumps(nodes))
    for options in ({}, {"exclude_none": True}):
        for written in (
            adapter.dump_python(trace, **options),
            json.loads(adapter.dump_json(trace, **options)),
        ):
            assert not any("interval_table_reads" in node for node in written.values())
            assert adapter.validate_python(written) == trace


def test_a_trace_keeps_what_was_read_from_a_table() -> None:
    read = {
        "table": "zz:policies/bands#bands",
        "name": "bands",
        "id": "zz:policies/bands#bands",
        "op": {"kind": "marginal", "column": "rate"},
        "input": "30",
        "key": 2,
        "rows": [
            {"key": 1, "lower": "0", "upper": "10", "values": {}},
            {"key": 2, "lower": "10", "upper": None, "values": {}},
        ],
        "value": {"kind": "decimal", "value": "5"},
        "effective_from": "2026-01-01",
    }
    node = {"name": "tax", "interval_table_reads": [read]}
    for each in (
        {**node, "kind": "scalar", "dtype": "Decimal", "value": read["value"]},
        {**node, "kind": "judgment", "outcome": "holds"},
    ):
        adapter = TypeAdapter(models.DerivedTraceNode)
        (kept,) = adapter.validate_json(json.dumps(each)).interval_table_reads
        assert json.loads(kept.model_dump_json(exclude_none=True)) == read


def test_a_version_is_named_by_a_date_and_by_nothing_like_one() -> None:
    version = {"values": [ROW]}
    for annotation, good in (
        (IntervalTableVersion, version),
        (SetIntervalBound, BOUND),
        (SetIntervalValue, CELL),
    ):
        for bad in (20200101, "20200101", "2020-01-01T00:00:00", datetime(2020, 1, 1)):
            for read in both_modes(annotation, {**good, "effective_from": bad}):
                with pytest.raises(ValidationError, match="effective_from"):
                    read()
        for named in ("2020-01-01", date(2020, 1, 1)):
            for read in both_modes(annotation, {**good, "effective_from": named}):
                assert read().effective_from == date(2020, 1, 1)


def test_an_inclusivity_is_a_bool() -> None:
    for value in (1, "true", "yes"):
        for annotation, bad in (
            (IntervalRow, {**ROW, "lower_inclusive": value}),
            (SetIntervalBound, {**BOUND, "inclusive": value}),
        ):
            for read in both_modes(annotation, bad):
                with pytest.raises(ValidationError, match="inclusive"):
                    read()


# A table as the engine writes it in `program.interval_tables`, and as it
# lists it in `program.interface`.
TABLE = {
    "name": "bands",
    "input": "income",
    "boundary_dtype": "decimal",
    "rows": {"lower_inclusive": True, "upper_inclusive": False},
    "columns": {"rate": {"dtype": "decimal"}},
    "versions": [
        {
            "effective_from": "2020-01-01",
            "values": [
                {
                    "key": 1,
                    "lower": "0",
                    "upper": None,
                    "values": {"rate": {"kind": "decimal", "value": "0.1"}},
                }
            ],
        }
    ],
}
LISTED = {
    "name": "bands",
    "id": None,
    "boundary_dtype": "decimal",
    "columns": {"rate": {"dtype": "decimal", "unit": None}},
}


def artifact_of(tables: list[dict], listed: list[dict]) -> dict:
    return {
        "artifact_format_version": 3,
        "engine_version": "0.0.0",
        "engine_build": {"commit": None, "dirty": None},
        "program": {
            "units": [],
            "relations": [],
            "parameters": [],
            "derived": [],
            **({"interval_tables": tables} if tables else {}),
            "interface": {
                "entities": [],
                "inputs": [],
                "relations": [],
                **({"interval_tables": listed} if listed else {}),
            },
        },
        "metadata": {
            "evaluation_order": [],
            "fast_path": {"strategy": "generic_bulk", "compatible": True, "blockers": []},
            "input_catalog": [],
        },
    }


def test_a_compiled_program_carries_its_tables_as_the_engine_writes_them() -> None:
    artifact = artifact_of([TABLE], [LISTED])
    program = CompiledProgram.model_validate(artifact)
    (table,) = program.program.interval_tables
    assert isinstance(table, IntervalTable)
    assert table.versions[0].values[0].key == 1
    assert json.loads(program.model_dump_json(exclude_unset=True)) == artifact
    for options in ({}, {"exclude_defaults": True}, {"exclude_none": True}):
        written = json.loads(program.model_dump_json(**options))["program"]
        # The engine refuses a null citation path and a row with no bound.
        assert "corpus_citation_path" not in written["interval_tables"][0]
        assert written["interval_tables"][0]["versions"][0]["values"][0]["upper"] is None
        assert Program.model_validate(written).interval_tables == [table]
    # With no table there is no key, which a format-2 artifact cannot have.
    assert "interval_tables" not in Program().model_dump()
    without = CompiledProgram.model_validate(artifact_of([], []))
    assert "interval_tables" not in without.model_dump_json()


def edited(value: dict, path: tuple, to: typing.Any) -> dict:
    """``value`` with ``to`` at ``path``, or with nothing there for ``...``."""
    changed = copy.deepcopy(value)
    at = changed
    for key in path[:-1]:
        at = at[key]
    if to is ...:
        del at[path[-1]]
    else:
        at[path[-1]] = to
    return changed


FIRST = ("versions", 0)
CELLS = (*FIRST, "values", 0)


@pytest.mark.parametrize(
    ("path", "to"),
    [
        (("name",), ...),
        (("input",), ...),
        (("versions",), ...),
        (("versions",), []),
        (("other",), 1),
        (("allow_gaps",), "yes"),
        (("rows",), {"lower": True}),
        (("rows",), {"lower_inclusive": 1}),
        (("boundary_dtype",), "text"),
        (("boundary_dtype",), "judgment"),
        (("columns", "rate", "dtype"), "judgment"),
        (("columns", "rate", "dtype"), "rates"),
        (("columns", "rate", "units"), "USD"),
        ((*FIRST, "effective_from"), 20200101),
        ((*FIRST, "values"), []),
        ((*FIRST, "formula"), "1"),
        ((*CELLS, "key"), True),
        ((*CELLS, "key"), "1"),
        ((*CELLS, "key"), 2**63),
        ((*CELLS, "upper"), ...),
        ((*CELLS, "upper"), 10),
        ((*CELLS, "inclusive"), True),
    ],
)
def test_a_compiled_program_checks_its_tables(path: tuple, to: typing.Any) -> None:
    for artifact in (
        artifact_of([{}], [LISTED]),
        artifact_of([edited(TABLE, path, to)], [LISTED]),
    ):
        with pytest.raises(ValidationError, match="interval_tables"):
            CompiledProgram.model_validate(artifact)
        with pytest.raises(ValidationError, match="interval_tables"):
            CompiledProgram.model_validate_json(json.dumps(artifact))
        # A request carries a program of its own.
        with pytest.raises(ValidationError, match="interval_tables"):
            Program.model_validate(artifact["program"])


@pytest.mark.parametrize("name", sorted(models._RESERVED_COLUMNS))
def test_a_column_cannot_be_named_for_provenance(name: str) -> None:
    for artifact in (
        artifact_of([edited(TABLE, ("columns", name), {"dtype": "decimal"})], [LISTED]),
        artifact_of([TABLE], [edited(LISTED, ("columns", name), {"dtype": "decimal", "unit": None})]),
    ):
        with pytest.raises(ValidationError, match="cannot be named"):
            CompiledProgram.model_validate(artifact)


def test_the_models_and_the_schemas_take_the_same_types_keys_and_columns() -> None:
    def schema(name: str) -> dict:
        path = Path(__file__).resolve().parents[2] / "schemas" / f"{name}.schema.json"
        return json.loads(path.read_text(encoding="utf-8"))["$defs"]

    def types(model: type, field: str) -> set[str]:
        return set(typing.get_args(model.model_fields[field].annotation))

    artifact = schema("compiled-artifact.v3")
    for definition, table, column in (
        ("IntervalTableSpec", models.IntervalTable, models.IntervalColumn),
        ("InterfaceIntervalTable", models.InterfaceIntervalTable, models.InterfaceIntervalColumn),
    ):
        properties = artifact[definition]["properties"]
        assert set(properties["boundary_dtype"]["enum"]) == types(table, "boundary_dtype")
        assert set(properties["columns"]["propertyNames"]["not"]["enum"]) == models._RESERVED_COLUMNS
        cells = artifact[properties["columns"]["additionalProperties"]["$ref"].rsplit("/", 1)[-1]]
        assert set(cells["properties"]["dtype"]["enum"]) == types(column, "dtype")
    request = schema("compiled-execution-request.v1")
    keys = [artifact["IntervalRowSpec"], request["IntervalRowSpec"]]
    keys += request["IntervalTableOverride"]["oneOf"][:2]
    assert [
        (each["properties"]["key"]["minimum"], each["properties"]["key"]["maximum"])
        for each in keys
    ] == [(-(2**63), 2**63 - 1)] * 4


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
    # The engine loads what the model writes, however it is dumped.
    for options in ({}, {"exclude_defaults": True}, {"exclude_unset": True}):
        artifact.write_text(program.model_dump_json(**options))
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
