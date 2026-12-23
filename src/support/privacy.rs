//! Export allowlist. Raw input, log messages and error text never enter the wire format.
//!
//! Every diagnostic kind has a field contract, and every label field a closed
//! set of values its producers write. History saved by any release passes the
//! same contract before export, so a kind no current producer writes is
//! dropped when history is read.
use serde_json::{Map, Value};

/// `SyncStats` fields kept in support history, all numbers or booleans.
pub(super) const NUMERIC_STATS: &[&str] = &[
    "assets_seen",
    "downloaded",
    "failed",
    "bytes_downloaded",
    "exif_failures",
    "elapsed_secs",
    "interrupted",
    "rate_limited",
];

/// `SyncStats::full_enumeration_reason` labels.
const FULL_ENUMERATION_REASONS: &[&str] = &["no_stored_token", "position_rejected"];

/// Cycle outcomes: the sync's cycle statuses, the startup record's shutdown
/// outcomes, a record still running, and the replacement for a saved value
/// outside this set.
const CYCLE_OUTCOMES: &[&str] = &[
    "running",
    "success",
    "partial_failure",
    "interrupted",
    "unknown",
];

pub(super) fn scalar(value: &Value) -> bool {
    value.is_number() || value.is_boolean() || value.is_null()
}

pub(super) fn numbers(value: &Value, fields: &[&str]) -> Value {
    Value::Object(
        fields
            .iter()
            .filter_map(|key| {
                let value = value.get(*key)?;
                scalar(value).then(|| ((*key).to_owned(), value.clone()))
            })
            .collect(),
    )
}

pub(super) fn stats(value: &Value) -> Value {
    let mut out = numbers(value, NUMERIC_STATS);
    if let Some(map) = out.as_object_mut()
        && let Some(reason) = value
            .get("full_enumeration_reason")
            .and_then(Value::as_str)
            .filter(|v| FULL_ENUMERATION_REASONS.contains(v))
    {
        map.insert("full_enumeration_reason".into(), reason.into());
    }
    out
}

pub(super) fn cycle_outcome(value: &str) -> bool {
    CYCLE_OUTCOMES.contains(&value)
}

/// What a field may hold.
#[derive(Clone, Copy)]
enum Rule {
    Bool,
    /// A boolean, or null when the producer could not tell.
    OptionalBool,
    /// An integer such as an errno or status code, or null when absent.
    OptionalInteger,
    Label(&'static [&'static str]),
}

/// Classes from `classify_support_error` and `download_error_fields`.
const ERROR_CLASSES: &[&str] = &[
    "other",
    "state",
    "permission_denied",
    "not_found",
    "already_exists",
    "unsupported",
    "out_of_memory",
    "io",
    "interrupted",
    "provider_not_ready",
    "authentication",
    "rate_limited",
    "expired_url",
    "request_failed",
    "size_mismatch",
    "invalid_content",
];

/// Owner categories from `icloud::photos::owner_diagnostic_shape`, never the owner itself.
const OWNERS: &[&str] = &[
    "absent",
    "null",
    "empty",
    "private_default",
    "other_string",
    "malformed",
];
const OWNER_TYPES: &[&str] = &[
    "absent", "null", "string", "number", "boolean", "array", "object",
];

const DISCOVERY: &[(&str, Rule)] = &[
    (
        "phase",
        Rule::Label(&[
            "name_only_indexing",
            "primary_discovery",
            "selected_qualified_indexing",
            "primary_publication",
        ]),
    ),
    ("database", Rule::Label(&["private", "shared"])),
    ("zone_class", Rule::Label(&["primary", "other"])),
    ("listing_validated", Rule::Bool),
    (
        "primary_eligibility",
        Rule::Label(&[
            "eligible",
            "no_primary",
            "primary_deleted",
            "owner_unqualified",
        ]),
    ),
    ("owner", Rule::Label(OWNERS)),
    ("owner_type", Rule::Label(OWNER_TYPES)),
    ("selected_indexing", Rule::Bool),
    ("qualification_published", Rule::Bool),
];

const METADATA: &[(&str, Rule)] = &[
    ("operation", Rule::Label(&["prepare", "probe", "sidecar"])),
    ("backend", Rule::Label(&["native_exif", "heif", "xmp"])),
    ("timestamp_planned", Rule::Bool),
    ("source_fractional", Rule::Bool),
    ("planned_fractional", Rule::Bool),
    ("written_fractional", Rule::OptionalBool),
    ("verified", Rule::Bool),
];

const TASK_ERROR: &[(&str, Rule)] = &[
    ("operation", Rule::Label(&["download", "metadata_capture"])),
    (
        "stage",
        Rule::Label(&[
            "metadata_probe",
            "metadata_prepare",
            "metadata_publish",
            "source_gps",
            "sidecar_write",
        ]),
    ),
    ("class", Rule::Label(ERROR_CLASSES)),
    ("errno", Rule::OptionalInteger),
    ("http_status", Rule::OptionalInteger),
    ("sqlite_code", Rule::OptionalInteger),
    ("publication_committed", Rule::OptionalBool),
];

const STARTUP: &[(&str, Rule)] = &[
    ("phase", Rule::Label(&["startup", "shutdown"])),
    (
        "outcome",
        Rule::Label(&["starting", "success", "partial_failure"]),
    ),
    ("class", Rule::Label(ERROR_CLASSES)),
    ("errno", Rule::OptionalInteger),
    ("http_status", Rule::OptionalInteger),
];

/// The diagnostic kinds current producers write, with their field contracts.
/// Adding a tracing field alone cannot broaden the export.
const CONTRACTS: &[(&str, &[(&str, Rule)])] = &[
    ("support_discovery_v1", DISCOVERY),
    ("support_metadata_v1", METADATA),
    ("support_task_error_v1", TASK_ERROR),
    ("support_startup_v1", STARTUP),
];

fn contract(kind: &str) -> Option<&'static [(&'static str, Rule)]> {
    CONTRACTS
        .iter()
        .find(|(name, _)| *name == kind)
        .map(|(_, fields)| *fields)
}

pub(super) fn known_kind(kind: &str) -> bool {
    contract(kind).is_some()
}

fn allowed(rule: Rule, value: &Value) -> bool {
    match rule {
        Rule::Bool => value.is_boolean(),
        Rule::OptionalBool => value.is_boolean() || value.is_null(),
        Rule::OptionalInteger => value.is_i64() || value.is_u64() || value.is_null(),
        Rule::Label(labels) => value.as_str().is_some_and(|v| labels.contains(&v)),
    }
}

/// Keep only the fields `kind`'s contract names, with values its rules allow.
/// Returns `None` for a kind no current producer writes.
pub(super) fn diagnostic(kind: &str, fields: &Map<String, Value>) -> Option<Map<String, Value>> {
    let contract = contract(kind)?;
    Some(
        contract
            .iter()
            .filter_map(|(key, rule)| {
                let value = fields.get(*key)?;
                allowed(*rule, value).then(|| ((*key).to_owned(), value.clone()))
            })
            .collect(),
    )
}
