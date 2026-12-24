from __future__ import annotations

import json
import os
import subprocess
from datetime import date
from pathlib import Path
from typing import Iterable, Literal

from pydantic import BaseModel, ValidationError
from pydantic_core import PydanticSerializationError

from . import models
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


def _request_json(request: BaseModel) -> str:
    """Write a request, however deep its program nests.

    Pydantic refuses to write JSON nested more than about 255 levels. A formula
    at the engine's bound of 128 levels nests deeper than that, so the
    standard library writes what pydantic doesn't, if it holds only values
    that both write alike.
    """
    try:
        return request.model_dump_json(exclude_none=True)
    except PydanticSerializationError as error:
        if "depth exceeded" not in str(error):
            raise
    try:
        if _plain_size(request, {}) > _MAX_DEEP_VALUES:
            raise ValueError(
                f"the request holds more than {_MAX_DEEP_VALUES:,} values, too "
                "many to write when it nests this deep"
            )
        text = json.dumps(
            request.model_dump(exclude_none=True),
            default=_plain,
            allow_nan=False,
            ensure_ascii=False,
        )
    except RecursionError as error:
        raise ValueError("the request nests too deep to write as JSON") from error
    # Refuses a surrogate, as pydantic does. Escaped, a pair of them would reach
    # the engine as another character.
    text.encode()
    return text


# The client's own cap: a program that shares its parts, each twice at every
# level, would never finish writing. The engine takes at most 100,000 nodes in one
# expression.
_MAX_DEEP_VALUES = 50_000_000


# The client's own models: only these write in Python as in JSON.
_MODELS = tuple(
    model
    for model in vars(models).values()
    if isinstance(model, type) and issubclass(model, BaseModel)
)


def _plain(value: date | BaseModel) -> object:
    """What JSON holds for the values `_plain_size` allows and `json` can't write.
    Pydantic leaves a model as it is where a formula nests deep."""
    if type(value) is date:
        return value.isoformat()
    return value.model_dump(exclude_none=True)


def _is_any(kind: type, types: tuple[type, ...]) -> bool:
    """Whether ``kind`` is one of ``types`` itself. ``in`` would also ask the
    class whether it equals one, and a class can answer what it likes."""
    return any(kind is each for each in types)


def _plain_size(value: object, sizes: dict[int, int]) -> int:
    """Count the values in ``value``, and refuse one that pydantic's JSON and the
    standard library's could write differently. Exact types only: a subclass or
    another model may have a serializer of its own, and pydantic has by now used
    up any iterator.

    A list, dictionary or model counts as one, plus what each of its items or
    fields counts. Keys don't count, and a field that is ``None`` does. A shared
    part counts each time it appears, as it is written, but is walked once:
    ``sizes`` keeps each container's count by its id.
    """
    kind = type(value)
    if _is_any(kind, (str, int, float, bool, type(None), date)):
        return 1
    if id(value) in sizes:
        return sizes[id(value)]
    if _is_any(kind, (list, tuple)):
        children = value
    elif kind is dict and all(_is_any(type(key), (str, int)) for key in value):
        children = value.values()
    elif _is_any(kind, _MODELS):
        children = [*vars(value).values(), *(value.model_extra or {}).values()]
    else:
        raise ValueError(
            "a request nested this deep can hold only plain JSON values and "
            f"dates, with text or integer keys, not {kind.__name__}"
        )
    size = 1
    for child in children:
        size += _plain_size(child, sizes)
    sizes[id(value)] = size
    return size


class _RepeatedKey(ValueError):
    pass


def _unique_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    held: dict[str, object] = {}
    for key, value in pairs:
        if key in held:
            raise _RepeatedKey(f"the artifact repeats the key {key[:64]!r} in one object")
        held[key] = value
    return held


def _read_compiled(text: str) -> CompiledProgram:
    """Read an artifact, however deep its program nests. Pydantic's own JSON
    reader stops at about 200 levels, and the standard library's doesn't."""
    try:
        return CompiledProgram.model_validate_json(text)
    except ValidationError as error:
        if "recursion limit exceeded" not in str(error.errors()[0].get("ctx")):
            raise
        try:
            # A repeated key would hide its first value from the checks below.
            artifact = json.loads(text, object_pairs_hook=_unique_keys)
            # Refuses what the engine refuses and the standard library reads: an
            # escaped surrogate, NaN and an infinity.
            json.dumps(artifact, ensure_ascii=False, allow_nan=False).encode()
        except _RepeatedKey:
            raise
        except (ValueError, RecursionError):
            raise error from None
        return CompiledProgram.model_validate(artifact)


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
            input=_request_json(request),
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
        return _read_compiled(Path(output_path).read_text())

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
