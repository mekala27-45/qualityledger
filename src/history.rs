//! Score history: one JSON line per run, trend read back from the file.
//!
//! The ledger is append only. A run identifier hashes the dataset name,
//! row count, score, and reference time, so re-running the same input
//! against the same contract produces the same identifier and duplicate
//! appends are easy to spot.

use crate::hash::sha256_hex;
use crate::json::{self, Value};

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub run_id: String,
    pub dataset: String,
    pub reference_time: String,
    pub rows: usize,
    pub score: f64,
    pub verdict: String,
    pub failed_rules: Vec<String>,
    pub quarantined_rows: usize,
}

impl HistoryEntry {
    pub fn new(
        dataset: &str,
        reference_time: &str,
        rows: usize,
        score: f64,
        verdict: &str,
        failed_rules: Vec<String>,
        quarantined_rows: usize,
    ) -> HistoryEntry {
        let seed = format!(
            "{}|{}|{}|{:.2}|{}",
            dataset,
            reference_time,
            rows,
            score,
            failed_rules.join(",")
        );
        HistoryEntry {
            run_id: sha256_hex(seed.as_bytes())[..12].to_string(),
            dataset: dataset.to_string(),
            reference_time: reference_time.to_string(),
            rows,
            score,
            verdict: verdict.to_string(),
            failed_rules,
            quarantined_rows,
        }
    }

    pub fn to_json_line(&self) -> String {
        Value::Object(vec![
            ("run_id".to_string(), Value::Text(self.run_id.clone())),
            ("dataset".to_string(), Value::Text(self.dataset.clone())),
            ("reference_time".to_string(), Value::Text(self.reference_time.clone())),
            ("rows".to_string(), Value::Number(self.rows as f64)),
            ("score".to_string(), Value::Number(round2(self.score))),
            ("verdict".to_string(), Value::Text(self.verdict.clone())),
            (
                "failed_rules".to_string(),
                Value::Array(
                    self.failed_rules.iter().map(|r| Value::Text(r.clone())).collect(),
                ),
            ),
            (
                "quarantined_rows".to_string(),
                Value::Number(self.quarantined_rows as f64),
            ),
        ])
        .to_compact()
    }

    pub fn from_json_line(line: &str) -> Option<HistoryEntry> {
        let value = json::parse(line).ok()?;
        Some(HistoryEntry {
            run_id: value.get("run_id")?.as_str()?.to_string(),
            dataset: value.get("dataset")?.as_str()?.to_string(),
            reference_time: value.get("reference_time")?.as_str()?.to_string(),
            rows: value.get("rows")?.as_f64()? as usize,
            score: value.get("score")?.as_f64()?,
            verdict: value.get("verdict")?.as_str()?.to_string(),
            failed_rules: value
                .get("failed_rules")?
                .as_array()?
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect(),
            quarantined_rows: value.get("quarantined_rows")?.as_f64()? as usize,
        })
    }
}

fn round2(n: f64) -> f64 {
    (n * 100.0).round() / 100.0
}

pub fn parse_history(text: &str) -> Vec<HistoryEntry> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(HistoryEntry::from_json_line)
        .collect()
}

#[derive(Clone, Debug)]
pub struct Trend {
    pub runs: usize,
    pub latest: f64,
    pub previous: Option<f64>,
    pub delta: Option<f64>,
    pub mean: f64,
    pub minimum: f64,
    pub maximum: f64,
    pub regression: bool,
    pub scores: Vec<f64>,
}

/// Trend over the entries for one dataset, oldest first as stored.
pub fn trend(entries: &[HistoryEntry], dataset: &str) -> Option<Trend> {
    let mine: Vec<&HistoryEntry> = entries.iter().filter(|e| e.dataset == dataset).collect();
    let latest = mine.last()?;
    let previous = if mine.len() >= 2 {
        Some(mine[mine.len() - 2].score)
    } else {
        None
    };
    let scores: Vec<f64> = mine.iter().map(|e| e.score).collect();
    let delta = previous.map(|p| latest.score - p);
    Some(Trend {
        runs: mine.len(),
        latest: latest.score,
        previous,
        delta,
        mean: scores.iter().sum::<f64>() / scores.len() as f64,
        minimum: scores.iter().copied().fold(f64::INFINITY, f64::min),
        maximum: scores.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        regression: delta.map_or(false, |d| d <= -5.0),
        scores,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(score: f64) -> HistoryEntry {
        HistoryEntry::new("orders", "2026-12-20T00:00:00Z", 100, score, "pass", vec![], 0)
    }

    #[test]
    fn round_trip_and_trend() {
        let text = format!("{}\n{}\n", entry(98.0).to_json_line(), entry(88.0).to_json_line());
        let entries = parse_history(&text);
        assert_eq!(entries.len(), 2);
        let trend = trend(&entries, "orders").unwrap();
        assert_eq!(trend.delta, Some(-10.0));
        assert!(trend.regression);
        assert_eq!(trend.mean, 93.0);
    }

    #[test]
    fn run_id_is_deterministic() {
        assert_eq!(entry(90.0).run_id, entry(90.0).run_id);
        assert_ne!(entry(90.0).run_id, entry(91.0).run_id);
    }
}
