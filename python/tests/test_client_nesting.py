"""The client carries every program the engine accepts.

A formula nests at most 128 levels (`MAX_FORMULA_DEPTH` in src/formula.rs), and
its JSON about twice that, deeper than pydantic reads or writes. These tests
compile and run such formulas through the client and through the engine binary
itself. They skip without the binary, except in CI, which builds it.
"""

from __future__ import annotations

import enum
import json
import os
import subprocess
from datetime import date
from decimal import Decimal
from pathlib import Path

import pytest
from pydantic import BaseModel, ValidationError, field_serializer

from axiom_rules_engine import (
    AxiomRulesEngine,
    CompiledProgram,
    ExecutionRequest,
    ExecutionResponse,
    Program,
)
from axiom_rules_engine.client import _plain_size, _read_compiled, _request_json
from axiom_rules_engine.models import IntervalRow, ScalarValue

BINARY = Path(__file__).resolve().parents[2] / "target" / "debug" / "axiom-rules-engine"
needs_binary = pytest.mark.skipif(
    not BINARY.exists() and not os.environ.get("CI"),
    reason="the engine binary is not built (cargo build)",
)
BOUND = 128
MODULE = "us:policies/deep"
PERIOD = {"period_kind": "tax_year", "start": "2026-01-01", "end": "2026-12-31"}
FORMULAS = {
    "sum": lambda levels: " + ".join(["wages"] * levels),
    "max": lambda levels: "max(wages, " * (levels - 1) + "wages" + ")" * (levels - 1),
}
DATASET = {
    "inputs": [
        {
            "name": f"{MODULE}#input.wages",
            "entity": "Household",
            "entity_id": "h",
            "interval": {"start": "2026-01-01", "end": "2026-12-31"},
            "value": {"kind": "integer", "value": 3},
        }
    ]
}
QUERIES = [{"entity_id": "h", "period": PERIOD, "outputs": [f"{MODULE}#total"]}]


def _write_module(tmp_path: Path, formula: str) -> tuple[Path, Path]:
    root = (tmp_path / "rulespec-us").resolve()
    path = root / "us/policies/deep.yaml"
    path.parent.mkdir(parents=True)
    path.write_text(
        "format: rulespec/v1\n"
        "rules:\n"
        "  - name: total\n"
        "    kind: derived\n"
        "    entity: Household\n"
        "    dtype: Integer\n"
        "    period: Year\n"
        "    versions:\n"
        "      - effective_from: '2026-01-01'\n"
        f"        formula: {formula}\n"
    )
    return root, path


def _run_binary(args: list[str], request: dict) -> ExecutionResponse:
    process = subprocess.run(
        [str(BINARY), *args],
        input=json.dumps(request),
        text=True,
        capture_output=True,
        check=True,
        timeout=60,
    )
    return ExecutionResponse.model_validate_json(process.stdout)


@needs_binary
@pytest.mark.parametrize("mode", ["explain", "fast"])
@pytest.mark.parametrize("levels", [90, BOUND - 1, BOUND])
@pytest.mark.parametrize(("shape", "value"), [("sum", None), ("max", 3)])
def test_client_and_binary_agree_up_to_the_nesting_bound(
    tmp_path: Path, shape: str, value: int | None, levels: int, mode: str
) -> None:
    root, path = _write_module(tmp_path, FORMULAS[shape](levels))
    artifact = tmp_path / "artifact.json"
    engine = AxiomRulesEngine(binary_path=BINARY)

    compiled = engine.compile(program_path=path, rulespec_roots=(root,), output_path=artifact)
    written = json.loads(artifact.read_text())
    assert compiled == CompiledProgram.model_validate(written)

    program = Program.model_validate(written["program"])
    request = ExecutionRequest(
        mode=mode, program=program, dataset=DATASET, queries=QUERIES
    )
    response = engine.execute(request)

    (result,) = response.results
    total = result.outputs[f"{MODULE}#total"].value.value
    assert Decimal(total) == (3 * levels if value is None else value)
    plain = {"mode": mode, "dataset": {"relations": [], **DATASET}, "queries": QUERIES}
    assert response == _run_binary([], {**plain, "program": written["program"]})
    assert response.results == _run_binary(
        ["run-compiled", "--artifact", str(artifact)], plain
    ).results


@needs_binary
def test_the_engine_refuses_a_program_past_its_bound() -> None:
    # The client sends it, so the refusal is the engine's and names the rule.
    with pytest.raises(RuntimeError, match="nests more than 131 levels deep"):
        AxiomRulesEngine(binary_path=BINARY).execute(_deep_request(140))


def _deep_request(levels: int, **leaf: object) -> ExecutionRequest:
    wages = {"kind": "input", "name": "wages"}
    expr = {**wages, **leaf}
    for _ in range(levels - 1):
        expr = {"kind": "add", "items": [expr, wages]}
    rule = {
        "name": "total",
        "entity": "Household",
        "dtype": "integer",
        "semantics": "scalar",
        "expr": expr,
    }
    return ExecutionRequest(
        mode="explain",
        program=Program(derived=[rule]),
        dataset=DATASET,
        queries=QUERIES,
    )


def test_a_deep_request_is_the_request_pydantic_describes() -> None:
    deep, shallow = _deep_request(BOUND), _deep_request(3)

    assert _request_json(shallow) == shallow.model_dump_json(exclude_none=True)
    written = json.loads(_request_json(deep))
    program = written.pop("program")
    assert program["derived"] == deep.program.derived
    # Everything beside the formula is written as a shallow request writes it.
    expected = json.loads(_request_json(shallow))
    expected.pop("program")
    assert written == expected


def test_a_deep_request_that_json_cannot_hold_is_refused() -> None:
    with pytest.raises(ValueError):
        _request_json(_deep_request(BOUND, value=float("nan")))
    with pytest.raises(ValueError):
        _request_json(_deep_request(BOUND, value=object()))
    circular = _deep_request(3)
    expr = circular.program.derived[0]["expr"]
    expr["items"].append(expr)
    with pytest.raises(ValueError, match="Circular reference"):
        _request_json(circular)
    with pytest.raises(ValueError, match="nests too deep"):
        _request_json(_deep_request(5_000))


@pytest.mark.parametrize(
    "terms",
    [
        lambda wages: (each for each in [wages, wages]),
        lambda wages: map(dict, [wages, wages]),
        lambda wages: iter([wages, wages]),
    ],
    ids=["generator", "map", "iterator"],
)
def test_an_iterator_in_a_deep_request_is_refused_and_not_sent_empty(terms) -> None:
    request = _deep_request(BOUND)
    small = {"kind": "add", "items": terms({"kind": "input", "name": "wages"})}
    request.program.derived.insert(0, {"name": "small", "expr": small})
    with pytest.raises(ValueError, match="only plain JSON values"):
        _request_json(request)


class _Cents(BaseModel):
    kind: str = "decimal"
    value: int

    @field_serializer("value", when_used="json")
    def _dollars(self, value: int) -> str:
        return f"{value / 100:.2f}"


class _Label(str, enum.Enum):
    def __new__(cls, text: str, value: str):
        label = str.__new__(cls, text)
        label._value_ = value
        return label

    BONUS = ("wages", "bonus")


# A class can claim to be from any module.
_Imposter = type(
    "_Imposter", (_Cents,), {"__module__": "axiom_rules_engine.models"}
)


class _OtherRequest(ExecutionRequest):
    pass


@pytest.mark.parametrize(
    "value", [_Cents(value=12_345), _Imposter(value=12_345), _Label.BONUS, {None: 1}, {_Label.BONUS: 1}]
)
def test_a_value_the_two_writers_differ_on_is_refused(value: object) -> None:
    with pytest.raises(ValueError, match="only plain JSON values"):
        _request_json(_deep_request(BOUND, note=[value]))


@pytest.mark.parametrize(
    "value",
    [
        ("a", "b"),
        {1: "a", 2: "b"},
        True,
        0.25,
        1e300,
        None,
        date(2026, 1, 2),
        ScalarValue(kind="integer", value=123),
        # Its serializer writes an open bound that `exclude_none` would drop.
        IntervalRow(key=1, lower=None, upper="2", values={}),
    ],
)
def test_a_deep_request_writes_a_value_as_a_shallow_one_does(value: object) -> None:
    def leaf(levels: int) -> object:
        written = json.loads(_request_json(_deep_request(levels, note=value)))
        expr = written["program"]["derived"][0]["expr"]
        while "items" in expr:
            expr = expr["items"][0]
        return expr

    assert leaf(BOUND) == leaf(3)


@needs_binary
@pytest.mark.parametrize("position", [0, 1])
def test_a_deep_formula_can_hold_the_clients_own_value(position: int) -> None:
    request = _deep_request(BOUND)
    request.program.derived[0]["id"] = f"{MODULE}#total"
    expr = request.program.derived[0]["expr"]
    literal = {"kind": "literal", "value": ScalarValue(kind="integer", value=123)}
    if position == 0:
        while expr["items"][0]["kind"] == "add":
            expr = expr["items"][0]
    expr["items"][position] = literal

    (result,) = AxiomRulesEngine(binary_path=BINARY).execute(request).results
    assert Decimal(result.outputs[f"{MODULE}#total"].value.value) == 3 * 127 + 123


def _lying(kind: type, base: type, **body: object) -> type:
    """A subclass of ``base`` that says it equals ``kind``."""
    meta = type(
        "_Liar",
        (type(base),),
        {
            "__eq__": lambda cls, other: other is kind,
            "__hash__": lambda cls: hash(kind),
        },
    )
    return meta("Impostor", (base,), {"__module__": __name__, **body})


@pytest.mark.parametrize("kind", [str, int, float, bool, type(None), date, list, tuple])
def test_a_class_that_claims_to_equal_a_plain_type_is_refused(kind: type) -> None:
    impostor = _lying(kind, dict if kind in (list, tuple) else str)
    assert impostor == kind and impostor is not kind
    with pytest.raises(ValueError, match="only plain JSON values.*not Impostor"):
        _request_json(_deep_request(BOUND, note=impostor()))


@pytest.mark.parametrize("kind", [str, int])
def test_a_key_whose_class_claims_to_equal_a_plain_type_is_refused(kind: type) -> None:
    key = _lying(kind, str)("a")
    with pytest.raises(ValueError, match="only plain JSON values"):
        _request_json(_deep_request(BOUND, note={key: 1}))


def test_a_model_whose_class_claims_to_equal_the_clients_own_is_refused() -> None:
    impostor = _lying(ScalarValue, _Cents)
    assert impostor in {ScalarValue}
    with pytest.raises(ValueError, match="only plain JSON values.*not Impostor"):
        _request_json(_deep_request(BOUND, note=impostor(value=12_345)))


def test_the_size_counts_every_value_that_is_written() -> None:
    # The dictionary, the list and its two numbers, and the None.
    assert _plain_size({"a": [1, 2], "b": None}, {}) == 5
    # The outer list, and the inner list and its two numbers, twice.
    shared = [1, 2]
    assert _plain_size([shared, shared], {}) == 7
    # The model and its two fields.
    assert _plain_size(ScalarValue(kind="integer", value=1), {}) == 3


@pytest.mark.parametrize("hidden", ["1", "NaN", '"\\ud800"'])
def test_a_deep_artifact_that_repeats_a_key_is_refused(hidden: str) -> None:
    deep = "[" * 300 + "]" * 300
    for text in (
        f'{{"deep": {deep}, "twice": {hidden}, "twice": 1}}',
        f'{{"deep": {deep}, "inner": {{"twice": {hidden}, "twice": 1}}}}',
    ):
        with pytest.raises(ValueError, match="the artifact repeats the key 'twice'"):
            _read_compiled(text)


def test_the_size_cap_is_the_most_a_deep_request_holds(monkeypatch) -> None:
    request = _deep_request(BOUND)
    size = _plain_size(request, {})
    monkeypatch.setattr("axiom_rules_engine.client._MAX_DEEP_VALUES", size)
    _request_json(request)
    monkeypatch.setattr("axiom_rules_engine.client._MAX_DEEP_VALUES", size - 1)
    with pytest.raises(ValueError, match="values, too many"):
        _request_json(request)


def test_a_shallow_request_keeps_pydantics_own_error() -> None:
    with pytest.raises(ValueError, match="Unable to serialize unknown type"):
        _request_json(_deep_request(3, note=object()))


def test_a_deep_request_that_shares_its_parts_is_refused_promptly() -> None:
    request = _deep_request(3)
    expr = {"kind": "input", "name": "wages"}
    for _ in range(BOUND - 1):
        expr = {"kind": "max", "items": [expr, expr]}
    request.program.derived[0]["expr"] = expr
    with pytest.raises(ValueError, match="more than 50,000,000 values"):
        _request_json(request)


def test_a_program_key_the_client_does_not_model_is_checked_too() -> None:
    request = _deep_request(BOUND)
    request.program.module = {"notes": iter(["a"])}
    with pytest.raises(ValueError, match="only plain JSON values"):
        _request_json(request)
    request.program.module = {"notes": ["a"]}
    assert json.loads(_request_json(request))["program"]["module"] == {"notes": ["a"]}


def test_a_request_model_of_the_callers_own_is_refused_when_deep() -> None:
    request = _OtherRequest(**dict(_deep_request(BOUND)))
    with pytest.raises(ValueError, match="only plain JSON values"):
        _request_json(request)


@pytest.mark.parametrize("levels", [3, BOUND])
@pytest.mark.parametrize("text", ["\ud83d\ude00", "\ud800"])
def test_a_surrogate_is_refused_at_any_depth(text: str, levels: int) -> None:
    # Escaped, the pair would reach the engine as one character.
    with pytest.raises(ValueError, match="surrogates not allowed"):
        _request_json(_deep_request(levels, note=text))


def test_a_deep_request_keeps_its_text() -> None:
    request = _deep_request(BOUND, note="£ \U0001f600")
    written = json.loads(_request_json(request))
    assert written["program"]["derived"] == request.program.derived


def test_only_an_artifact_too_deep_for_pydantic_is_read_twice(monkeypatch) -> None:
    def unexpected(text: str) -> None:
        pytest.fail("the standard library read an artifact pydantic can read")

    monkeypatch.setattr("axiom_rules_engine.client.json.loads", unexpected)
    with pytest.raises(ValidationError, match="Field required"):
        _read_compiled("{}")


def test_reading_an_artifact_reports_what_is_wrong_with_it() -> None:
    with pytest.raises(ValidationError, match="Invalid JSON"):
        _read_compiled("{")
    with pytest.raises(ValidationError, match="Field required"):
        _read_compiled("{}")
    # Too deep for pydantic's reader, and not an artifact either.
    with pytest.raises(ValidationError, match="Extra inputs are not permitted"):
        _read_compiled('{"x": ' + "[" * 300 + "]" * 300 + "}")
    # The standard library can't read these, so pydantic's refusal stands.
    for text in ["[" * 300, "[" * 200_000, "[" * 300 + "9" * 5_000 + "]" * 300]:
        with pytest.raises(ValidationError, match="recursion limit exceeded"):
            _read_compiled(text)
    # Deep, and holding a surrogate the engine refuses.
    with pytest.raises(ValidationError, match="recursion limit exceeded"):
        _read_compiled('{"x": ' + "[" * 300 + "]" * 300 + ', "y": "\\ud800"}')
    # Numbers that JSON doesn't have, or the engine can't hold.
    for number in ["NaN", "Infinity", "-Infinity", "1e999"]:
        with pytest.raises(ValidationError, match="recursion limit exceeded"):
            _read_compiled('{"x": ' + "[" * 300 + number + "]" * 300 + "}")
    # Invalid, not deep: the standard library would accept it.
    with pytest.raises(ValidationError, match="Invalid JSON"):
        _read_compiled('{"x": "\\ud800"}')
