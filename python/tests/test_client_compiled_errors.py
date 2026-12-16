"""Check compiled calls at the subprocess boundary without running the engine."""
from __future__ import annotations

import json
import subprocess
from pathlib import Path
from unittest.mock import patch

import pytest

from axiom_rules_engine import (
    AxiomRulesEngine,
    CompiledExecutionRequest,
    Dataset,
    ExecutionMetadata,
    ExecutionResponse,
)


def _run_compiled(tmp_path: Path, timeout: float | None = 2.5) -> ExecutionResponse:
    engine = AxiomRulesEngine(binary_path=tmp_path / "missing-engine", timeout=timeout)
    return engine.run_compiled(
        artifact_path="artifact.json", mode="explain", dataset=Dataset(), queries=[]
    )


def _response() -> ExecutionResponse:
    return ExecutionResponse(
        metadata=ExecutionMetadata(requested_mode="explain", actual_mode="explain"),
        results=[],
    )


@pytest.mark.parametrize("timeout", [2.5, None])
def test_run_compiled_forwards_timeout(tmp_path: Path, timeout: float | None) -> None:
    response = _response()
    process = subprocess.CompletedProcess(
        [], 0, stdout=response.model_dump_json(), stderr=""
    )

    with patch("axiom_rules_engine.client.subprocess.run", return_value=process) as run:
        assert _run_compiled(tmp_path, timeout) == response

    run.assert_called_once()
    assert run.call_args.args[0] == [
        str(tmp_path / "missing-engine"),
        "run-compiled",
        "--artifact",
        "artifact.json",
    ]
    kwargs = run.call_args.kwargs
    assert kwargs["timeout"] == timeout
    assert kwargs["text"] is True
    assert kwargs["capture_output"] is True
    expected = CompiledExecutionRequest(mode="explain", dataset=Dataset(), queries=[])
    assert json.loads(kwargs["input"]) == expected.model_dump(
        mode="json", exclude_none=True
    )


def test_run_compiled_propagates_timeout_expired(tmp_path: Path) -> None:
    expired = subprocess.TimeoutExpired(cmd="run-compiled", timeout=2.5)

    with patch("axiom_rules_engine.client.subprocess.run", side_effect=expired):
        with pytest.raises(subprocess.TimeoutExpired) as caught:
            _run_compiled(tmp_path)

    assert caught.value is expired


@pytest.mark.parametrize(
    ("stderr", "stdout", "expected"),
    [
        # A valid response cannot turn a nonzero exit into a success.
        (
            "  cannot read artifact\n",
            _response().model_dump_json(),
            "cannot read artifact",
        ),
        # Malformed output must not mask the process error either.
        ("", "invalid JSON", "Axiom Rules Engine executable failed"),
        (" \t\n", "", "Axiom Rules Engine executable failed"),
    ],
)
def test_run_compiled_reports_nonzero_exit(
    tmp_path: Path, stderr: str, stdout: str, expected: str
) -> None:
    process = subprocess.CompletedProcess([], 2, stdout=stdout, stderr=stderr)

    with patch("axiom_rules_engine.client.subprocess.run", return_value=process) as run:
        with pytest.raises(RuntimeError) as caught:
            _run_compiled(tmp_path)

    assert not run.call_args.kwargs.get("check", False)
    assert str(caught.value) == expected
