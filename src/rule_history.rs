//! Aggregate observations for a single rule, in ledger order.

use crate::history::{count, HistoryEntry};
use crate::json::{self, Value};
use crate::rules::RuleResult;
use std::collections::HashSet;

fn allowed_metric(kind: &str, name: &str, n: f64, checked: usize) -> bool {
    if !n.is_finite() || n < 0.0 {
        return false;
    }
    match (kind, name) {
        ("not_null", "null_rate") => checked > 0 && n <= 1.0,
        ("freshness", "future_rows") => n.fract() == 0.0 && n <= checked as f64,
        ("freshness", "newest_age_hours") | ("drift", "psi") => true,
        ("drift", "ks") => n <= 1.0,
        ("categorical_drift", "chi_square_distance") => checked >= 10 && n <= 1.0,
        _ => false,
    }
}

fn valid_counts(kind: &str, status: &str, rows: usize, checked: usize, failed: usize) -> bool {
    let binary = if failed == 0 { "pass" } else { "fail" };
    // A shortfall can exceed the batch size. A schema check examines one
    // column, including on a table with no data rows.
    match kind {
        "row_count" => return checked == rows && status == binary,
        "schema" => return checked == 1 && failed <= 1 && status == binary,
        _ if checked > rows || failed > checked => return false,
        _ => {}
    }
    match kind {
        "not_null" => checked == rows && (status == "pass") == (failed == 0),
        "freshness" if checked == 0 => status == "fail",
        "drift" | "categorical_drift" if checked < 10 => status == "warn" && failed == 0,
        "drift" | "categorical_drift" => failed == if status == "fail" { checked } else { 0 },
        "type" | "unique" | "range" | "pattern" | "allowed_values" | "referential"
        | "freshness" => status == binary,
        _ => false,
    }
}

/// Keep the summary fields intact. Only persist selected aggregates, since
/// messages, samples and even a single-value mean can expose source data.
pub fn record_line(entry: &HistoryEntry, results: &[RuleResult]) -> String {
    let mut fields = entry.fields();
    let mut rules = Vec::with_capacity(results.len());
    for r in results {
        let metrics = r.metrics.iter()
            .filter(|(k, n)| allowed_metric(r.kind, k, *n, r.checked))
            .map(|(k, n)| (k.clone(), Value::Number(*n)))
            .collect();
        let detail = Value::Object(vec![
            ("status".into(), Value::Text(r.status.name().into())),
            ("checked".into(), Value::Number(r.checked as f64)),
            ("failed".into(), Value::Number(r.failed as f64)),
            ("metrics".into(), Value::Object(metrics)),
        ]);
        rules.push((r.id.clone(), detail));
    }
    fields.push(("rule_results".into(), Value::Object(rules)));
    Value::Object(fields).to_compact()
}

/// Validate the whole record even for summary queries and appends. A missing
/// rule_results field is a legacy record. A present but invalid one is an error.
pub(crate) fn read_record(line: &str) -> Option<(HistoryEntry, Value)> {
    let doc = json::parse(line).ok()?;
    let entry = HistoryEntry::from_value(&doc)?;
    if let Some(rules) = doc.get("rule_results") {
        let mut failures: HashSet<_> = entry.failed_rules.iter().map(String::as_str).collect();
        let prefix = format!("{}.", entry.dataset);
        if failures.len() != entry.failed_rules.len() {
            return None;
        }
        rules.get(&format!("{prefix}row_count"))?;
        for (id, detail) in rules.as_object()? {
            let suffix = id.strip_prefix(&prefix)?;
            let status = detail.get("status")?.as_str()?;
            let checked = count(detail, "checked")?;
            let failed = count(detail, "failed")?;
            if detail.as_object()?.len() != 4
                || !matches!(status, "pass" | "warn" | "fail")
                || failures.remove(id.as_str()) != (status == "fail")
            {
                return None;
            }
            let kind = if suffix == "row_count" {
                suffix
            } else {
                let (column, kind) = suffix.rsplit_once('.')?;
                if column.is_empty() || kind == "row_count" {
                    return None;
                }
                kind
            };
            if !valid_counts(kind, status, entry.rows, checked, failed) {
                return None;
            }
            let metrics = detail.get("metrics")?.as_object()?;
            if kind == "categorical_drift" && metrics.len() != usize::from(checked >= 10) {
                return None;
            }
            for (name, value) in metrics {
                if !allowed_metric(kind, name, value.as_f64()?, checked) {
                    return None;
                }
            }
        }
        if !failures.is_empty() {
            return None;
        }
    }
    Some((entry, doc))
}

/// Return every run for this dataset, including gaps. A legacy summary can
/// prove a failure, but silence there says nothing about passes or warnings.
pub fn timeline(text: &str, dataset: &str, rule: &str) -> Result<Value, String> {
    let mut runs = Vec::new();
    let mut seen = false;
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let (entry, doc) = read_record(line)
            .ok_or_else(|| format!("invalid entry on line {}", i + 1))?;
        if entry.dataset != dataset {
            continue;
        }
        let results = doc.get("rule_results");
        let mut fields = vec![
            ("run_id".into(), Value::Text(entry.run_id)),
            ("reference_time".into(), Value::Text(entry.reference_time)),
            ("score".into(), Value::Number(entry.score)),
            ("verdict".into(), Value::Text(entry.verdict)),
        ];
        if let Some(Value::Object(detail)) = results.and_then(|r| r.get(rule)) {
            seen = true;
            fields.extend_from_slice(detail);
        } else {
            let status = if results.is_some() {
                "not_evaluated"
            } else if entry.failed_rules.iter().any(|id| id == rule) {
                seen = true;
                "fail"
            } else {
                "unrecorded"
            };
            fields.push(("status".into(), Value::Text(status.into())));
            fields.push(("checked".into(), Value::Null));
            fields.push(("failed".into(), Value::Null));
            fields.push(("metrics".into(), Value::Object(Vec::new())));
        }
        runs.push(Value::Object(fields));
    }
    if !seen {
        return Err(format!("no recorded observations for {rule} in {dataset}"));
    }
    Ok(Value::Object(vec![
        ("dataset".into(), Value::Text(dataset.into())),
        ("rule".into(), Value::Text(rule.into())),
        ("runs".into(), Value::Array(runs)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_config;
    use crate::run_check;
    use crate::table::{load, Format};

    fn record(config: &str, csv: &str) -> String {
        let config = parse_config(config).unwrap();
        let table = load("orders", Format::Csv, csv).unwrap();
        let outcome = run_check(&table, &config);
        let line = record_line(&outcome.history_entry, &outcome.results);
        assert!(HistoryEntry::from_json_line(&line).is_some());
        line
    }

    #[test]
    fn rising_null_rate_is_visible_at_the_same_score_and_run_id() {
        let config = r#"{"dataset":"orders","columns":[
            {"name":"amount","type":"number","nullable":true,"max_null_rate":0.5}
        ]}"#;
        let a = record(config, "amount\n10\n20\n");
        let b = record(config, "amount\n10\nNULL\n");
        let first = HistoryEntry::from_json_line(&a).unwrap();
        let second = HistoryEntry::from_json_line(&b).unwrap();
        assert_eq!(first.score, second.score);
        assert_eq!(first.run_id, second.run_id);
        let view = timeline(&format!("{a}\n{b}"), "orders", "orders.amount.not_null").unwrap();
        let runs = view.get("runs").unwrap().as_array().unwrap();
        assert_eq!(runs.len(), 2);
        for (run, rate) in runs.iter().zip([0.0, 0.5]) {
            assert_eq!(run.get("status").unwrap().as_str(), Some("pass"));
            assert_eq!(count(run, "failed"), Some(0));
            let metrics = run.get("metrics").unwrap();
            assert_eq!(metrics.get("null_rate").unwrap().as_f64(), Some(rate));
        }
    }

    #[test]
    fn shortfall_schema_and_drift_keep_their_own_denominators() {
        let config = r#"{"dataset":"orders","min_rows":20,"columns":[
            {"name":"amount","type":"number","drift":{"baseline":[1,2,3,4,5,6,7,8,9,10]}}
        ]}"#;
        let empty = record(config, "amount\n");
        let doc = json::parse(&empty).unwrap();
        let rules = doc.get("rule_results").unwrap();
        let row_count = rules.get("orders.row_count").unwrap();
        assert_eq!(count(row_count, "checked"), Some(0));
        assert_eq!(count(row_count, "failed"), Some(20));
        assert_eq!(count(rules.get("orders.amount.schema").unwrap(), "checked"), Some(1));
        let drift = rules.get("orders.amount.drift").unwrap();
        assert_eq!(drift.get("status").unwrap().as_str(), Some("warn"));
        assert_eq!(count(drift, "failed"), Some(0));
        assert!(!empty.contains("null_rate"));
        let full = record(config, "amount\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n");
        assert!(full.contains("\"ks\"") && full.contains("\"psi\""));
        assert!(!full.contains("mean") && !full.contains("std"));
    }

    #[test]
    fn inconsistent_details_are_rejected_even_outside_the_query() {
        let config = r#"{"dataset":"orders","min_rows":2,"columns":[{"name":"id"}]}"#;
        let good = record(config, "id\n1\n");
        for bad in [
            good.replace("\"failed_rules\":[\"orders.row_count\"]", "\"failed_rules\":[]"),
            good.replace("\"null_rate\":0", "\"null_rate\":1.1"),
            good.replace("\"null_rate\"", "\"raw_value\""),
            good.replace("\"checked\":1", "\"checked\":1.5"),
        ] {
            assert_ne!(bad, good);
            assert!(HistoryEntry::from_json_line(&bad).is_none());
            let error = timeline(&format!("{good}\n\n{bad}"), "orders", "orders.id.schema").unwrap_err();
            assert_eq!(error, "invalid entry on line 3");
        }
    }
}
