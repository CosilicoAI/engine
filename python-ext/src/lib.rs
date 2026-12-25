use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};

use axiom_rules_engine::compile::{CompileError, CompiledProgramArtifact, EngineBuild};
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseParameterPin, DenseRelationBatchSpec,
    DenseRelationKey, DenseRelationSchema,
};
use axiom_rules_engine::interval_table::overrides_from_json;
use axiom_rules_engine::model::ScalarValue;
use axiom_rules_engine::model::{JudgmentOutcome, Period, PeriodKind};
use axiom_rules_engine::spec::{DTypeSpec, ScalarValueSpec};
use chrono::NaiveDate;
use numpy::{
    Element, PyArray1, PyArrayDescrMethods, PyArrayMethods, PyUntypedArray, PyUntypedArrayMethods,
};
use pyo3::exceptions::{PyOverflowError, PyRuntimeError, PyTypeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyList};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

#[pyclass(module = "axiom_rules_engine_dense")]
#[derive(Clone)]
struct RelationSchemaHandle {
    #[pyo3(get)]
    key: String,
    #[pyo3(get)]
    name: String,
    #[pyo3(get)]
    current_slot: usize,
    #[pyo3(get)]
    related_slot: usize,
    #[pyo3(get)]
    related_inputs: Vec<String>,
}

impl From<&DenseRelationSchema> for RelationSchemaHandle {
    fn from(schema: &DenseRelationSchema) -> Self {
        Self {
            key: relation_key(&schema.key),
            name: schema.key.name.clone(),
            current_slot: schema.key.current_slot,
            related_slot: schema.key.related_slot,
            related_inputs: schema.related_inputs.clone(),
        }
    }
}

/// Authoring-level metadata for one derived rule: what the RuleSpec module
/// declared, before lowering to the runtime model (which drops `period`).
/// Adapters (e.g. Microcosm's RulesEngine adapter) resolve variables through
/// this instead of re-parsing YAML.
#[pyclass(module = "axiom_rules_engine_dense")]
#[derive(Clone)]
struct DerivedMetadataHandle {
    #[pyo3(get)]
    name: String,
    #[pyo3(get)]
    id: Option<String>,
    #[pyo3(get)]
    entity: String,
    #[pyo3(get)]
    dtype: String,
    #[pyo3(get)]
    unit: Option<String>,
    #[pyo3(get)]
    period: Option<String>,
    #[pyo3(get)]
    source: Option<String>,
}

fn dtype_name(dtype: &DTypeSpec) -> &'static str {
    match dtype {
        DTypeSpec::Judgment => "judgment",
        DTypeSpec::Bool => "bool",
        DTypeSpec::Integer => "integer",
        DTypeSpec::Decimal => "decimal",
        DTypeSpec::Text => "text",
        DTypeSpec::Date => "date",
    }
}

#[pyclass(module = "axiom_rules_engine_dense", name = "CompiledDenseProgram")]
struct CompiledDenseProgramHandle {
    compiled: DenseCompiledProgram,
    derived_metadata: Vec<DerivedMetadataHandle>,
    input_catalog: HashMap<String, String>,
    input_request_names: HashMap<String, Vec<String>>,
    /// The format of the artifact the program came from.
    #[pyo3(get)]
    artifact_format_version: u32,
}

#[pymethods]
impl CompiledDenseProgramHandle {
    /// Compile a RuleSpec module. Without `outputs`, every rule of the root
    /// entity in the module's import closure is compiled; with `outputs`,
    /// only those rules and the rules they reach (see
    /// `compiled_dense_from_artifact`). `interval_table_overrides` is a JSON
    /// list of `IntervalTableOverride`, made before the dense compile.
    #[staticmethod]
    #[pyo3(signature = (path, rulespec_roots, entity=None, outputs=None, interval_table_overrides=None))]
    fn from_file(
        path: &str,
        rulespec_roots: Vec<String>,
        entity: Option<&str>,
        outputs: Option<Vec<String>>,
        interval_table_overrides: Option<&str>,
    ) -> PyResult<Self> {
        let roots = axiom_rules_engine::rulespec::CanonicalRuleSpecRoots::new(&rulespec_roots)
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        let artifact = CompiledProgramArtifact::from_rulespec_file(path, &roots)
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        let artifact = with_overrides(artifact, interval_table_overrides)?;
        compiled_dense_from_artifact(artifact, entity, outputs.as_deref())
    }

    /// Compile an originless composition; the optional arguments as for
    /// `from_file`.
    #[staticmethod]
    #[pyo3(signature = (path, rulespec_roots, entity=None, outputs=None, interval_table_overrides=None))]
    fn from_composed_file(
        path: &str,
        rulespec_roots: Vec<String>,
        entity: Option<&str>,
        outputs: Option<Vec<String>>,
        interval_table_overrides: Option<&str>,
    ) -> PyResult<Self> {
        let roots = axiom_rules_engine::rulespec::CanonicalRuleSpecRoots::new(&rulespec_roots)
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        let artifact = CompiledProgramArtifact::from_composed_rulespec_file(path, &roots)
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        let artifact = with_overrides(artifact, interval_table_overrides)?;
        compiled_dense_from_artifact(artifact, entity, outputs.as_deref())
    }

    /// Load a compiled artifact file. It must be format 3;
    /// `accept_artifact_format=2` also reads a format-2 artifact, unchanged,
    /// through the format-2 compatibility loader. The other optional
    /// arguments as for `from_file`.
    #[staticmethod]
    #[pyo3(signature = (path, entity=None, accept_artifact_format=None, outputs=None, interval_table_overrides=None))]
    fn from_artifact_file(
        path: &str,
        entity: Option<&str>,
        accept_artifact_format: Option<u32>,
        outputs: Option<Vec<String>>,
        interval_table_overrides: Option<&str>,
    ) -> PyResult<Self> {
        let accept_format_2 = match accept_artifact_format {
            None => false,
            Some(2) => true,
            Some(other) => {
                return Err(PyValueError::new_err(format!(
                    "accept_artifact_format accepts only 2, the format the engine reads through its compatibility loader; got {other}"
                )));
            }
        };
        let artifact = match CompiledProgramArtifact::from_json_file(path) {
            Err(CompileError::UnsupportedArtifactFormatVersion { found: 2, .. })
                if accept_format_2 =>
            {
                CompiledProgramArtifact::from_legacy_format_2_json_file(path)
            }
            loaded => loaded,
        }
        .map_err(|error| PyValueError::new_err(error.to_string()))?;
        let artifact = with_overrides(artifact, interval_table_overrides)?;
        compiled_dense_from_artifact(artifact, entity, outputs.as_deref())
    }

    /// Metadata for every derived rule in the compiled module, across all
    /// entities (not just the dense root). Order follows the module.
    fn derived_metadata(&self) -> Vec<DerivedMetadataHandle> {
        self.derived_metadata.clone()
    }

    #[getter]
    fn root_entity(&self) -> String {
        self.compiled.root_entity().to_string()
    }

    fn root_inputs(&self) -> Vec<String> {
        self.compiled.root_inputs().to_vec()
    }

    fn output_names(&self) -> Vec<String> {
        self.compiled.output_names()
    }

    fn input_catalog(&self) -> HashMap<String, String> {
        self.input_catalog.clone()
    }

    fn input_request_names(&self) -> HashMap<String, Vec<String>> {
        self.input_request_names.clone()
    }

    fn relations(&self) -> Vec<RelationSchemaHandle> {
        self.compiled
            .relations()
            .iter()
            .map(RelationSchemaHandle::from)
            .collect()
    }

    /// `row_count` states how many root rows the batch has. It must agree with
    /// every supplied root column and with the relations' offsets. Without it,
    /// the first supplied root input column gives the count, else the first
    /// relation's offsets; when neither does, the call raises.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (period_kind, start, end, inputs, relations=None, outputs=None, *, row_count=None, pins=None))]
    fn execute<'py>(
        &self,
        py: Python<'py>,
        period_kind: &str,
        start: &str,
        end: &str,
        inputs: Bound<'py, PyDict>,
        relations: Option<Bound<'py, PyDict>>,
        outputs: Option<Vec<String>>,
        row_count: Option<Bound<'py, PyAny>>,
        pins: Option<Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        self.run(
            py,
            period_kind,
            start,
            end,
            inputs,
            relations,
            outputs,
            row_count,
            pins,
            false,
        )
    }

    /// Execute in `f64` arithmetic: numeric outputs skip the Decimal
    /// round-trip entirely. Intended for microsimulation-style batch
    /// workloads; exact legal determinations should use `execute`. `row_count`
    /// is as for `execute`.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (period_kind, start, end, inputs, relations=None, outputs=None, *, row_count=None, pins=None))]
    fn execute_f64<'py>(
        &self,
        py: Python<'py>,
        period_kind: &str,
        start: &str,
        end: &str,
        inputs: Bound<'py, PyDict>,
        relations: Option<Bound<'py, PyDict>>,
        outputs: Option<Vec<String>>,
        row_count: Option<Bound<'py, PyAny>>,
        pins: Option<Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        self.run(
            py,
            period_kind,
            start,
            end,
            inputs,
            relations,
            outputs,
            row_count,
            pins,
            true,
        )
    }
    /// Execute over an entity's lifetime in `f64` arithmetic: one positionally
    /// aligned input batch per period, so formulas can reduce over the period
    /// axis with `sum_over_periods` / `max_over_periods` / `count_over_periods`
    /// / `sum_top_n_over_periods`.
    ///
    /// `periods` is a list of `(period_kind, start, end)` triples and `batches`
    /// a same-length list of `(inputs[, relations[, row_count]])` — each
    /// `inputs` a dict of column arrays, each optional `relations` the dict
    /// shape `execute` accepts, and each optional `row_count` that batch's
    /// stated row count, as for `execute`. Row `i` must be the same entity in
    /// every batch (identical row order and count). Every requested output's
    /// formula must contain an over-periods reduction; period-specific outputs
    /// should use `execute_f64`.
    #[pyo3(signature = (periods, batches, outputs=None))]
    fn execute_lifetime_f64<'py>(
        &self,
        py: Python<'py>,
        periods: Vec<(String, String, String)>,
        batches: Vec<Bound<'py, PyAny>>,
        outputs: Option<Vec<String>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        if periods.len() != batches.len() {
            return Err(PyValueError::new_err(format!(
                "lifetime execution needs one batch per period: got {} periods and {} batches",
                periods.len(),
                batches.len()
            )));
        }

        let parsed_periods = periods
            .iter()
            .map(|(period_kind, start, end)| {
                Ok(Period {
                    kind: parse_period_kind(period_kind),
                    start: parse_date(start)?,
                    end: parse_date(end)?,
                })
            })
            .collect::<PyResult<Vec<Period>>>()?;

        let built_batches = batches
            .into_iter()
            .enumerate()
            .map(|(index, batch)| {
                let (inputs, relations, row_count) = split_lifetime_batch(&batch)?;
                build_batch(
                    &self.compiled,
                    inputs,
                    relations,
                    row_count.as_ref(),
                    BatchSite::Lifetime(index),
                )
            })
            .collect::<PyResult<Vec<DenseBatchSpec>>>()?;

        let output_names = outputs.unwrap_or_else(|| self.compiled.output_names());
        let execution = self
            .compiled
            .execute_lifetime_f64(&parsed_periods, built_batches, &output_names)
            .map_err(|error| PyRuntimeError::new_err(error.to_string()))?;
        execution_to_pydict(py, execution)
    }
}

fn parse_pins(pins: &Bound<'_, PyDict>) -> PyResult<BTreeMap<String, DenseParameterPin>> {
    let decimal = pins.py().import("decimal")?.getattr("Decimal")?;
    let number = |value: &Bound<'_, PyAny>| {
        if value.is_instance_of::<PyBool>() {
            return Err(PyTypeError::new_err("expected a numeric parameter pin"));
        }
        if let Ok(integer) = value.extract::<i64>() {
            return Ok(ScalarValue::Integer(integer));
        }
        let value = if value.is_instance(&decimal)? {
            value.str()?.to_string()
        } else {
            value.extract::<String>()?
        };
        ScalarValueSpec::Decimal { value }
            .to_model()
            .map_err(|error| PyValueError::new_err(error.to_string()))
    };
    pins.iter()
        .map(|(id, value)| {
            let values = if let Ok(table) = value.cast::<PyDict>() {
                DenseParameterPin::Table(
                    table
                        .iter()
                        .map(|(key, cell)| {
                            if key.is_instance_of::<PyBool>() {
                                return Err(PyTypeError::new_err("expected an integer table key"));
                            }
                            Ok((key.extract()?, number(&cell)?))
                        })
                        .collect::<PyResult<_>>()?,
                )
            } else {
                DenseParameterPin::Scalar(number(&value)?)
            };
            Ok((id.extract()?, values))
        })
        .collect()
}

/// `artifact` with a JSON list of `IntervalTableOverride` made to it.
fn with_overrides(
    artifact: CompiledProgramArtifact,
    overrides: Option<&str>,
) -> PyResult<CompiledProgramArtifact> {
    let Some(overrides) = overrides else {
        return Ok(artifact);
    };
    let overrides = overrides_from_json(overrides)
        .map_err(|error| PyValueError::new_err(format!("interval_table_overrides: {error}")))?;
    artifact
        .with_interval_table_overrides(&overrides)
        .map_err(|error| PyValueError::new_err(error.to_string()))
}

/// Compile `artifact` for dense execution: every rule of the root entity, or,
/// given `outputs`, only those rules and the rules they reach, so the dense
/// compiler never judges a rule none of them reaches
/// (`DenseCompiledProgram::from_artifact_for_outputs`).
fn compiled_dense_from_artifact(
    artifact: CompiledProgramArtifact,
    entity: Option<&str>,
    outputs: Option<&[String]>,
) -> PyResult<CompiledDenseProgramHandle> {
    // Capture authoring metadata (including `period`, which the runtime model
    // drops) for every derived rule across all entities — the dense program
    // itself compiles only the root entity's rules.
    let derived_metadata = artifact
        .program
        .derived
        .iter()
        .map(|spec| DerivedMetadataHandle {
            name: spec.name.clone(),
            id: spec.id.clone(),
            entity: spec.entity.clone(),
            dtype: dtype_name(&spec.dtype).to_string(),
            unit: spec.unit.clone(),
            period: spec.period.clone(),
            source: spec.source.clone(),
        })
        .collect();
    let input_catalog = artifact
        .metadata
        .input_catalog
        .iter()
        .map(|entry| (entry.slot.clone(), entry.canonical_request_name.clone()))
        .collect();
    let input_request_names = artifact
        .metadata
        .input_catalog
        .iter()
        .map(|entry| (entry.slot.clone(), entry.request_names.clone()))
        .collect();
    let compiled = match outputs {
        Some(outputs) => {
            DenseCompiledProgram::from_artifact_for_outputs(&artifact, entity, outputs)
        }
        None => DenseCompiledProgram::from_artifact(&artifact, entity),
    }
    .map_err(|error| PyValueError::new_err(error.to_string()))?;
    Ok(CompiledDenseProgramHandle {
        compiled,
        derived_metadata,
        input_catalog,
        input_request_names,
        artifact_format_version: artifact.artifact_format_version,
    })
}

impl CompiledDenseProgramHandle {
    #[allow(clippy::too_many_arguments)]
    fn run<'py>(
        &self,
        py: Python<'py>,
        period_kind: &str,
        start: &str,
        end: &str,
        inputs: Bound<'py, PyDict>,
        relations: Option<Bound<'py, PyDict>>,
        outputs: Option<Vec<String>>,
        row_count: Option<Bound<'py, PyAny>>,
        pins: Option<Bound<'py, PyDict>>,
        use_f64: bool,
    ) -> PyResult<Bound<'py, PyDict>> {
        let period = Period {
            kind: parse_period_kind(period_kind),
            start: parse_date(start)?,
            end: parse_date(end)?,
        };
        let batch = build_batch(
            &self.compiled,
            inputs,
            relations,
            row_count.as_ref(),
            BatchSite::Period,
        )?;
        let output_names = outputs.unwrap_or_else(|| self.compiled.output_names());
        let pins = pins.filter(|pins| !pins.is_empty());
        let has_pins = pins.is_some();
        let execution = if let Some(pins) = pins {
            self.compiled.execute_with_pins(
                &period,
                batch,
                &output_names,
                parse_pins(&pins)?,
                use_f64,
            )
        } else if use_f64 {
            self.compiled.execute_f64(&period, batch, &output_names)
        } else {
            self.compiled.execute(&period, batch, &output_names)
        }
        .map_err(|error| {
            use axiom_rules_engine::engine::EvalError;
            match error {
                EvalError::UnknownParameter(_) | EvalError::TypeMismatch(_) if has_pins => {
                    PyValueError::new_err(error.to_string())
                }
                _ => PyRuntimeError::new_err(error.to_string()),
            }
        })?;

        execution_to_pydict(py, execution)
    }
}

/// Materialise a dense execution result into the `{row_count, outputs}` dict the
/// Python surface returns. Shared by the per-period and lifetime entry points.
fn execution_to_pydict(
    py: Python<'_>,
    execution: axiom_rules_engine::dense::DenseExecutionResult,
) -> PyResult<Bound<'_, PyDict>> {
    let output_dict = PyDict::new(py);
    for (name, value) in execution.outputs {
        match value {
            axiom_rules_engine::dense::DenseOutputValue::Scalar(column) => match column {
                DenseColumn::Bool(values) => {
                    output_dict.set_item(name, PyArray1::from_vec(py, values))?;
                }
                DenseColumn::Integer(values) => {
                    output_dict.set_item(name, PyArray1::from_vec(py, values))?;
                }
                DenseColumn::Decimal(values) => {
                    let materialised = values
                        .into_iter()
                        .map(|value| {
                            value.to_f64().ok_or_else(|| {
                                PyRuntimeError::new_err(
                                    "failed to materialise decimal output as float64",
                                )
                            })
                        })
                        .collect::<PyResult<Vec<f64>>>()?;
                    output_dict.set_item(name, PyArray1::from_vec(py, materialised))?;
                }
                DenseColumn::Exact(_) => {
                    return Err(PyRuntimeError::new_err(
                        "Decimal execution returned an unwritten fraction column",
                    ));
                }
                DenseColumn::Float(values) => {
                    output_dict.set_item(name, PyArray1::from_vec(py, values))?;
                }
                DenseColumn::Text(values) => {
                    let texts = values.iter().map(|value| &**value);
                    output_dict.set_item(name, PyList::new(py, texts)?)?;
                }
                DenseColumn::Date(values) => {
                    let materialised = values
                        .into_iter()
                        .map(|value| value.to_string())
                        .collect::<Vec<String>>();
                    output_dict.set_item(name, PyList::new(py, materialised)?)?;
                }
            },
            axiom_rules_engine::dense::DenseOutputValue::Judgment(values) => {
                let materialised = values
                    .into_iter()
                    .map(|value| judgment_code(&value))
                    .collect::<Vec<i8>>();
                output_dict.set_item(name, PyArray1::from_vec(py, materialised))?;
            }
        }
    }

    let result = PyDict::new(py);
    result.set_item("row_count", execution.row_count)?;
    result.set_item("outputs", output_dict)?;
    Ok(result)
}

/// One lifetime batch entry's parts: its inputs, its relations, and its stated
/// row count, if any.
type LifetimeBatchParts<'py> = (
    Bound<'py, PyDict>,
    Option<Bound<'py, PyDict>>,
    Option<Bound<'py, PyAny>>,
);

/// Split one lifetime batch entry into its `(inputs, relations, row_count)`
/// parts. A batch is either a bare inputs dict, or an
/// `(inputs[, relations[, row_count]])` tuple/list — the same relation dict
/// shape and row count `execute` takes.
fn split_lifetime_batch<'py>(batch: &Bound<'py, PyAny>) -> PyResult<LifetimeBatchParts<'py>> {
    if let Ok(inputs) = batch.cast::<PyDict>() {
        return Ok((inputs.clone(), None, None));
    }
    // Otherwise expect a sequence: (inputs,), (inputs, relations) or
    // (inputs, relations, row_count).
    let items = batch.try_iter()?.collect::<PyResult<Vec<_>>>()?;
    if items.is_empty() || items.len() > 3 {
        return Err(PyValueError::new_err(
            "each lifetime batch must be an inputs dict or an (inputs[, relations[, row_count]]) tuple",
        ));
    }
    let inputs = items[0].cast::<PyDict>()?.clone();
    let relations = match items.get(1) {
        Some(value) if !value.is_none() => Some(value.cast::<PyDict>()?.clone()),
        _ => None,
    };
    Ok((inputs, relations, items.get(2).cloned()))
}

/// The build this extension's engine was compiled from, as a compiled
/// artifact records it in `engine_build` (`docs/artifact-format.md`):
/// `{"commit": <40 lowercase hex digits> | None, "dirty": bool | None}`.
/// `commit` is None when the build could not know it, and `dirty` is None
/// whenever `commit` is.
#[pyfunction]
fn engine_build(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
    let build = EngineBuild::current();
    let stamp = PyDict::new(py);
    stamp.set_item("commit", build.commit)?;
    stamp.set_item("dirty", build.dirty)?;
    Ok(stamp)
}

#[pymodule]
fn axiom_rules_engine_dense(_py: Python<'_>, module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<CompiledDenseProgramHandle>()?;
    module.add_class::<RelationSchemaHandle>()?;
    module.add_class::<DerivedMetadataHandle>()?;
    // This extension's own version (python-ext/Cargo.toml), which its wheel's
    // file name and installed metadata carry.
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    // The version of the engine crate linked into it. A release keeps the two
    // equal (python/tests/test_package_versions.py).
    module.add("ENGINE_VERSION", axiom_rules_engine::ENGINE_VERSION)?;
    module.add_function(wrap_pyfunction!(engine_build, module)?)?;
    Ok(())
}

/// Which call a batch came from, so an error can say how to state its row
/// count there.
#[derive(Clone, Copy)]
enum BatchSite {
    /// The batch `execute` or `execute_f64` takes.
    Period,
    /// The batch at this index of `execute_lifetime_f64`'s `batches`.
    Lifetime(usize),
}

impl BatchSite {
    /// The name a stated row count goes by in errors.
    fn row_count_name(self) -> String {
        match self {
            BatchSite::Period => "dense batch row_count".to_string(),
            BatchSite::Lifetime(index) => format!("lifetime batch {index} row_count"),
        }
    }
}

/// Build the engine's batch from Python columns. The batch's row count is
/// `stated_row_count` when the caller states one; otherwise the length of the first
/// supplied root input column, in the program's order; otherwise one less
/// than the length of the first relation's offsets. The engine checks a
/// stated count against every supplied root column and every relation's
/// offsets, and refuses one above its `MAX_DENSE_ROWS` bound. When nothing
/// gives a count, this raises rather than default to zero rows: a misspelt
/// input key would otherwise return an empty result with no error.
fn build_batch(
    compiled: &DenseCompiledProgram,
    inputs: Bound<'_, PyDict>,
    relations: Option<Bound<'_, PyDict>>,
    stated_row_count: Option<&Bound<'_, PyAny>>,
    site: BatchSite,
) -> PyResult<DenseBatchSpec> {
    let stated_row_count = extract_stated_count(stated_row_count, &site.row_count_name())?;

    // Only collect inputs the caller actually supplied. An absent input is a
    // missing input on every row: `input_or_else` reads its default, and a
    // plain read fails only the rows whose evaluation reaches it.
    let mut root_inputs = HashMap::new();
    let mut first_column_len = None;
    for name in compiled.root_inputs() {
        if let Some(value) = inputs.get_item(name)? {
            let column = dense_column_from_python(&value)?;
            first_column_len.get_or_insert(column.len());
            root_inputs.insert(name.clone(), column);
        }
    }

    // Every link of a derived-relation chain is keyed to the chain's base
    // relation, so several schemas can share one key, each reading its own
    // related inputs. A key's batch carries the union of those inputs. In
    // this loop its offsets are read once, for the first schema keyed to it,
    // and each column once, for the first schema that reads it. Schemas are
    // walked in order, and a later schema skips only reads that already
    // succeeded, so a malformed batch fails with the first error that reading
    // each schema's batch afresh, in schema order, would raise.
    let relation_batches = relations.unwrap_or_else(|| PyDict::new(inputs.py()));
    let mut bound_relations: HashMap<
        DenseRelationKey,
        (DenseRelationBatchSpec, Bound<'_, PyDict>),
    > = HashMap::new();
    for schema in compiled.relations() {
        let (batch, input_dict) = match bound_relations.entry(schema.key.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let key = relation_key(&schema.key);
                let value = relation_batches.get_item(&key)?.ok_or_else(|| {
                    PyValueError::new_err(format!("missing dense relation batch `{key}`"))
                })?;
                let relation_dict = value.cast::<PyDict>()?;
                let offsets = extract_index_vec(
                    &relation_dict
                        .get_item("offsets")?
                        .ok_or_else(|| PyValueError::new_err("missing dense relation offsets"))?,
                )?;
                let raw_inputs = relation_dict
                    .get_item("inputs")?
                    .ok_or_else(|| PyValueError::new_err("missing dense relation inputs"))?;
                let input_dict = raw_inputs.cast::<PyDict>()?.clone();
                entry.insert((
                    DenseRelationBatchSpec {
                        offsets,
                        inputs: HashMap::new(),
                        related_row_count: extract_related_row_count(relation_dict)?,
                        input_lengths: HashMap::new(),
                    },
                    input_dict,
                ))
            }
        };
        // Only collect the related inputs the caller supplied. An absent one
        // is a missing input on every related row, which fails only the rows
        // whose evaluation reads it, as for root inputs.
        for input_name in &schema.related_inputs {
            if batch.inputs.contains_key(input_name) {
                continue;
            }
            if let Some(column) = input_dict.get_item(input_name)? {
                batch
                    .inputs
                    .insert(input_name.clone(), dense_column_from_python(&column)?);
            }
        }
    }

    let row_count = match stated_row_count.or(first_column_len) {
        Some(row_count) => row_count,
        // Every relation's batch was found above, so the first one's offsets
        // give a count whenever the program reads a relation.
        None => match compiled.relations().first() {
            Some(schema) => bound_relations[&schema.key]
                .0
                .offsets
                .len()
                .saturating_sub(1),
            None => return Err(unknown_row_count(compiled, &inputs, site)),
        },
    };

    // Only the columns a schema reads are converted; the engine gets the
    // rest's lengths alone.
    for (key, (batch, input_dict)) in bound_relations.iter_mut() {
        forward_unread_lengths(batch, input_dict, key, row_count)?;
    }

    Ok(DenseBatchSpec {
        row_count,
        inputs: root_inputs,
        relations: bound_relations
            .into_iter()
            .map(|(key, (batch, _))| (key, batch))
            .collect(),
    })
}

/// Pass the engine the lengths of the relation's supplied columns that no
/// schema reads, which are never converted, so it applies the same rules to
/// them as to a Rust caller's columns: each must have one value per related
/// row, and one that does confirms the related row count. Only lengths cross,
/// so the extension makes no allocation sized by a column's claimed length,
/// and the engine orders the length and confirmation errors among themselves.
/// An unread entry gets none of the checks `dense_column_from_python` makes:
/// its `len()` is taken as is, so any sized object counts and a `(3, 2)`
/// array has length 3. A matching length is trusted like a stated
/// `related_row_count`, so it can authorize the engine's owners reservation
/// up to its row bound. This function's own errors are raised before the
/// engine checks anything, a root column's length included: an unread entry
/// with no `len()` (`ValueError`) and a key that is not a string
/// (`TypeError`). Malformed offsets are left for the engine to report first.
fn forward_unread_lengths(
    batch: &mut DenseRelationBatchSpec,
    input_dict: &Bound<'_, PyDict>,
    key: &DenseRelationKey,
    row_count: usize,
) -> PyResult<()> {
    let offsets = &batch.offsets;
    let well_formed = row_count.checked_add(1) == Some(offsets.len())
        && offsets.first() == Some(&0)
        && offsets.windows(2).all(|pair| pair[0] <= pair[1]);
    if !well_formed {
        return Ok(());
    }
    for (name, column) in input_dict.iter() {
        let name = name.extract::<String>()?;
        if batch.inputs.contains_key(&name) {
            continue;
        }
        let length = column.len().map_err(|_| {
            PyValueError::new_err(format!(
                "dense relation input `{name}` for `{}` must be an array or list with one value per related row",
                relation_key(key)
            ))
        })?;
        batch.input_lengths.insert(name, length);
    }
    Ok(())
}

/// A relation dict's optional `related_row_count`. Absent or `None` leaves the
/// related row count to be confirmed by the relation's columns.
fn extract_related_row_count(relation_dict: &Bound<'_, PyDict>) -> PyResult<Option<usize>> {
    extract_stated_count(
        relation_dict.get_item("related_row_count")?.as_ref(),
        "dense relation related_row_count",
    )
}

/// A count the caller states, named `name` in errors: absent or `None`, or a
/// non-negative Python integer (a numpy integer included, a bool not) that
/// fits in `usize`. Any count that fits is passed on: the engine's
/// `MAX_DENSE_ROWS` bound decides which are too large to hold.
fn extract_stated_count(value: Option<&Bound<'_, PyAny>>, name: &str) -> PyResult<Option<usize>> {
    let Some(value) = value.filter(|value| !value.is_none()) else {
        return Ok(None);
    };
    let not_an_integer = || match value.get_type().name() {
        Ok(type_name) => {
            PyTypeError::new_err(format!("{name} must be an integer, not {type_name}"))
        }
        Err(error) => error,
    };
    if value.is_instance_of::<PyBool>() {
        return Err(not_an_integer());
    }
    let count = match value.extract::<i128>() {
        Ok(count) => Some(count),
        // Too large for i128 either way; the sign says which error it is.
        Err(error) if error.is_instance_of::<PyOverflowError>(value.py()) => None,
        Err(_) => return Err(not_an_integer()),
    };
    let negative = match count {
        Some(count) => count < 0,
        None => value.lt(0)?,
    };
    if negative {
        return Err(PyValueError::new_err(format!(
            "{name} must be non-negative, got {value}"
        )));
    }
    count
        .and_then(|count| usize::try_from(count).ok())
        .map(Some)
        .ok_or_else(|| {
            PyOverflowError::new_err(format!(
                "{name} {value} is larger than {}, the largest count this platform can address",
                usize::MAX
            ))
        })
}

/// The error for a batch nothing gives a row count to: the program reads no
/// relation, and the caller stated no count and supplied no root input
/// column. It names the program's root inputs, and any supplied inputs that
/// are not among them, since a misspelt key is the likely cause.
fn unknown_row_count(
    compiled: &DenseCompiledProgram,
    inputs: &Bound<'_, PyDict>,
    site: BatchSite,
) -> PyErr {
    let (batch, remedy) = match site {
        BatchSite::Period => ("the dense batch".to_string(), "pass row_count"),
        BatchSite::Lifetime(index) => (
            format!("lifetime batch {index}"),
            "give the batch as an (inputs, relations, row_count) tuple",
        ),
    };
    let root_inputs = compiled.root_inputs();
    let mut message = if root_inputs.is_empty() {
        format!(
            "cannot tell how many rows {batch} has: the program reads no root inputs and no relations, so only a stated count can give it; {remedy}"
        )
    } else {
        format!(
            "cannot tell how many rows {batch} has: no column was supplied for any of the program's root inputs ({}), and the program reads no relations; supply one of those columns or {remedy}",
            code_list(root_inputs.iter().map(String::to_string))
        )
    };
    let unknown = inputs
        .keys()
        .iter()
        .map(|key| key.to_string())
        .filter(|name| !root_inputs.contains(name))
        .collect::<Vec<_>>();
    if !unknown.is_empty() {
        message.push_str(&format!(
            ". Supplied inputs that are not root inputs: {}",
            code_list(unknown)
        ));
    }
    PyValueError::new_err(message)
}

/// Names sorted, in backticks, comma separated.
fn code_list(names: impl IntoIterator<Item = String>) -> String {
    let mut names = names.into_iter().collect::<Vec<_>>();
    names.sort_unstable();
    names
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn dense_column_from_python(value: &Bound<'_, PyAny>) -> PyResult<DenseColumn> {
    let value = &plain_ndarray(value)?;
    if let Ok(array) = value.cast::<PyArray1<bool>>() {
        return Ok(DenseColumn::Bool(bool_array_values(array)?));
    }
    if let Ok(array) = value.cast::<PyArray1<i64>>() {
        return Ok(DenseColumn::Integer(array_values(array)?));
    }
    if let Ok(array) = value.cast::<PyArray1<f64>>() {
        return decimal_column_from_f64(&array_values(array)?);
    }
    // A converted column is one-dimensional (unread columns cross by length
    // alone and are not checked here). The list fallbacks below would read a
    // `(0, 2)` array, which iterates as no rows, as an empty column.
    if let Ok(array) = value.cast::<PyUntypedArray>() {
        if array.ndim() != 1 {
            return Err(PyValueError::new_err(format!(
                "dense columns must be one-dimensional, but this array has shape {:?}",
                array.shape()
            )));
        }
    }
    // An empty array of any dtype converts as an empty list of anything, so
    // the list fallbacks below would call it bool. Keep an integer, float or
    // string dtype; any other empty array (complex, object, datetime, ...)
    // still reads as bool.
    if let Ok(array) = value.cast::<PyUntypedArray>()
        && array.len() == 0
    {
        match array.dtype().kind() {
            b'i' | b'u' => return Ok(DenseColumn::Integer(Vec::new())),
            b'f' => return Ok(DenseColumn::Decimal(Vec::new())),
            b'U' | b'S' => return Ok(DenseColumn::Text(Vec::new())),
            _ => {}
        }
    }
    if let Ok(values) = value.extract::<Vec<bool>>() {
        return Ok(DenseColumn::Bool(values));
    }
    if let Ok(values) = value.extract::<Vec<i64>>() {
        return Ok(DenseColumn::Integer(values));
    }
    if let Ok(values) = value.extract::<Vec<f64>>() {
        return decimal_column_from_f64(&values);
    }
    if let Ok(values) = value.extract::<Vec<String>>() {
        return Ok(DenseColumn::Text(
            values.into_iter().map(|value| value.into()).collect(),
        ));
    }
    Err(PyValueError::new_err(
        "dense columns must be bool/int64/float64 numpy arrays or simple Python lists",
    ))
}

fn decimal_column_from_f64(values: &[f64]) -> PyResult<DenseColumn> {
    values
        .iter()
        .map(|value| {
            Decimal::from_f64_retain(*value)
                .map(|decimal| decimal.round_dp(9).normalize())
                .ok_or_else(|| {
                    PyValueError::new_err(format!("cannot represent {value} as a decimal"))
                })
        })
        .collect::<PyResult<Vec<Decimal>>>()
        .map(DenseColumn::Decimal)
}

/// An ndarray subclass as a plain `ndarray` over the same memory, which is
/// what the wrapper's `np.asarray` passes; anything else, unchanged. The
/// readers below call numpy's `view` and `numpy.require`, and on a subclass
/// those would run its own `view`, `copy` and `__array_finalize__`, which
/// could decide what is read. A subclass is read as its storage, so a masked
/// array is read without its mask, as before.
fn plain_ndarray<'py>(value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    if !value.is_instance_of::<PyUntypedArray>() || value.is_exact_instance_of::<PyUntypedArray>() {
        return Ok(value.clone());
    }
    let py = value.py();
    py.import(intern!(py, "numpy"))?
        .call_method1(intern!(py, "asarray"), (value,))
}

/// A bool array's values by numpy's truth rule: every nonzero byte is True.
/// numpy lets a bool hold any byte (`uint8_array.view(bool)` keeps them all),
/// but a Rust `bool` must be 0 or 1, so a `&[bool]` over that storage is
/// undefined behaviour. Read it through a `uint8` view instead.
fn bool_array_values(array: &Bound<'_, PyArray1<bool>>) -> PyResult<Vec<bool>> {
    let py = array.py();
    let bytes = array
        .call_method1(intern!(py, "view"), (numpy::dtype::<u8>(py),))?
        .cast_into::<PyArray1<u8>>()?;
    if bytes.len() != array.len() {
        return Err(PyValueError::new_err(
            "a uint8 view of a dense bool column must have one byte per value",
        ));
    }
    Ok(array_values(&bytes)?
        .into_iter()
        .map(|byte| byte != 0)
        .collect())
}

/// Copy a one-dimensional array's values. A `&[T]` over its storage is sound
/// only when the storage is contiguous and aligned for `T`, and rust-numpy's
/// `as_slice` checks contiguity alone. numpy allows strided, reversed and
/// broadcast arrays, and arrays that start at any byte of their buffer. Any
/// array that is not both goes through `numpy.require(requirements=("C",
/// "A"))`, which copies it into new storage, and the result is checked again
/// before it is read.
fn array_values<T: Element + Copy>(array: &Bound<'_, PyArray1<T>>) -> PyResult<Vec<T>> {
    // An empty array's data pointer can still be misaligned, which a
    // zero-length slice may not be, so read no storage at all.
    if array.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(values) = values_through_slice(array)? {
        return Ok(values);
    }
    let py = array.py();
    let requirements = PyDict::new(py);
    requirements.set_item(intern!(py, "requirements"), ("C", "A"))?;
    let copy = py
        .import(intern!(py, "numpy"))?
        .call_method(intern!(py, "require"), (array,), Some(&requirements))?
        .cast_into::<PyArray1<T>>()?;
    if copy.len() == array.len()
        && let Some(values) = values_through_slice(&copy)?
    {
        return Ok(values);
    }
    Err(PyValueError::new_err(
        "numpy could not copy a dense column into aligned, contiguous storage",
    ))
}

/// The array's values through a slice, or `None` when its storage is not
/// contiguous, non-null and aligned for `T`. Fails if Rust code holds the
/// array mutably.
fn values_through_slice<T: Element + Copy>(
    array: &Bound<'_, PyArray1<T>>,
) -> PyResult<Option<Vec<T>>> {
    // Borrow before checking: rust-numpy's first borrow imports numpy, which
    // can run Python, and no Python may run between the checks and the slice.
    let array = array.try_readonly()?;
    let data = array.data();
    if !array.is_c_contiguous() || data.is_null() || !data.is_aligned() {
        return Ok(None);
    }
    Ok(Some(array.as_slice()?.to_vec()))
}

fn extract_index_vec(value: &Bound<'_, PyAny>) -> PyResult<Vec<usize>> {
    let value = &plain_ndarray(value)?;
    if let Ok(array) = value.cast::<PyArray1<i64>>() {
        return array_values(array)?
            .into_iter()
            .map(|item| {
                usize::try_from(item).map_err(|_| {
                    PyValueError::new_err("dense relation offsets must be non-negative")
                })
            })
            .collect();
    }
    if let Ok(values) = value.extract::<Vec<i64>>() {
        return values
            .into_iter()
            .map(|item| {
                usize::try_from(item).map_err(|_| {
                    PyValueError::new_err("dense relation offsets must be non-negative")
                })
            })
            .collect();
    }
    Err(PyValueError::new_err(
        "dense relation offsets must be an int64 numpy array or Python integer list",
    ))
}

fn parse_date(value: &str) -> PyResult<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|error| PyValueError::new_err(format!("invalid date `{value}`: {error}")))
}

fn parse_period_kind(value: &str) -> PeriodKind {
    match value {
        "month" => PeriodKind::Month,
        "benefit_week" => PeriodKind::BenefitWeek,
        "tax_year" => PeriodKind::TaxYear,
        other => PeriodKind::Custom(other.to_string()),
    }
}

fn relation_key(key: &DenseRelationKey) -> String {
    format!("{}:{}:{}", key.name, key.current_slot, key.related_slot)
}

fn judgment_code(outcome: &JudgmentOutcome) -> i8 {
    match outcome {
        JudgmentOutcome::Holds => 1,
        JudgmentOutcome::NotHolds => -1,
        JudgmentOutcome::Undetermined => 0,
    }
}
