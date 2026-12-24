//! Rule engine: one result per declared check.
//!
//! Row level rules record the exact failing row numbers so quarantine
//! can be built without a second pass. Table level rules such as drift
//! and freshness record the measured statistic instead. Every result
//! carries checked and failed counts, so a rate in a report always has
//! its denominator next to it.

use crate::config::{ColumnSpec, ColumnType, Config, Severity};
use crate::datetime;
use crate::json::format_number;
use crate::stats;
use crate::table::{is_null, Table};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pass,
    Warn,
    Fail,
}

impl Status {
    pub fn name(&self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RuleResult {
    pub id: String,
    pub column: Option<String>,
    pub kind: &'static str,
    pub severity: Severity,
    pub status: Status,
    pub checked: usize,
    pub failed: usize,
    pub message: String,
    /// One based data row numbers that failed, capped for report size.
    pub failing_rows: Vec<usize>,
    /// Full failing row list for quarantine building.
    pub all_failing_rows: Vec<usize>,
    pub metrics: Vec<(String, f64)>,
}

impl RuleResult {
    pub fn failure_rate(&self) -> f64 {
        // Row count failures measure missing rows, which can exceed the
        // number present. An empty batch below the minimum fails fully.
        if self.kind == "row_count" && self.failed > self.checked {
            1.0
        } else if self.checked == 0 {
            0.0
        } else {
            self.failed as f64 / self.checked as f64
        }
    }

    fn new(
        id: String,
        column: Option<String>,
        kind: &'static str,
        severity: Severity,
    ) -> RuleResult {
        RuleResult {
            id,
            column,
            kind,
            severity,
            status: Status::Pass,
            checked: 0,
            failed: 0,
            message: String::new(),
            failing_rows: Vec::new(),
            all_failing_rows: Vec::new(),
            metrics: Vec::new(),
        }
    }

    fn finish_rows(&mut self, checked: usize, failing: Vec<usize>, pass_msg: String, fail_msg: String) {
        self.checked = checked;
        self.failed = failing.len();
        self.failing_rows = failing.iter().take(20).copied().collect();
        self.all_failing_rows = failing;
        if self.failed == 0 {
            self.status = Status::Pass;
            self.message = pass_msg;
        } else {
            self.status = Status::Fail;
            self.message = fail_msg;
        }
    }
}

/// Run every rule the config declares against the table.
pub fn run_rules(table: &Table, config: &Config) -> Vec<RuleResult> {
    let mut results = Vec::new();
    results.push(row_count_rule(table, config));
    for spec in &config.columns {
        column_rules(table, config, spec, &mut results);
    }
    results
}

fn row_count_rule(table: &Table, config: &Config) -> RuleResult {
    let mut result = RuleResult::new(
        format!("{}.row_count", config.dataset),
        None,
        "row_count",
        Severity::Critical,
    );
    result.checked = table.rows.len();
    if table.rows.len() >= config.min_rows {
        result.status = Status::Pass;
        result.message = format!("{} rows, minimum {}", table.rows.len(), config.min_rows);
    } else {
        result.status = Status::Fail;
        result.failed = config.min_rows - table.rows.len();
        result.message = format!(
            "{} rows, below minimum {}",
            table.rows.len(),
            config.min_rows
        );
    }
    result
}

fn column_rules(table: &Table, config: &Config, spec: &ColumnSpec, results: &mut Vec<RuleResult>) {
    let prefix = format!("{}.{}", config.dataset, spec.name);
    let index = table.column_index(&spec.name);

    // Schema rule first: a missing required column fails here and the
    // remaining checks for that column are skipped, since every one of
    // them would fail for the same root cause.
    let mut schema = RuleResult::new(
        format!("{}.schema", prefix),
        Some(spec.name.clone()),
        "schema",
        Severity::Critical,
    );
    schema.checked = 1;
    match index {
        Some(_) => {
            schema.status = Status::Pass;
            schema.message = format!("column {} present", spec.name);
            results.push(schema);
        }
        None => {
            if spec.required {
                schema.status = Status::Fail;
                schema.failed = 1;
                schema.message = format!("required column {} is missing", spec.name);
                results.push(schema);
            }
            return;
        }
    }
    let index = index.unwrap();
    let values: Vec<&str> = table.rows.iter().map(|row| row[index].as_str()).collect();
    let nulls: Vec<bool> = values.iter().map(|v| is_null(v, &config.null_tokens)).collect();
    let present: Vec<(usize, &str)> = values
        .iter()
        .enumerate()
        .filter(|(i, _)| !nulls[*i])
        .map(|(i, v)| (i + 1, *v))
        .collect();

    results.push(null_rule(&prefix, spec, &nulls));
    if let Some(kind) = spec.column_type {
        let failing: Vec<usize> = present
            .iter()
            .filter(|(_, v)| !kind.accepts(v))
            .map(|(row, _)| *row)
            .collect();
        let mut result = rule(&prefix, spec, "type");
        result.finish_rows(
            present.len(),
            failing,
            format!("every value reads as {}", kind.name()),
            format!("values that do not read as {}", kind.name()),
        );
        results.push(result);
    }
    if spec.unique {
        results.push(unique_rule(&prefix, spec, &present));
    }
    if spec.min.is_some() || spec.max.is_some() {
        let failing: Vec<usize> = present
            .iter()
            .filter(|(_, v)| outside_range(spec, v.trim()))
            .map(|(row, _)| *row)
            .collect();
        let mut result = rule(&prefix, spec, "range");
        result.finish_rows(
            present.len(),
            failing,
            range_message(spec, true),
            range_message(spec, false),
        );
        results.push(result);
    }
    if let Some(pattern) = &spec.pattern {
        let failing: Vec<usize> = present
            .iter()
            .filter(|(_, v)| !pattern.is_full_match(v.trim()))
            .map(|(row, _)| *row)
            .collect();
        let mut result = rule(&prefix, spec, "pattern");
        result.finish_rows(
            present.len(),
            failing,
            format!("every value matches {}", pattern.source()),
            format!("values outside pattern {}", pattern.source()),
        );
        results.push(result);
    }
    if let Some(allowed) = &spec.allowed_values {
        let failing: Vec<usize> = present
            .iter()
            .filter(|(_, v)| !allowed.iter().any(|a| a == v.trim()))
            .map(|(row, _)| *row)
            .collect();
        let mut result = rule(&prefix, spec, "allowed_values");
        result.finish_rows(
            present.len(),
            failing,
            format!("values stay within {} allowed entries", allowed.len()),
            "values outside the allowed set".to_string(),
        );
        results.push(result);
    }
    if let Some(references) = &spec.references {
        let keys: HashSet<&str> = references.iter().map(String::as_str).collect();
        let failing: Vec<usize> = present
            .iter()
            .filter(|(_, v)| !keys.contains(v.trim()))
            .map(|(row, _)| *row)
            .collect();
        let mut result = rule(&prefix, spec, "referential");
        result.finish_rows(
            present.len(),
            failing,
            format!("every value resolves against {} reference keys", references.len()),
            "values with no matching reference key".to_string(),
        );
        results.push(result);
    }
    if let Some(max_age) = spec.max_age_hours {
        if let Some(reference) = config.reference_time {
            results.push(freshness_rule(&prefix, spec, &present, reference, max_age));
        }
    }
    if let Some(drift) = &spec.drift {
        results.push(drift_rule(&prefix, spec, &present, drift));
    }
    if let Some(drift) = &spec.categorical_drift {
        results.push(categorical_drift_rule(&prefix, spec, &present, drift));
    }
}

fn rule(prefix: &str, spec: &ColumnSpec, kind: &'static str) -> RuleResult {
    RuleResult::new(
        format!("{}.{}", prefix, kind),
        Some(spec.name.clone()),
        kind,
        spec.severity,
    )
}

// Compare valid integer cells before converting anything to floating point.
// The wider limits leave room for a bound just outside the entire i64 domain.
// A malformed cell belongs to the type rule.
fn outside_range(spec: &ColumnSpec, text: &str) -> bool {
    if spec.column_type == Some(ColumnType::Integer) {
        let Ok(value) = text.parse::<i64>() else { return false };
        let n = i128::from(value);
        return spec.min.is_some_and(|lo| n < lo.ceil() as i128)
            || spec.max.is_some_and(|hi| n > hi.floor() as i128);
    }
    let Ok(n) = text.parse::<f64>() else { return false };
    n.is_finite()
        && (spec.min.is_some_and(|lo| n < lo) || spec.max.is_some_and(|hi| n > hi))
}

fn range_message(spec: &ColumnSpec, passing: bool) -> String {
    let display = |n: f64| {
        if spec.column_type == Some(ColumnType::Integer) && n.fract() == 0.0 {
            format!("{n:.0}")
        } else {
            n.to_string()
        }
    };
    let bounds = match (spec.min.map(display), spec.max.map(display)) {
        (Some(lo), Some(hi)) => format!("between {} and {}", lo, hi),
        (Some(lo), None) => format!("at or above {}", lo),
        (None, Some(hi)) => format!("at or below {}", hi),
        (None, None) => "unbounded".to_string(),
    };
    if passing {
        format!("every value {}", bounds)
    } else {
        format!("values outside the range {}", bounds)
    }
}

fn null_rule(prefix: &str, spec: &ColumnSpec, nulls: &[bool]) -> RuleResult {
    let mut result = rule(prefix, spec, "not_null");
    let failing: Vec<usize> = nulls
        .iter()
        .enumerate()
        .filter(|(_, is_null)| **is_null)
        .map(|(i, _)| i + 1)
        .collect();
    let rate = if nulls.is_empty() {
        0.0
    } else {
        failing.len() as f64 / nulls.len() as f64
    };
    result.checked = nulls.len();
    result.failed = failing.len();
    result.failing_rows = failing.iter().take(20).copied().collect();
    result.all_failing_rows = failing;
    result.metrics.push(("null_rate".to_string(), rate));
    if rate > spec.max_null_rate {
        result.status = Status::Fail;
        result.message = format!(
            "null rate {} above limit {}",
            format_number(rate),
            format_number(spec.max_null_rate)
        );
    } else if spec.warn_null_rate.map_or(false, |warn| rate > warn) {
        result.status = Status::Warn;
        result.all_failing_rows.clear();
        result.failing_rows.clear();
        result.message = format!(
            "null rate {} above watch line {}",
            format_number(rate),
            format_number(spec.warn_null_rate.unwrap())
        );
    } else {
        result.status = Status::Pass;
        result.failed = 0;
        result.message = format!(
            "null rate {} within limit {}",
            format_number(rate),
            format_number(spec.max_null_rate)
        );
        // Within the allowance, nulls are not quarantined.
        result.all_failing_rows.clear();
        result.failing_rows.clear();
    }
    result
}

fn unique_rule(prefix: &str, spec: &ColumnSpec, present: &[(usize, &str)]) -> RuleResult {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut failing = Vec::new();
    for (row, value) in present {
        let key = value.trim();
        if seen.insert(key, *row).is_some() {
            failing.push(*row);
        }
    }
    let mut result = rule(prefix, spec, "unique");
    let duplicates = failing.len();
    result.finish_rows(
        present.len(),
        failing,
        "every value is distinct".to_string(),
        format!("{} duplicate occurrences beyond the first", duplicates),
    );
    result
}

fn freshness_rule(
    prefix: &str,
    spec: &ColumnSpec,
    present: &[(usize, &str)],
    reference: i64,
    max_age_hours: f64,
) -> RuleResult {
    let mut newest: Option<i64> = None;
    let mut failing = Vec::new();
    for (row, value) in present {
        match datetime::parse_timestamp(value) {
            Some(epoch) => {
                if epoch > reference {
                    failing.push(*row); // future dated rows are a defect
                } else {
                    newest = Some(newest.map_or(epoch, |n: i64| n.max(epoch)));
                }
            }
            None => {} // type rule owns unparsable values
        }
    }
    let mut result = rule(prefix, spec, "freshness");
    result.checked = present.len();
    let age_hours = newest.map(|epoch| (reference - epoch) as f64 / 3600.0);
    if let Some(age) = age_hours {
        result.metrics.push(("newest_age_hours".to_string(), age));
    }
    result.metrics.push(("future_rows".to_string(), failing.len() as f64));
    result.failed = failing.len();
    result.failing_rows = failing.iter().take(20).copied().collect();
    result.all_failing_rows = failing;
    match age_hours {
        None => {
            result.status = Status::Fail;
            result.failed = result.checked;
            result.message = "no readable timestamps to judge freshness".to_string();
        }
        Some(age) if age > max_age_hours => {
            result.status = Status::Fail;
            result.failed = result.checked;
            result.message = format!(
                "newest value is {:.1} hours old, limit {:.1}",
                age, max_age_hours
            );
        }
        Some(age) if !result.all_failing_rows.is_empty() => {
            result.status = Status::Fail;
            result.message = format!(
                "newest value is {:.1} hours old but {} rows are future dated",
                age,
                result.all_failing_rows.len()
            );
        }
        Some(age) => {
            result.status = Status::Pass;
            result.message = format!("newest value is {:.1} hours old, limit {:.1}", age, max_age_hours);
        }
    }
    result
}

fn categorical_drift_rule(
    prefix: &str,
    spec: &ColumnSpec,
    present: &[(usize, &str)],
    drift: &crate::config::CategoricalDriftSpec,
) -> RuleResult {
    let mut result = RuleResult::new(
        format!("{prefix}.categorical_drift"),
        Some(spec.name.clone()),
        "categorical_drift",
        drift.severity,
    );
    result.checked = present.len();
    if present.len() < 10 {
        result.status = Status::Warn;
        result.message = format!(
            "only {} non-null values, too few to judge categorical drift",
            present.len()
        );
        return result;
    }

    let distance = stats::chi_square_distance(&drift.baseline, present);
    result.metrics.push(("chi_square_distance".to_string(), distance));
    if distance >= drift.fail {
        result.status = Status::Fail;
        // Apply the full deduction without attributing the shift to any row.
        result.failed = present.len();
    } else if distance >= drift.warn {
        result.status = Status::Warn;
    }
    result.message = format!(
        "chi-square distance {distance} (warn at {}, fail at {})",
        drift.warn, drift.fail
    );
    result
}

fn drift_rule(
    prefix: &str,
    spec: &ColumnSpec,
    present: &[(usize, &str)],
    drift: &crate::config::DriftSpec,
) -> RuleResult {
    let current: Vec<f64> = present
        .iter()
        .filter_map(|(_, v)| v.trim().parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .collect();
    let mut result = RuleResult::new(
        format!("{}.drift", prefix),
        Some(spec.name.clone()),
        "drift",
        drift.severity,
    );
    result.checked = current.len();
    if current.len() < 10 {
        result.status = Status::Warn;
        result.message = format!(
            "only {} numeric values, too few to judge drift",
            current.len()
        );
        return result;
    }
    let psi = stats::population_stability_index(&drift.baseline, &current);
    let ks = stats::ks_statistic(&drift.baseline, &current);
    result.metrics.push(("psi".to_string(), psi));
    result.metrics.push(("ks".to_string(), ks));
    result.metrics.push(("baseline_mean".to_string(), stats::mean(&drift.baseline)));
    result.metrics.push(("current_mean".to_string(), stats::mean(&current)));
    result.metrics.push(("baseline_std".to_string(), stats::std_dev(&drift.baseline)));
    result.metrics.push(("current_std".to_string(), stats::std_dev(&current)));
    if psi >= drift.psi_fail || ks >= drift.ks_fail {
        result.status = Status::Fail;
        result.failed = current.len();
        result.message = format!(
            "distribution moved: psi {:.3} (fail at {:.3}), ks {:.3} (fail at {:.3})",
            psi, drift.psi_fail, ks, drift.ks_fail
        );
    } else if psi >= drift.psi_warn || ks >= drift.ks_warn {
        result.status = Status::Warn;
        result.message = format!(
            "distribution shifting: psi {:.3} (watch at {:.3}), ks {:.3} (watch at {:.3})",
            psi, drift.psi_warn, ks, drift.ks_warn
        );
    } else {
        result.status = Status::Pass;
        result.message = format!("distribution steady: psi {:.3}, ks {:.3}", psi, ks);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_config;
    use crate::table::{load, Format};

    fn run(csv: &str, config_text: &str) -> Vec<RuleResult> {
        let table = load("orders", Format::Csv, csv).unwrap();
        let config = parse_config(config_text).unwrap();
        run_rules(&table, &config)
    }

    #[test]
    fn inclusive_category_thresholds_survive_different_sample_sizes() {
        for (baseline, a, b, threshold) in [
            (r#"{"A":10}"#, 8, 4, 0.20_f64),
            // Same proportions with the largest allowed baseline total.
            (r#"{"A":9007199254740991}"#, 10, 5, 0.20),
            // One shared observation keeps the distance two steps below one.
            (r#"{"A":1,"C":9007199254740990}"#, 1, 9, f64::from_bits(1.0_f64.to_bits() - 2)),
            (r#"{"A":10}"#, 9, 7, 0.28),
            (r#"{"A":1,"B":11}"#, 4, 12, 0.05),
            (r#"{"A":8,"B":1,"C":1}"#, 10, 0, 1.0 / 9.0),
        ] {
            let contract = r#"{"dataset":"orders","columns":[{"name":"status","type":"string",
                "categorical_drift":{"baseline":COUNTS,"warn":0.01,"fail":LIMIT}}]}"#
                .replace("COUNTS", baseline);
            let csv = format!("status\n{}{}", "A\n".repeat(a), "B\n".repeat(b));
            // Raising the cutoff by one representable step must still matter.
            let above = f64::from_bits(threshold.to_bits() + 1);
            for (limit, expected) in [(threshold, Status::Fail), (above, Status::Warn)] {
                let results = run(&csv, &contract.replace("LIMIT", &limit.to_string()));
                let drift = results.iter().find(|r| r.kind == "categorical_drift").unwrap();
                assert_eq!(drift.metrics[0].1, threshold);
                assert_eq!(drift.status, expected);
            }
        }
    }

    #[test]
    fn large_category_counts_distinguish_disjoint_from_nearly_disjoint() {
        let contract = r#"{"columns":[{"name":"status","type":"string",
            "categorical_drift":{"baseline":{"A":1,"B":1000000000000000},
            "warn":0.1,"fail":1}}]}"#;
        for (label, expected) in [("C", Status::Fail), ("A", Status::Warn)] {
            let csv = format!("status\n{label}\n{}", "D\n".repeat(10));
            let results = run(&csv, contract);
            let drift = results.iter().find(|r| r.kind == "categorical_drift").unwrap();
            assert_eq!(drift.status, expected);
            assert_eq!(drift.metrics[0].1 == 1.0, label == "C");
        }
    }

    #[test]
    fn orders_example_detects_a_change_in_status_mix() {
        let results = run(
            include_str!("../examples/orders.csv"),
            include_str!("../examples/status-drift.json"),
        );
        let drift = results.iter().find(|r| r.id == "orders.status.categorical_drift").unwrap();
        assert_eq!(drift.checked, 30);
        assert_eq!(drift.status, Status::Fail);
        assert_eq!(drift.severity, Severity::Critical);
        assert!((drift.metrics[0].1 - 0.2255656108597285).abs() < 1e-14);
    }

    #[test]
    fn category_shifts_include_both_new_and_missing_labels() {
        let contract = r#"{
            "dataset":"orders", "null_tokens":["skip"],
            "columns":[{"name":"status","type":"string","severity":"minor",
                "categorical_drift":{"baseline":{" A ":50,"B":50},"warn":0.05,"fail":1}}]
        }"#;
        for (a, b, c, expected, status) in [
            (5, 5, 0, 0.0, Status::Pass),
            (10, 0, 0, 1.0 / 3.0, Status::Warn),
            (5, 4, 1, 1.0 / 18.0, Status::Warn),
            (0, 0, 10, 1.0, Status::Fail),
        ] {
            let csv = format!(
                "status\n{}{}{}skip\n",
                "A\n".repeat(a), " B \n".repeat(b), "a\n".repeat(c)
            );
            let results = run(&csv, contract);
            let drift = results.iter().find(|r| r.kind == "categorical_drift").unwrap();
            assert_eq!(drift.severity, Severity::Minor);
            assert_eq!(drift.status, status);
            assert_eq!(drift.checked, 10);
            assert!((drift.metrics[0].1 - expected).abs() < 1e-14);
            assert!(drift.failing_rows.is_empty() && drift.all_failing_rows.is_empty());
        }
    }

    #[test]
    fn categorical_drift_rejects_invalid_histograms_and_thresholds() {
        let valid = r#"{"dataset":"orders","columns":[{"name":"status","type":"string",
            "categorical_drift":{"baseline":{"private-label":10},"warn":0.1,"fail":0.2}}]}"#;
        assert!(parse_config(valid).is_ok());
        for (key, replacement) in [
            ("string", "integer"),
            ("\"type\":\"string\",", ""),
            ("{\"private-label\":10}", "[]"),
            ("private-label", "  "),
            ("private-label", " NULL "),
            (":10}", ":10,\" private-label \":2}"),
            (":10}", ":0}"),
            (":10}", ":-12}"),
            (":10}", ":9}"),
            (":10}", ":10.5}"),
            (":10}", ":\"10\"}"),
            (":10}", ":9007199254740991,\"B\":1}"),
            ("0.1", "0"),
            ("0.1", "0.2"),
            ("0.2", "1.1"),
            ("0.2", "0.01"),
            ("\"warn\":0.1,", ""),
            ("0.2", "0.2,\"severity\":\"urgent\""),
            ("0.2", "0.2,\"extra\":true"),
        ] {
            let errors = parse_config(&valid.replace(key, replacement)).unwrap_err();
            assert!(errors.iter().all(|e| !e.contains("private-label")));
        }
    }

    #[test]
    fn adjacent_integer_cells_do_not_collapse_at_a_range_limit() {
        let contract = r#"{"dataset":"orders","columns":[{"name":"id","type":"integer",
            "min":-9007199254740992,"max":9007199254740992}]}"#;
        let config = parse_config(contract).unwrap();
        let ids = [
            "9007199254740992", "9007199254740993",
            "-9007199254740992", "-9007199254740993",
        ];
        let csv = format!("id\n{}", ids.join("\n"));
        let lines = ids.iter().map(|id| format!(r#"{{"id":{id}}}"#)).collect::<Vec<_>>().join("\n");
        for (format, data) in [(Format::Csv, csv.as_str()), (Format::Tsv, csv.as_str()), (Format::JsonLines, lines.as_str())] {
            let table = load("orders", format, data).unwrap();
            let results = run_rules(&table, &config);
            let range = results.iter().find(|r| r.kind == "range").unwrap();
            assert_eq!(range.all_failing_rows, vec![2, 4]);
        }
    }

    #[test]
    fn integer_ranges_round_inward_and_leave_bad_cells_to_type_checks() {
        let results = run(
            "id\n-2\n-1\n0\n1\n2\n3.5\n",
            r#"{"dataset":"orders","columns":[{"name":"id","type":"integer","min":-1.5,"max":1.5}]}"#,
        );
        let find = |kind: &str| results.iter().find(|r| r.kind == kind).unwrap();
        assert_eq!(find("range").all_failing_rows, vec![1, 5]);
        assert_eq!(find("type").all_failing_rows, vec![6]);
    }

    #[test]
    fn a_limit_outside_i64_does_not_saturate_to_the_largest_cell() {
        let results = run(
            "id\n9223372036854775807\n",
            r#"{"dataset":"orders","columns":[{"name":"id","type":"integer","min":9223372036854775808}]}"#,
        );
        let range = results.iter().find(|r| r.kind == "range").unwrap();
        assert_eq!(range.all_failing_rows, vec![1]);
        assert!(range.message.contains("9223372036854775808"));
    }

    #[test]
    fn exact_failure_rows() {
        let results = run(
            "id,amount\n1,10\n2,-5\n2,20\n4,oops\n",
            r#"{"dataset":"orders","columns":[
              {"name":"id","type":"integer","unique":true},
              {"name":"amount","type":"number","min":0}
            ]}"#,
        );
        let find = |id: &str| results.iter().find(|r| r.id == id).unwrap();
        assert_eq!(find("orders.id.unique").all_failing_rows, vec![3]);
        assert_eq!(find("orders.amount.range").all_failing_rows, vec![2]);
        assert_eq!(find("orders.amount.type").all_failing_rows, vec![4]);
    }

    #[test]
    fn missing_required_column_short_circuits() {
        let results = run(
            "id\n1\n",
            r#"{"dataset":"orders","columns":[{"name":"amount","type":"number","min":0}]}"#,
        );
        assert_eq!(results.iter().filter(|r| r.column.is_some()).count(), 1);
        assert_eq!(results[1].status, Status::Fail);
    }
}
