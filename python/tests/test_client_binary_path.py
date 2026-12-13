"""Check which executable each entry point runs, using stand-in scripts."""
from __future__ import annotations

import os
from pathlib import Path

import pytest

from axiom_rules_engine import AxiomRulesEngine, load_composed_program, load_program
from axiom_rules_engine.models import (
    CompiledExecutionRequest,
    Dataset,
    ExecutionRequest,
    Program,
)

ROOTS = ("rulespec-us",)


def _execute(engine: AxiomRulesEngine) -> None:
    engine.execute(
        ExecutionRequest(mode="explain", program=Program(), dataset=Dataset(), queries=[])
    )


def _execute_compiled(engine: AxiomRulesEngine) -> None:
    engine.execute_compiled(
        artifact_path="program.json",
        request=CompiledExecutionRequest(mode="explain", dataset=Dataset(), queries=[]),
    )


def _compile(engine: AxiomRulesEngine) -> None:
    engine.compile(
        program_path="program.yaml", rulespec_roots=ROOTS, output_path="program.json"
    )


ENTRY_POINTS = {
    "execute": lambda path: _execute(AxiomRulesEngine(binary_path=path)),
    "execute_compiled": lambda path: _execute_compiled(AxiomRulesEngine(binary_path=path)),
    "compile": lambda path: _compile(AxiomRulesEngine(binary_path=path)),
    "load_program": lambda path: load_program(
        "program.yaml", rulespec_roots=ROOTS, binary_path=path
    ),
    "load_composed_program": lambda path: load_composed_program(
        "program.yaml", rulespec_roots=ROOTS, binary_path=path
    ),
}


@pytest.fixture(autouse=True)
def engines(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Put one ``engine`` in the working directory, one below it and one on PATH."""
    scripts = {"work": "working directory", "work/sub": "subfolder", "bin": "PATH"}
    for folder, name in scripts.items():
        script = tmp_path / folder / "engine"
        script.parent.mkdir(exist_ok=True)
        script.write_text(f"#!/bin/sh\necho 'ran: {name}' >&2\nexit 1\n")
        script.chmod(0o755)
    monkeypatch.chdir(tmp_path / "work")
    monkeypatch.setenv("PATH", str(tmp_path / "bin"), prepend=os.pathsep)


@pytest.mark.parametrize("entry_point", ENTRY_POINTS)
@pytest.mark.parametrize(
    ("binary_path", "ran"),
    [
        ("./engine", "working directory"),
        (".//engine", "working directory"),
        ("../work/engine", "working directory"),
        ("sub/engine", "subfolder"),
        ("./sub/engine", "subfolder"),
        (Path("sub/engine"), "subfolder"),
        ("engine", "PATH"),
        (Path("engine"), "PATH"),
    ],
)
def test_runs_the_engine_the_path_names(
    entry_point: str, binary_path: str | Path, ran: str
) -> None:
    with pytest.raises(RuntimeError, match=f"ran: {ran}"):
        ENTRY_POINTS[entry_point](binary_path)


def test_binary_path_can_be_reused_and_reassigned() -> None:
    engine = AxiomRulesEngine(binary_path="./engine")
    assert isinstance(engine.binary_path, Path)
    with pytest.raises(RuntimeError, match="ran: working directory"):
        load_program("program.yaml", rulespec_roots=ROOTS, binary_path=engine.binary_path)

    engine.binary_path = Path("engine")
    with pytest.raises(RuntimeError, match="ran: PATH"):
        _execute(engine)


def test_other_paths_are_kept_as_given() -> None:
    assert AxiomRulesEngine().binary_path == Path("target/debug/axiom-rules-engine")
    for path in ("engine", "sub/engine", "/opt/engine"):
        assert AxiomRulesEngine(binary_path=path).binary_path == Path(path)
