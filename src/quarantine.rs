//! Redacted quarantine: the rows that failed row level rules, recorded
//! without raw values.
//!
//! Each entry keeps the data row number, the rule identifiers that
//! caught it, and for every cell a short hash fingerprint plus a masked
//! preview. The owning team can join fingerprints back to source rows
//! inside their own systems, while the report itself stays safe to
//! paste into a ticket.

use crate::hash::{fingerprint, mask};
use crate::json::Value;
use crate::rules::RuleResult;
use crate::table::Table;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct QuarantineCell {
    pub column: String,
    pub fingerprint: String,
    pub masked: String,
}

#[derive(Clone, Debug)]
pub struct QuarantineEntry {
    pub row: usize,
    pub rules: Vec<String>,
    pub cells: Vec<QuarantineCell>,
}

pub fn build_quarantine(table: &Table, results: &[RuleResult]) -> Vec<QuarantineEntry> {
    let mut by_row: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for result in results {
        for row in &result.all_failing_rows {
            by_row.entry(*row).or_default().push(result.id.clone());
        }
    }
    by_row
        .into_iter()
        .map(|(row, rules)| {
            let cells = table
                .columns
                .iter()
                .enumerate()
                .map(|(index, column)| {
                    let value = table.cell(row - 1, index);
                    QuarantineCell {
                        column: column.clone(),
                        fingerprint: fingerprint(value),
                        masked: mask(value),
                    }
                })
                .collect();
            QuarantineEntry { row, rules, cells }
        })
        .collect()
}

pub fn quarantine_json(entries: &[QuarantineEntry]) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|entry| {
                Value::Object(vec![
                    ("row".to_string(), Value::Number(entry.row as f64)),
                    (
                        "rules".to_string(),
                        Value::Array(
                            entry.rules.iter().map(|r| Value::Text(r.clone())).collect(),
                        ),
                    ),
                    (
                        "cells".to_string(),
                        Value::Array(
                            entry
                                .cells
                                .iter()
                                .map(|cell| {
                                    Value::Object(vec![
                                        ("column".to_string(), Value::Text(cell.column.clone())),
                                        (
                                            "fingerprint".to_string(),
                                            Value::Text(cell.fingerprint.clone()),
                                        ),
                                        ("masked".to_string(), Value::Text(cell.masked.clone())),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ])
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_config;
    use crate::rules::run_rules;
    use crate::table::{load, Format};

    #[test]
    fn raw_values_never_appear() {
        let table = load(
            "t",
            Format::Csv,
            "id,email\n1,real.person@example.com\n2,not-an-email\n",
        )
        .unwrap();
        let config = parse_config(
            r#"{"dataset":"t","columns":[{"name":"email","pattern":"[^@\\s]+@[^@\\s]+\\.[^@\\s]+"}]}"#,
        )
        .unwrap();
        let entries = build_quarantine(&table, &run_rules(&table, &config));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].row, 2);
        let text = quarantine_json(&entries).to_compact();
        assert!(!text.contains("not-an-email"));
        assert!(!text.contains("real.person"));
    }
}
