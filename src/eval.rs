//! Evaluation with planted defects at known rows.
//!
//! The sample orders table is built by a fixed formula, then defects are
//! planted at named rows: duplicate identifiers, null and malformed
//! emails, negative and unparsable amounts, unknown statuses and
//! customers, out of range quantities, and future timestamps. The gate
//! requires the engine to report the exact failing count per rule and
//! the exact quarantine row set, a clean table to score 100, a shifted
//! amount distribution to fail drift, a stale table to fail freshness,
//! and a broken config to be refused.

use crate::config::parse_config;
use crate::quarantine::build_quarantine;
use crate::rules::{run_rules, Status};
use crate::score::{score, Verdict};
use crate::table::{Format, Table};
use std::collections::BTreeSet;

pub const REFERENCE_TIME: &str = "2026-12-20T12:00:00Z";
pub const ROWS: usize = 240;

fn amount_for(i: usize) -> f64 {
    20.0 + ((i * 37) % 180) as f64 + (i % 7) as f64 * 0.5
}

fn clean_row(i: usize) -> Vec<String> {
    let statuses = ["paid", "shipped", "pending"];
    // Spread orders over the 20 hours before the reference time.
    let minutes_ago = (i * 53) % (20 * 60);
    let total_minutes = 12 * 60 - minutes_ago as i64;
    let (day, hour, minute) = if total_minutes >= 0 {
        (20, total_minutes / 60, total_minutes % 60)
    } else {
        (19, (total_minutes + 24 * 60) / 60, (total_minutes + 24 * 60) % 60)
    };
    vec![
        format!("ORD-{}", 1000 + i),
        format!("CUST-{:03}", (i % 60) + 1),
        format!("user{}@example.com", i),
        format!("{:.2}", amount_for(i)),
        format!("{}", (i % 5) + 1),
        statuses[i % 3].to_string(),
        format!("2026-12-{:02}T{:02}:{:02}:00Z", day, hour, minute),
        if i % 10 == 0 {
            String::new()
        } else {
            format!("{:.2}", (i % 4) as f64 * 2.5)
        },
    ]
}

pub fn columns() -> Vec<String> {
    [
        "order_id",
        "customer_id",
        "email",
        "amount",
        "quantity",
        "status",
        "ordered_at",
        "discount",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

pub fn clean_table() -> Table {
    Table {
        name: "orders".to_string(),
        format: Format::Csv,
        columns: columns(),
        rows: (0..ROWS).map(clean_row).collect(),
    }
}

/// Rows are one based in every expectation below.
pub struct Planted {
    pub table: Table,
    pub expected_by_kind: Vec<(&'static str, usize)>,
    pub expected_quarantine: BTreeSet<usize>,
}

pub fn defective_table() -> Planted {
    let mut table = clean_table();
    let mut quarantine = BTreeSet::new();
    let mut plant = |table: &mut Table, row: usize, column: usize, value: &str| {
        table.rows[row - 1][column] = value.to_string();
        quarantine.insert(row);
    };
    // Duplicate order identifiers: rows 51 and 52 copy row 10.
    let copied = table.rows[9][0].clone();
    plant(&mut table, 51, 0, &copied.clone());
    plant(&mut table, 52, 0, &copied);
    // Null emails.
    for row in [61, 62, 63, 64, 65, 66] {
        plant(&mut table, row, 2, "");
    }
    // Malformed emails.
    for row in [71, 72, 73, 74] {
        plant(&mut table, row, 2, "not-an-email");
    }
    // Negative amounts.
    for row in [81, 82, 83] {
        plant(&mut table, row, 3, "-12.50");
    }
    // Unparsable amounts.
    for row in [91, 92] {
        plant(&mut table, row, 3, "oops");
    }
    // Unknown statuses.
    for row in [101, 102, 103, 104, 105] {
        plant(&mut table, row, 5, "mystery");
    }
    // Customers with no reference key.
    for row in [111, 112, 113, 114] {
        plant(&mut table, row, 1, "CUST-999");
    }
    // Quantities outside 1 to 20.
    plant(&mut table, 121, 4, "0");
    plant(&mut table, 122, 4, "99");
    plant(&mut table, 123, 4, "21");
    // Future timestamps.
    plant(&mut table, 131, 6, "2026-12-25T09:00:00Z");
    plant(&mut table, 132, 6, "2026-12-26T09:00:00Z");

    Planted {
        table,
        expected_by_kind: vec![
            ("unique", 2),
            ("not_null", 6),
            ("pattern", 4),
            ("range", 6), // 3 negative amounts plus 3 quantities, two rules
            ("type", 2),
            ("allowed_values", 5),
            ("referential", 4),
            ("freshness", 2),
        ],
        expected_quarantine: quarantine,
    }
}

pub fn drifted_table() -> Table {
    let mut table = clean_table();
    for row in table.rows.iter_mut() {
        let amount: f64 = row[3].parse().unwrap();
        row[3] = format!("{:.2}", amount + 300.0);
    }
    table
}

pub fn stale_table() -> Table {
    let mut table = clean_table();
    for (i, row) in table.rows.iter_mut().enumerate() {
        row[6] = format!("2026-11-{:02}T08:00:00Z", (i % 28) + 1);
    }
    table
}

pub fn sample_config_text() -> String {
    let baseline: Vec<String> = (0..200).map(|i| format!("{:.2}", amount_for(i))).collect();
    let customers: Vec<String> = (1..=60).map(|i| format!("\"CUST-{:03}\"", i)).collect();
    format!(
        r#"{{
  "dataset": "orders",
  "reference_time": "{}",
  "min_rows": 100,
  "pass_score": 90,
  "warn_score": 70,
  "columns": [
    {{"name": "order_id", "type": "string", "unique": true, "pattern": "ORD-\\d+", "severity": "critical"}},
    {{"name": "customer_id", "type": "string", "pattern": "CUST-\\d+", "references": {{"values": [{}]}}, "severity": "major"}},
    {{"name": "email", "type": "string", "pattern": "[^@\\s]+@[^@\\s]+\\.[^@\\s]+", "severity": "major"}},
    {{"name": "amount", "type": "number", "min": 0, "max": 10000, "severity": "critical",
      "drift": {{"baseline": [{}], "psi_warn": 0.1, "psi_fail": 0.25, "ks_warn": 0.1, "ks_fail": 0.2, "severity": "major"}}}},
    {{"name": "quantity", "type": "integer", "min": 1, "max": 20, "severity": "major"}},
    {{"name": "status", "type": "string", "allowed_values": ["paid", "shipped", "pending"], "severity": "minor"}},
    {{"name": "ordered_at", "type": "timestamp", "max_age_hours": 48, "severity": "major"}},
    {{"name": "discount", "type": "number", "nullable": true, "max_null_rate": 0.2, "warn_null_rate": 0.15, "min": 0, "severity": "minor"}}
  ]
}}"#,
        REFERENCE_TIME,
        customers.join(","),
        baseline.join(",")
    )
}

#[derive(Clone, Debug)]
pub struct EvalReport {
    pub lines: Vec<String>,
    pub passed: bool,
    pub defect_precision: f64,
    pub defect_recall: f64,
}

pub fn run_eval() -> EvalReport {
    let mut lines = Vec::new();
    let mut passed = true;
    let mut check = |ok: bool, line: String, lines: &mut Vec<String>| {
        if !ok {
            passed = false;
        }
        lines.push(format!("{} {}", if ok { "PASS" } else { "FAIL" }, line));
    };

    let config = parse_config(&sample_config_text()).expect("sample config must parse");

    // Clean table: full score, pass verdict, empty quarantine.
    let clean = clean_table();
    let clean_results = run_rules(&clean, &config);
    let clean_card = score(&clean_results, &config);
    check(
        clean_card.score == 100.0 && clean_card.verdict == Verdict::Pass,
        format!(
            "clean table score {:.1} verdict {} across {} rules",
            clean_card.score,
            clean_card.verdict.name(),
            clean_results.len()
        ),
        &mut lines,
    );

    // Defective table: exact counts per rule kind and exact quarantine.
    let planted = defective_table();
    let results = run_rules(&planted.table, &config);
    for (kind, expected) in &planted.expected_by_kind {
        // Range spans two columns, so sum across rules of that kind.
        let found: usize = results
            .iter()
            .filter(|r| r.kind == *kind)
            .map(|r| r.all_failing_rows.len())
            .sum();
        check(
            found == *expected,
            format!("{} defects: expected {}, found {}", kind, expected, found),
            &mut lines,
        );
    }
    let quarantine = build_quarantine(&planted.table, &results);
    let found_rows: BTreeSet<usize> = quarantine.iter().map(|e| e.row).collect();
    let true_positive = found_rows.intersection(&planted.expected_quarantine).count();
    let precision = if found_rows.is_empty() {
        0.0
    } else {
        true_positive as f64 / found_rows.len() as f64
    };
    let recall = true_positive as f64 / planted.expected_quarantine.len() as f64;
    check(
        found_rows == planted.expected_quarantine,
        format!(
            "quarantine rows exact: {} rows, precision {:.3}, recall {:.3}",
            found_rows.len(),
            precision,
            recall
        ),
        &mut lines,
    );
    let card = score(&results, &config);
    check(
        card.verdict == Verdict::Fail && card.critical_failed >= 1,
        format!(
            "defective table score {:.1} grade {} verdict {}",
            card.score,
            card.grade,
            card.verdict.name()
        ),
        &mut lines,
    );

    // Drift and freshness cases.
    let drift_results = run_rules(&drifted_table(), &config);
    let drift = drift_results.iter().find(|r| r.kind == "drift").unwrap();
    check(
        drift.status == Status::Fail,
        format!("drifted amounts fail drift rule: {}", drift.message),
        &mut lines,
    );
    let stale_results = run_rules(&stale_table(), &config);
    let freshness = stale_results.iter().find(|r| r.kind == "freshness").unwrap();
    check(
        freshness.status == Status::Fail,
        format!("stale table fails freshness rule: {}", freshness.message),
        &mut lines,
    );

    // Invalid config refusal.
    let refused = parse_config(
        r#"{"columns":[{"name":"amount","type":"money","min":9,"max":1}]}"#,
    );
    check(
        refused.is_err(),
        format!(
            "invalid config refused with {} problems",
            refused.map(|_| 0).unwrap_or_else(|p| p.len())
        ),
        &mut lines,
    );

    EvalReport { lines, passed, defect_precision: precision, defect_recall: recall }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eval_gates_pass() {
        let report = run_eval();
        assert!(report.passed, "{:?}", report.lines);
        assert_eq!(report.defect_precision, 1.0);
        assert_eq!(report.defect_recall, 1.0);
    }
}
