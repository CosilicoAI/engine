"""Check compiled calls at the subprocess boundary without running the engine."""
from __future__ import annotations

import subprocess
from unittest.mock import patch

import pytest

from axiom_rules_engine import (
    AxiomRulesEngine,
    Dataset,
    ExecutionMetadata,
    ExecutionResponse,
)


def _run_compiled(engine: AxiomRulesEngine) -> ExecutionResponse:
    return engine.run_compiled(
        artifact_path="artifact.json", mode="explain", dataset=Dataset(), queries=[]
    )


def _response() -> ExecutionResponse:
    return ExecutionResponse(
        metadata=ExecutionMetadata(requested_mode="explain", actual_mode="explain"),
        results=[],
    )


@pytest.mark.parametrize("timeout", [2.5, None])
def test_run_compiled_forwards_timeout(timeout: float | None) -> None:
    engine = AxiomRulesEngine(timeout=timeout)
    response = _response()
    process = subprocess.CompletedProcess(
        [], 0, stdout=response.model_dump_json(), stderr=""
    )

    with patch("axiom_rules_engine.client.subprocess.run", return_value=process) as run:
        assert _run_compiled(engine) == response

    run.assert_called_once()
    assert run.call_args.args[0][1] == "run-compiled"
    assert run.call_args.kwargs["timeout"] == timeout


def test_run_compiled_propagates_timeout_expired() -> None:
    engine = AxiomRulesEngine(timeout=2.5)
    expired = subprocess.TimeoutExpired(cmd="run-compiled", timeout=2.5)

    with patch("axiom_rules_engine.client.subprocess.run", side_effect=expired):
        with pytest.raises(subprocess.TimeoutExpired) as caught:
            _run_compiled(engine)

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
    stderr: str, stdout: str, expected: str
) -> None:
    process = subprocess.CompletedProcess([], 2, stdout=stdout, stderr=stderr)

    with patch("axiom_rules_engine.client.subprocess.run", return_value=process) as run:
        with pytest.raises(RuntimeError) as caught:
            _run_compiled(AxiomRulesEngine())

    assert not run.call_args.kwargs.get("check", False)
    assert str(caught.value) == expected
