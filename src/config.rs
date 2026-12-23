//! Rule configuration: parsing and validation.
//!
//! A config names the dataset contract once and the engine derives one
//! rule per declared check, so rule identifiers stay stable across runs
//! and history trends compare like with like. Invalid configuration is
//! refused with every problem listed, never partially applied: a typo in
//! a threshold must not quietly disable the check it was meant to tune.

use crate::datetime;
use crate::json::Value;
use crate::pattern::Pattern;
use crate::table::{default_null_tokens, is_null, Table};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Minor,
    Major,
    Critical,
}

impl Severity {
    pub fn parse(text: &str) -> Option<Severity> {
        match text {
            "minor" => Some(Severity::Minor),
            "major" => Some(Severity::Major),
            "critical" => Some(Severity::Critical),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Severity::Minor => "minor",
            Severity::Major => "major",
            Severity::Critical => "critical",
        }
    }

    /// Score points a failed rule of this severity removes.
    pub fn weight(&self) -> f64 {
        match self {
            Severity::Minor => 5.0,
            Severity::Major => 12.0,
            Severity::Critical => 25.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnType {
    Integer,
    Number,
    Boolean,
    Date,
    Timestamp,
    Text,
}

impl ColumnType {
    pub fn parse(text: &str) -> Option<ColumnType> {
        match text {
            "integer" => Some(ColumnType::Integer),
            "number" => Some(ColumnType::Number),
            "boolean" => Some(ColumnType::Boolean),
            "date" => Some(ColumnType::Date),
            "timestamp" => Some(ColumnType::Timestamp),
            "string" | "text" => Some(ColumnType::Text),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            ColumnType::Integer => "integer",
            ColumnType::Number => "number",
            ColumnType::Boolean => "boolean",
            ColumnType::Date => "date",
            ColumnType::Timestamp => "timestamp",
            ColumnType::Text => "string",
        }
    }

    pub fn accepts(&self, value: &str) -> bool {
        let value = value.trim();
        match self {
            ColumnType::Integer => value.parse::<i64>().is_ok(),
            ColumnType::Number => value.parse::<f64>().map_or(false, |n| n.is_finite()),
            ColumnType::Boolean => matches!(
                value.to_lowercase().as_str(),
                "true" | "false" | "yes" | "no" | "1" | "0"
            ),
            ColumnType::Date => datetime::is_date(value),
            ColumnType::Timestamp => datetime::is_timestamp(value),
            ColumnType::Text => true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DriftSpec {
    pub baseline: Vec<f64>,
    pub psi_warn: f64,
    pub psi_fail: f64,
    pub ks_warn: f64,
    pub ks_fail: f64,
    pub severity: Severity,
}

#[derive(Clone, Debug)]
pub struct CategoricalDriftSpec {
    pub baseline: BTreeMap<String, u64>,
    pub warn: f64,
    pub fail: f64,
    pub severity: Severity,
}

#[derive(Clone, Debug)]
pub struct ColumnSpec {
    pub name: String,
    pub column_type: Option<ColumnType>,
    pub required: bool,
    pub nullable: bool,
    pub max_null_rate: f64,
    pub warn_null_rate: Option<f64>,
    pub unique: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub pattern: Option<Pattern>,
    pub allowed_values: Option<Vec<String>>,
    pub references: Option<Vec<String>>,
    pub max_age_hours: Option<f64>,
    pub drift: Option<DriftSpec>,
    pub categorical_drift: Option<CategoricalDriftSpec>,
    pub severity: Severity,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub dataset: String,
    pub reference_time: Option<i64>,
    pub reference_time_text: Option<String>,
    pub min_rows: usize,
    pub pass_score: f64,
    pub warn_score: f64,
    pub null_tokens: Vec<String>,
    pub columns: Vec<ColumnSpec>,
}

const TOP_KEYS: [&str; 7] = [
    "dataset",
    "reference_time",
    "min_rows",
    "pass_score",
    "warn_score",
    "null_tokens",
    "columns",
];

const COLUMN_KEYS: [&str; 16] = [
    "name",
    "type",
    "required",
    "nullable",
    "max_null_rate",
    "warn_null_rate",
    "unique",
    "min",
    "max",
    "pattern",
    "allowed_values",
    "references",
    "max_age_hours",
    "drift",
    "categorical_drift",
    "severity",
];

/// Parse and validate a config document. On failure every problem found
/// is returned so one edit round can fix the whole file.
pub fn parse_config(text: &str) -> Result<Config, Vec<String>> {
    parse_config_with_references(text, &BTreeMap::new())
}

/// Resolve named reference tables supplied by the caller. A contract cannot
/// open files, and an unbound or unused source is a configuration error.
pub fn parse_config_with_references(
    text: &str,
    tables: &BTreeMap<String, Table>,
) -> Result<Config, Vec<String>> {
    let mut problems: Vec<String> = Vec::new();
    let value = crate::json::parse_contract(text, &mut problems)
        .map_err(|e| vec![format!("config is not valid JSON: {}", e)])?;
    let Some(fields) = value.as_object() else {
        return Err(vec!["config root must be a JSON object".to_string()]);
    };
    for (key, _) in fields {
        if !TOP_KEYS.contains(&key.as_str()) {
            problems.push(format!("unknown top level key {}", key));
        }
    }

    let dataset = match value.get("dataset") {
        None => "dataset".to_string(),
        Some(Value::Text(name)) if !name.trim().is_empty() => name.clone(),
        Some(_) => {
            problems.push("dataset must be a non-empty string".to_string());
            String::new()
        }
    };

    let (reference_time, reference_time_text) = match value.get("reference_time") {
        None => (None, None),
        Some(v) => match v.as_str().and_then(datetime::parse_timestamp) {
            Some(epoch) => (Some(epoch), v.as_str().map(|s| s.to_string())),
            None => {
                problems.push("reference_time must be a date or timestamp".to_string());
                (None, None)
            }
        },
    };

    // Both the contract and rule history store counts as f64. Even a shortfall
    // one row below the minimum must survive a JSON round trip exactly.
    let max_rows = ((1_u64 << f64::MANTISSA_DIGITS) - 1).min(usize::MAX as u64);
    let min_rows = match value.get("min_rows") {
        None => 1,
        Some(v) => match v.as_f64() {
            Some(n) if n > max_rows as f64 => {
                problems.push(format!("min_rows must not exceed {max_rows}"));
                1
            }
            Some(n) if n >= 0.0 && n == n.trunc() => n as usize,
            _ => {
                problems.push("min_rows must be a whole number at or above zero".to_string());
                1
            }
        },
    };

    let pass_score = score_field(&value, "pass_score", 90.0, &mut problems);
    let warn_score = score_field(&value, "warn_score", 70.0, &mut problems);
    if warn_score > pass_score {
        problems.push("warn_score must not exceed pass_score".to_string());
    }

    let null_tokens = match value.get("null_tokens") {
        None => default_null_tokens(),
        Some(v) => match string_list(v) {
            Some(list) => list,
            None => {
                problems.push("null_tokens must be an array of strings".to_string());
                default_null_tokens()
            }
        },
    };

    let mut sources = ReferenceSources {
        tables,
        used: BTreeSet::new(),
        null_tokens: &null_tokens,
    };
    let mut columns = Vec::new();
    match value.get("columns").and_then(|v| v.as_array()) {
        None => problems.push("columns must be a non empty array".to_string()),
        Some(items) => {
            if items.is_empty() {
                problems.push("columns must be a non empty array".to_string());
            }
            for (index, item) in items.iter().enumerate() {
                if item.as_object().is_none() {
                    problems.push(format!("columns[{}] must be an object", index));
                    continue;
                }
                match parse_column(item, &mut sources, &mut problems) {
                    Some(spec) => {
                        if columns.iter().any(|c: &ColumnSpec| c.name == spec.name) {
                            problems.push(format!("duplicate column {}", spec.name));
                        } else {
                            columns.push(spec);
                        }
                    }
                    None => {}
                }
            }
        }
    }

    for name in tables.keys() {
        if !sources.used.contains(name) {
            problems.push(format!("unused reference source {name}"));
        }
    }
    if columns.iter().any(|c| c.max_age_hours.is_some()) && reference_time.is_none() {
        problems.push("freshness checks need reference_time in the config".to_string());
    }

    if problems.is_empty() {
        Ok(Config {
            dataset,
            reference_time,
            reference_time_text,
            min_rows,
            pass_score,
            warn_score,
            null_tokens,
            columns,
        })
    } else {
        Err(problems)
    }
}

fn score_field(value: &Value, key: &str, default: f64, problems: &mut Vec<String>) -> f64 {
    match value.get(key) {
        None => default,
        Some(v) => match v.as_f64() {
            Some(n) if (0.0..=100.0).contains(&n) => n,
            _ => {
                problems.push(format!("{} must be a number between 0 and 100", key));
                default
            }
        },
    }
}

fn string_list(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(|s| s.to_string()))
        .collect()
}

struct ReferenceSources<'a> {
    tables: &'a BTreeMap<String, Table>,
    used: BTreeSet<String>,
    null_tokens: &'a [String],
}

impl ReferenceSources<'_> {
    fn keys(&mut self, spec: &Value) -> Result<Vec<String>, String> {
        let field = |key| spec.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let (Some(source), Some(column)) = (field("source"), field("column")) else {
            return Err("references requires both source and column".into());
        };
        if !matches!(spec.as_object(), Some(fields) if fields.len() == 2) {
            return Err("references accepts only source and column for an external lookup".into());
        }
        self.used.insert(source.to_owned());
        let table = self.tables.get(source)
            .ok_or_else(|| format!("missing reference source {source}"))?;
        let index = table.column_index(column)
            .ok_or_else(|| format!("reference source {source} has no column {column}"))?;
        if table.rows.is_empty() {
            return Err(format!("reference source {source} has no rows"));
        }

        // Match the batch's trimmed text without converting IDs to numbers.
        // Repeated keys do not add another match. Preserve first-seen order.
        let mut seen = HashSet::new();
        let mut keys = Vec::new();
        for (offset, row) in table.rows.iter().enumerate() {
            let key = row.get(index).map_or("", |value| value.trim());
            if key.is_empty() || is_null(key, self.null_tokens) {
                return Err(format!("reference source {source} has a missing key at row {}", offset + 1));
            }
            if seen.insert(key) {
                keys.push(key.to_owned());
            }
        }
        Ok(keys)
    }
}

fn parse_column(
    item: &Value,
    sources: &mut ReferenceSources<'_>,
    problems: &mut Vec<String>,
) -> Option<ColumnSpec> {
    let fields = item.as_object()?;
    for (key, _) in fields {
        if !COLUMN_KEYS.contains(&key.as_str()) {
            problems.push(format!("unknown column key {}", key));
        }
    }
    let name = match item.get("name").and_then(|v| v.as_str()) {
        Some(name) if !name.trim().is_empty() => name.to_string(),
        _ => {
            problems.push("every column needs a non empty name".to_string());
            return None;
        }
    };
    let label = name.clone();

    let column_type = match item.get("type") {
        None => None,
        Some(v) => match v.as_str().and_then(ColumnType::parse) {
            Some(kind) => Some(kind),
            None => {
                problems.push(format!(
                    "column {} has unknown type, use integer, number, boolean, date, timestamp, or string",
                    label
                ));
                None
            }
        },
    };

    let severity = match item.get("severity") {
        None => Severity::Major,
        Some(v) => match v.as_str().and_then(Severity::parse) {
            Some(severity) => severity,
            None => {
                problems.push(format!("column {} severity must be minor, major, or critical", label));
                Severity::Major
            }
        },
    };

    let flag = |key: &str, default: bool, problems: &mut Vec<String>| match item.get(key) {
        None => default,
        Some(v) => v.as_bool().unwrap_or_else(|| {
            problems.push(format!("column {} {} must be true or false", label, key));
            default
        }),
    };
    let required = flag("required", true, problems);
    let nullable = flag("nullable", false, problems);
    let unique = flag("unique", false, problems);

    let rate = |key: &str, problems: &mut Vec<String>| -> Option<f64> {
        match item.get(key) {
            None => None,
            Some(v) => match v.as_f64() {
                Some(n) if (0.0..=1.0).contains(&n) => Some(n),
                _ => {
                    problems.push(format!("column {} {} must be between 0 and 1", label, key));
                    None
                }
            },
        }
    };
    let max_null_rate = if nullable {
        rate("max_null_rate", problems).unwrap_or(1.0)
    } else {
        rate("max_null_rate", problems).unwrap_or(0.0)
    };
    let warn_null_rate = rate("warn_null_rate", problems);
    if let Some(warn) = warn_null_rate {
        if warn > max_null_rate {
            problems.push(format!("column {} warn_null_rate exceeds max_null_rate", label));
        }
    }

    let min = item.get("min").and_then(|v| v.as_f64());
    let max = item.get("max").and_then(|v| v.as_f64());
    if item.get("min").is_some() && min.is_none() {
        problems.push(format!("column {} min must be a number", label));
    }
    if item.get("max").is_some() && max.is_none() {
        problems.push(format!("column {} max must be a number", label));
    }
    if let (Some(lo), Some(hi)) = (min, max) {
        if lo > hi {
            problems.push(format!("column {} min exceeds max", label));
        }
    }
    if (min.is_some() || max.is_some())
        && !matches!(column_type, Some(ColumnType::Integer | ColumnType::Number))
    {
        problems.push(format!("column {} range checks need a numeric type", label));
    }

    let pattern = match item.get("pattern") {
        None => None,
        Some(v) => match v.as_str() {
            Some(source) => match Pattern::compile(source) {
                Ok(compiled) => Some(compiled),
                Err(e) => {
                    problems.push(format!("column {} pattern is invalid: {}", label, e));
                    None
                }
            },
            None => {
                problems.push(format!("column {} pattern must be a string", label));
                None
            }
        },
    };

    let allowed_values = match item.get("allowed_values") {
        None => None,
        Some(v) => match string_list(v) {
            Some(list) if !list.is_empty() => Some(list),
            _ => {
                problems.push(format!("column {} allowed_values must be a non empty string array", label));
                None
            }
        },
    };

    let references = match item.get("references") {
        None => None,
        Some(v) if v.get("source").is_some() || v.get("column").is_some() => {
            match sources.keys(v) {
                Ok(keys) => Some(keys),
                Err(error) => {
                    problems.push(format!("column {label} {error}"));
                    None
                }
            }
        }
        Some(v) => {
            if let Some(fields) = v.as_object() {
                for (key, _) in fields {
                    if key != "values" {
                        problems.push(format!("column {} unknown references key {}", label, key));
                    }
                }
            }
            let values = v
                .get("values")
                .and_then(string_list)
                .or_else(|| string_list(v));
            match values {
                Some(list) if !list.is_empty() => Some(list),
                _ => {
                    problems.push(format!(
                        "column {} references needs a non empty values array",
                        label
                    ));
                    None
                }
            }
        }
    };

    let max_age_hours = match item.get("max_age_hours") {
        None => None,
        Some(v) => match v.as_f64() {
            Some(n) if n > 0.0 => Some(n),
            _ => {
                problems.push(format!("column {} max_age_hours must be above zero", label));
                None
            }
        },
    };
    if max_age_hours.is_some()
        && !matches!(column_type, Some(ColumnType::Date | ColumnType::Timestamp))
    {
        problems.push(format!("column {} freshness needs a date or timestamp type", label));
    }

    let drift = item.get("drift").and_then(|v| parse_drift(v, &label, problems));
    if drift.is_some() && !matches!(column_type, Some(ColumnType::Integer | ColumnType::Number)) {
        problems.push(format!("column {} drift needs a numeric type", label));
    }

    let categorical_drift = item.get("categorical_drift").and_then(|v| {
        if column_type != Some(ColumnType::Text) {
            problems.push(format!("column {label} categorical_drift needs a string type"));
        }
        parse_categorical_drift(v, &label, sources.null_tokens, severity, problems)
    });

    Some(ColumnSpec {
        name,
        column_type,
        required,
        nullable,
        max_null_rate,
        warn_null_rate,
        unique,
        min,
        max,
        pattern,
        allowed_values,
        references,
        max_age_hours,
        drift,
        categorical_drift,
        severity,
    })
}

fn parse_categorical_drift(
    value: &Value,
    label: &str,
    null_tokens: &[String],
    default_severity: Severity,
    problems: &mut Vec<String>,
) -> Option<CategoricalDriftSpec> {
    let prefix = format!("column {label} categorical_drift");
    let Some(fields) = value.as_object() else {
        problems.push(format!("{prefix} must be an object"));
        return None;
    };
    for (key, _) in fields {
        if !matches!(key.as_str(), "baseline" | "warn" | "fail" | "severity") {
            problems.push(format!("{prefix} unknown setting {key}"));
        }
    }

    let warn = value.get("warn").and_then(Value::as_f64).unwrap_or(0.0);
    let fail = value.get("fail").and_then(Value::as_f64).unwrap_or(0.0);
    if !(0.0 < warn && warn < fail && fail <= 1.0) {
        problems.push(format!("{prefix} requires 0 < warn < fail <= 1"));
    }
    let severity = match value.get("severity") {
        None => default_severity,
        Some(v) => v.as_str().and_then(Severity::parse).unwrap_or_else(|| {
            problems.push(format!("{prefix} severity is invalid"));
            default_severity
        }),
    };

    // JSON numbers use f64. Bound both the counts and their total so every
    // count in the histogram survives conversion to an integer.
    const MAX_TOTAL: u64 = (1_u64 << f64::MANTISSA_DIGITS) - 1;
    let Some(counts) = value.get("baseline").and_then(Value::as_object) else {
        problems.push(format!("{prefix} baseline must map labels to counts"));
        return None;
    };
    let mut baseline = BTreeMap::new();
    let mut total = 0_u64;
    for (raw, value) in counts {
        let key = raw.trim();
        if key.is_empty() || is_null(key, null_tokens) || baseline.contains_key(key) {
            problems.push(format!("{prefix} needs distinct, nonblank, non-null baseline labels"));
            return None;
        }
        let count = value.as_f64().unwrap_or(0.0);
        if count < 1.0 || count.fract() != 0.0 || count > (MAX_TOTAL - total) as f64 {
            problems.push(format!("{prefix} needs positive integer counts totaling at most {MAX_TOTAL}"));
            return None;
        }
        total += count as u64;
        baseline.insert(key.to_owned(), count as u64);
    }
    if total < 10 {
        problems.push(format!("{prefix} baseline needs at least 10 observations"));
        return None;
    }
    Some(CategoricalDriftSpec { baseline, warn, fail, severity })
}

fn parse_drift(value: &Value, label: &str, problems: &mut Vec<String>) -> Option<DriftSpec> {
    let Some(fields) = value.as_object() else {
        problems.push(format!("column {} drift must be an object", label));
        return None;
    };
    for (key, _) in fields {
        if !matches!(
            key.as_str(),
            "baseline" | "psi_warn" | "psi_fail" | "ks_warn" | "ks_fail" | "severity"
        ) {
            problems.push(format!("column {} unknown drift key {}", label, key));
        }
    }
    let baseline: Option<Vec<f64>> = value
        .get("baseline")
        .and_then(|v| v.as_array())
        .and_then(|items| items.iter().map(|item| item.as_f64()).collect());
    let baseline = match baseline {
        Some(list) if list.len() >= 10 => list,
        _ => {
            problems.push(format!(
                "column {} drift baseline needs at least 10 numbers",
                label
            ));
            Vec::new()
        }
    };
    let mut threshold = |key: &str, default: f64| match value.get(key) {
        None => default,
        Some(Value::Number(n)) => *n,
        Some(_) => {
            problems.push(format!("column {} drift {} must be a number", label, key));
            default
        }
    };
    let psi_warn = threshold("psi_warn", 0.1);
    let psi_fail = threshold("psi_fail", 0.25);
    let ks_warn = threshold("ks_warn", 0.1);
    let ks_fail = threshold("ks_fail", 0.2);
    if psi_warn < 0.0 || psi_fail < psi_warn {
        problems.push(format!("column {} psi thresholds must rise from warn to fail", label));
    }
    if ks_warn < 0.0 || ks_fail < ks_warn || ks_fail > 1.0 {
        problems.push(format!("column {} ks thresholds must rise within 0 to 1", label));
    }
    let severity = match value.get("severity") {
        None => Severity::Major,
        Some(v) => v.as_str().and_then(Severity::parse).unwrap_or_else(|| {
            problems.push(format!("column {} drift severity is invalid", label));
            Severity::Major
        }),
    };
    Some(DriftSpec { baseline, psi_warn, psi_fail, ks_warn, ks_fail, severity })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_limits_must_not_round_into_another_integer() {
        let text = r#"{"columns":[{"min":-9007199254740993,"max":9007199254740993,
            "name":"id","type":"integer"}]}"#;
        let problems = parse_config(text).unwrap_err();
        assert!(problems.iter().any(|p| p.contains("id min cannot be represented exactly")));
        assert!(problems.iter().any(|p| p.contains("id max cannot be represented exactly")));
        assert!(parse_config(&text.replace("integer", "number")).is_ok());
        assert!(parse_config(&text.replace("9007199254740993", "9007199254740994")).is_ok());
        assert!(crate::json::parse(text).is_ok());
    }

    #[test]
    fn one_lookup_can_supply_two_columns_without_changing_inline_keys() {
        let text = r#"{"columns":[
            {"name":"client","references":{"source":"users","column":"id"}},
            {"name":"region","references":{"source":"users","column":"country"}},
            {"name":"status","references":{"values":["open","paid"]}}
        ]}"#;
        let users = crate::table::load(
            "users", crate::table::Format::Csv, "id,country\n 001 ,CA\n1,CA\n"
        ).unwrap();
        assert!(parse_config(text).is_err());
        let tables = BTreeMap::from([("users".to_owned(), users)]);
        let config = parse_config_with_references(text, &tables).unwrap();
        let keys = |i: usize| config.columns[i].references.as_ref().unwrap().clone();
        assert_eq!(keys(0), vec!["001", "1"]);
        assert_eq!(keys(1), vec!["CA"]);
        assert_eq!(keys(2), vec!["open", "paid"]);
    }

    #[test]
    fn valid_config_parses() {
        let config = parse_config(
            r#"{"dataset":"orders","columns":[{"name":"id","type":"integer","unique":true}]}"#,
        )
        .unwrap();
        assert_eq!(config.dataset, "orders");
        assert_eq!(config.columns.len(), 1);
        assert_eq!(config.pass_score, 90.0);
    }

    #[test]
    fn invalid_config_lists_every_problem() {
        let problems = parse_config(
            r#"{"pass_score":50,"warn_score":80,"bogus":1,"columns":[
              {"name":"amount","type":"money","min":10,"max":5},
              {"name":"amount","type":"number"},
              {"name":"email","pattern":"(open"}
            ]}"#,
        )
        .unwrap_err();
        assert!(problems.len() >= 5, "{:?}", problems);
    }

    #[test]
    fn freshness_needs_reference_time() {
        let problems = parse_config(
            r#"{"columns":[{"name":"seen_at","type":"timestamp","max_age_hours":24}]}"#,
        )
        .unwrap_err();
        assert!(problems.iter().any(|p| p.contains("reference_time")));
    }
}
