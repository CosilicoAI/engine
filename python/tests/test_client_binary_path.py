"""Check executable selection without starting an engine process."""
from __future__ import annotations

import subprocess
from pathlib import Path
from unittest.mock import patch

import pytest

from axiom_rules_engine.client import AxiomRulesEngine
from axiom_rules_engine.loader import load_composed_program, load_program
from axiom_rules_engine.models import (
    CompiledExecutionRequest,
    Dataset,
    ExecutionMetadata,
    ExecutionRequest,
    ExecutionResponse,
    Program,
)


def _executable(engine: AxiomRulesEngine, compiled: bool) -> str:
    response = ExecutionResponse(
        metadata=ExecutionMetadata(requested_mode="explain", actual_mode="explain"),
        results=[],
    )
    process = subprocess.CompletedProcess(
        [], 0, stdout=response.model_dump_json(), stderr=""
    )
    with patch("axiom_rules_engine.client.subprocess.run", return_value=process) as run:
        if compiled:
            engine.execute_compiled(
                artifact_path="nonexistent-artifact.json",
                request=CompiledExecutionRequest(
                    mode="explain", dataset=Dataset(), queries=[]
                ),
            )
        else:
            engine.execute(
                ExecutionRequest(
                    mode="explain", program=Program(), dataset=Dataset(), queries=[]
                )
            )
    run.assert_called_once()
    return run.call_args.args[0][0]


@pytest.mark.parametrize("compiled", [False, True])
@pytest.mark.parametrize(
    "binary_path",
    [
        "./missing-engine",
        "/bin/missing-engine",
        "bin/missing-engine",
        "missing-engine",
        Path("bin/missing-engine"),
        None,
    ],
)
def test_binary_path_preserves_executable(
    binary_path: str | Path | None, compiled: bool
) -> None:
    if binary_path is None:
        engine = AxiomRulesEngine()
        expected = "target/debug/axiom-rules-engine"
    else:
        engine = AxiomRulesEngine(binary_path=binary_path)
        expected = str(binary_path)

    assert engine.binary_path == Path(expected)
    assert _executable(engine, compiled) == expected


@pytest.mark.parametrize("load", [load_program, load_composed_program])
@pytest.mark.parametrize(
    "binary_path",
    ["./missing-engine", "bin/./missing-engine", "missing-engine", Path("bin/engine")],
)
def test_loaders_preserve_executable(load, binary_path: str | Path) -> None:
    process = subprocess.CompletedProcess([], 1, stdout="", stderr="stopped")
    with patch("axiom_rules_engine.loader.subprocess.run", return_value=process) as run:
        with pytest.raises(RuntimeError, match="stopped"):
            load("program.yaml", rulespec_roots=("rulespec-us",), binary_path=binary_path)
    assert run.call_args.args[0][0] == str(binary_path)


def test_compile_preserves_executable() -> None:
    process = subprocess.CompletedProcess([], 1, stdout="", stderr="stopped")
    engine = AxiomRulesEngine(binary_path="./missing-engine")
    with patch("axiom_rules_engine.client.subprocess.run", return_value=process) as run:
        with pytest.raises(RuntimeError, match="stopped"):
            engine.compile(
                program_path="program.yaml",
                rulespec_roots=("rulespec-us",),
                output_path="program.json",
            )
    assert run.call_args.args[0][0] == "./missing-engine"


@pytest.mark.parametrize("compiled", [False, True])
def test_binary_path_can_be_reassigned(compiled: bool) -> None:
    engine = AxiomRulesEngine(binary_path="./missing-engine")
    engine.binary_path = Path("missing-engine")
    assert _executable(engine, compiled) == "missing-engine"

    engine.binary_path = "./other-engine"
    assert _executable(engine, compiled) == "./other-engine"
