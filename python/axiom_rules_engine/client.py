from __future__ import annotations

import os
import subprocess
from pathlib import Path
from typing import Iterable, Literal

from .models import (
    CompiledExecutionRequest,
    CompiledProgram,
    Dataset,
    ExecutionMode,
    ExecutionQuery,
    ExecutionRequest,
    ExecutionResponse,
    IntervalTableOverride,
    Program,
    RelationBinding,
)


DEFAULT_TIMEOUT_SECONDS = 600.0


def engine_path(binary_path: str | Path) -> Path:
    """Return ``binary_path`` as a ``Path`` that runs the same file.

    ``Path("./engine")`` is ``Path("engine")``, which ``subprocess`` looks up on
    ``PATH``. A string like that becomes absolute, so it still names the file in
    the working directory.
    """
    path = Path(binary_path)
    if len(path.parts) == 1 and os.fspath(binary_path).startswith(("./", f".{os.sep}")):
        return path.absolute()
    return path


class AxiomRulesEngine:
    def __init__(
        self,
        binary_path: str | Path = "target/debug/axiom-rules-engine",
        *,
        timeout: float | None = DEFAULT_TIMEOUT_SECONDS,
    ) -> None:
        """Wrap the Rust engine binary.

        A bare ``binary_path`` such as ``"engine"`` is looked up on ``PATH``.
        ``"./engine"`` is the file in the current working directory.

        ``timeout`` bounds every engine subprocess in seconds so a
        pathological program cannot hang the caller; ``None`` disables the
        bound. On expiry the engine process is killed and
        ``subprocess.TimeoutExpired`` is raised.
        """
        self.binary_path = engine_path(binary_path)
        self.timeout = timeout

    def execute(self, request: ExecutionRequest) -> ExecutionResponse:
        process = subprocess.run(
            [str(self.binary_path)],
            input=request.model_dump_json(exclude_none=True),
            text=True,
            capture_output=True,
            check=False,
            timeout=self.timeout,
        )
        if process.returncode != 0:
            stderr = process.stderr.strip() or "Axiom Rules Engine executable failed"
            raise RuntimeError(stderr)
        return ExecutionResponse.model_validate_json(process.stdout)

    def execute_compiled(
        self,
        *,
        artifact_path: str | Path,
        request: CompiledExecutionRequest,
        accept_artifact_format: Literal[2] | None = None,
    ) -> ExecutionResponse:
        """Run a compiled artifact.

        The artifact must be format 3. ``accept_artifact_format=2`` also
        runs a format-2 artifact, unchanged, through the engine's format-2
        compatibility loader; the engine notes that on stderr.
        """
        argv = [
            str(self.binary_path),
            "run-compiled",
            "--artifact",
            str(Path(artifact_path)),
        ]
        if accept_artifact_format is not None:
            if accept_artifact_format != 2:
                raise ValueError(
                    "accept_artifact_format accepts only 2, the format the engine "
                    "reads through its compatibility loader"
                )
            argv.extend(["--accept-artifact-format", "2"])
        process = subprocess.run(
            argv,
            input=request.model_dump_json(exclude_none=True),
            text=True,
            capture_output=True,
            check=False,
            timeout=self.timeout,
        )
        if process.returncode != 0:
            stderr = process.stderr.strip() or "Axiom Rules Engine executable failed"
            raise RuntimeError(stderr)
        return ExecutionResponse.model_validate_json(process.stdout)

    def compile(
        self,
        *,
        program_path: str | Path,
        rulespec_roots: tuple[str | Path, ...],
        output_path: str | Path,
    ) -> CompiledProgram:
        return self._compile_file(
            command="compile",
            program_path=program_path,
            rulespec_roots=rulespec_roots,
            output_path=output_path,
        )

    def compile_composed(
        self,
        *,
        program_path: str | Path,
        rulespec_roots: tuple[str | Path, ...],
        output_path: str | Path,
    ) -> CompiledProgram:
        return self._compile_file(
            command="compile-composed",
            program_path=program_path,
            rulespec_roots=rulespec_roots,
            output_path=output_path,
        )

    def _compile_file(
        self,
        *,
        command: str,
        program_path: str | Path,
        rulespec_roots: tuple[str | Path, ...],
        output_path: str | Path,
    ) -> CompiledProgram:
        if not rulespec_roots:
            raise ValueError("at least one explicit rulespec-<country> root is required")
        argv = [
            str(self.binary_path),
            command,
            "--program",
            str(Path(program_path)),
            "--output",
            str(Path(output_path)),
        ]
        for root in rulespec_roots:
            argv.extend(["--rulespec-root", str(Path(root))])
        process = subprocess.run(
            argv,
            text=True,
            capture_output=True,
            check=False,
            timeout=self.timeout,
        )
        if process.returncode != 0:
            stderr = process.stderr.strip() or "Axiom Rules Engine compile failed"
            raise RuntimeError(stderr)
        return CompiledProgram.model_validate_json(Path(output_path).read_text())

    def run(
        self,
        *,
        mode: ExecutionMode,
        program: Program,
        dataset: Dataset,
        queries: list[ExecutionQuery],
        relation_binding: RelationBinding = "strict",
    ) -> ExecutionResponse:
        return self.execute(
            ExecutionRequest(
                mode=mode,
                program=program,
                dataset=dataset,
                queries=queries,
                relation_binding=relation_binding,
            )
        )

    def run_compiled(
        self,
        *,
        mode: ExecutionMode,
        artifact_path: str | Path,
        dataset: Dataset,
        queries: list[ExecutionQuery],
        relation_binding: RelationBinding = "strict",
        accept_artifact_format: Literal[2] | None = None,
        interval_table_overrides: Iterable[IntervalTableOverride] = (),
    ) -> ExecutionResponse:
        return self.execute_compiled(
            artifact_path=artifact_path,
            request=CompiledExecutionRequest(
                mode=mode,
                dataset=dataset,
                queries=queries,
                relation_binding=relation_binding,
                interval_table_overrides=list(interval_table_overrides),
            ),
            accept_artifact_format=accept_artifact_format,
        )
