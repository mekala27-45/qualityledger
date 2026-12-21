//! Optional per-rule aggregates. Never serialize messages, row indexes or cell data.

use crate::config::Severity;
use crate::history::{count, HistoryEntry};
use crate::json::{self, Value};
use crate::RunOutcome;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

#[derive(Debug)]
pub struct Observation {
    pub severity: String,
    pub status: String,
    pub checked: usize,
    pub failed: usize,
    pub deduction: f64,
}

impl Observation {
    fn to_json(&self) -> Value {
        Value::Object(vec![
            ("status".into(), Value::Text(self.status.clone())),
            ("severity".into(), Value::Text(self.severity.clone())),
            ("checked".into(), Value::Number(self.checked as f64)),
            ("failed".into(), Value::Number(self.failed as f64)),
            ("deduction".into(), Value::Number(self.deduction)),
        ])
    }

    fn parse(value: &Value, row_count: bool) -> Option<Self> {
        let status = value.get("status")?.as_str()?;
        let severity = Severity::parse(value.get("severity")?.as_str()?)?;
        let checked = count(value, "checked")?;
        let failed = count(value, "failed")?;
        let deduction = value.get("deduction")?.as_f64()?;
        // The minimum-row rule counts the shortfall, which can exceed the batch size.
        if !row_count && failed > checked {
            return None;
        }
        match status {
            "pass" if deduction == 0.0 && failed == 0 => {}
            "warn" if deduction > 0.0 && deduction <= severity.weight() / 2.0 => {}
            "fail" if deduction > 0.0 && deduction <= severity.weight() => {}
            _ => return None,
        }
        Some(Self { severity: severity.name().into(), status: status.into(), checked, failed, deduction })
    }
}

/// Append these aggregates only when the caller explicitly requests them.
pub fn tracked_line(outcome: &RunOutcome) -> String {
    let costs: BTreeMap<_, _> = outcome.card.deductions.iter()
        .map(|(id, points)| (id.as_str(), *points))
        .collect();
    let mut fields = outcome.history_entry.fields();
    let results = outcome.results.iter().map(|result| {
        let observation = Observation {
            severity: result.severity.name().into(),
            status: result.status.name().into(),
            checked: result.checked,
            failed: result.failed,
            deduction: costs.get(result.id.as_str()).copied().unwrap_or(0.0),
        };
        (result.id.clone(), observation.to_json())
    }).collect();
    fields.push(("rule_results".into(), Value::Object(results)));
    Value::Object(fields).to_compact()
}

pub(crate) struct Record {
    pub entry: HistoryEntry,
    rules: Option<BTreeMap<String, Observation>>,
}

impl Record {
    pub(crate) fn parse(line: &str) -> Option<Self> {
        let value = json::parse(line).ok()?;
        let entry = HistoryEntry::from_value(&value)?;
        let Some(details) = value.get("rule_results") else {
            return Some(Self { entry, rules: None });
        };
        let mut rules = BTreeMap::new();
        let prefix = format!("{}.", entry.dataset);
        let row_count = format!("{}row_count", prefix);
        let mut failures: BTreeSet<&str> = entry.failed_rules.iter().map(String::as_str).collect();
        if failures.len() != entry.failed_rules.len() {
            return None;
        }
        for (id, data) in details.as_object()? {
            if !id.starts_with(&prefix) || id.len() == prefix.len() {
                return None;
            }
            let obs = Observation::parse(data, id == &row_count)?;
            if obs.status == "fail" && !failures.remove(id.as_str()) {
                return None;
            }
            rules.insert(id.clone(), obs);
        }
        if !failures.is_empty() || rules.get(&row_count)?.checked != entry.rows {
            return None;
        }
        Some(Self { entry, rules: Some(rules) })
    }
}

#[derive(Debug)]
pub struct Run {
    pub run_id: String,
    pub reference_time: String,
    pub score: f64,
    pub verdict: String,
    pub state: &'static str,
    pub result: Option<Observation>,
}

#[derive(Debug)]
pub struct Timeline {
    pub dataset: String,
    pub rule: String,
    pub runs: Vec<Run>,
}

impl Timeline {
    /// Select by exact rule ID, retaining gaps in the requested dataset only.
    pub fn read(text: &str, dataset: &str, rule: &str) -> Result<Self, String> {
        let mut runs = Vec::new();
        for (index, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let Record { entry, rules } = Record::parse(line)
                .ok_or_else(|| format!("invalid entry on line {}", index + 1))?;
            if entry.dataset != dataset {
                continue;
            }
            let (state, result) = match rules {
                None => ("not_recorded", None),
                Some(mut rules) => match rules.remove(rule) {
                    None => ("not_evaluated", None),
                    Some(observation) => ("evaluated", Some(observation)),
                },
            };
            runs.push(Run {
                run_id: entry.run_id,
                reference_time: entry.reference_time,
                score: entry.score,
                verdict: entry.verdict,
                state,
                result,
            });
        }
        if !runs.iter().any(|run| run.result.is_some()) {
            return Err("no recorded result for this dataset and rule. Check the ID and use --track-rules on new runs".into());
        }
        Ok(Self { dataset: dataset.into(), rule: rule.into(), runs })
    }

    pub fn to_json(&self) -> Value {
        let runs = self.runs.iter().map(|run| Value::Object(vec![
            ("run_id".into(), Value::Text(run.run_id.clone())),
            ("reference_time".into(), Value::Text(run.reference_time.clone())),
            ("score".into(), Value::Number(run.score)),
            ("verdict".into(), Value::Text(run.verdict.clone())),
            ("state".into(), Value::Text(run.state.into())),
            ("result".into(), run.result.as_ref().map_or(Value::Null, Observation::to_json)),
        ])).collect();
        Value::Object(vec![
            ("dataset".into(), Value::Text(self.dataset.clone())),
            ("rule".into(), Value::Text(self.rule.clone())),
            ("runs".into(), Value::Array(runs)),
        ])
    }

    pub fn to_text(&self) -> String {
        let mut output = format!("Rule {:?} in {:?} (append order)\n", self.rule, self.dataset);
        for (index, run) in self.runs.iter().enumerate() {
            write!(output, "{}. {:?}  score {:.2}  {}  ", index + 1, run.run_id, run.score, run.verdict).unwrap();
            match &run.result {
                None => writeln!(output, "{}", run.state.replace('_', " ")).unwrap(),
                Some(obs) => writeln!(
                    output, "{} {}  {} checked  {} failed  {:.2} points deducted",
                    obs.severity, obs.status, obs.checked, obs.failed, obs.deduction
                ).unwrap(),
            }
        }
        output
    }
}
