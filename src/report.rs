//! Report export in Markdown, HTML, and JSON.
//!
//! All three formats carry the same facts: score card, every rule with
//! counts and message, deductions, quarantine summary, and history
//! trend when present. HTML output escapes every interpolated value and
//! ships no scripts, so a report file is safe to open from disk.

use crate::config::Config;
use crate::history::Trend;
use crate::json::{html_escape, Value};
use crate::quarantine::{quarantine_json, QuarantineEntry};
use crate::rules::RuleResult;
use crate::score::ScoreCard;
use crate::table::Table;

pub struct Report<'a> {
    pub table: &'a Table,
    pub config: &'a Config,
    pub results: &'a [RuleResult],
    pub card: &'a ScoreCard,
    pub quarantine: &'a [QuarantineEntry],
    pub trend: Option<&'a Trend>,
}

fn headline(report: &Report) -> String {
    format!(
        "{} quality report: score {:.1} ({}) verdict {}",
        report.config.dataset,
        report.card.score,
        report.card.grade,
        report.card.verdict.name()
    )
}

pub fn to_markdown(report: &Report) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}\n\n", headline(report)));
    out.push_str(&format!(
        "- Rows checked: {} across {} columns ({})\n",
        report.table.rows.len(),
        report.table.columns.len(),
        report.table.format.name()
    ));
    out.push_str(&format!(
        "- Rules: {} passed, {} warnings, {} failed ({} critical)\n",
        report.card.passed, report.card.warned, report.card.failed, report.card.critical_failed
    ));
    out.push_str(&format!(
        "- Quarantined rows: {} (redacted, fingerprints only)\n",
        report.quarantine.len()
    ));
    if let Some(reference) = &report.config.reference_time_text {
        out.push_str(&format!("- Reference time: {}\n", reference));
    }
    if let Some(trend) = report.trend {
        out.push_str(&format!(
            "- History: {} runs, mean {:.2}, range {:.2} to {:.2}",
            trend.runs, trend.mean, trend.minimum, trend.maximum
        ));
        if let Some(delta) = trend.delta {
            out.push_str(&format!(", change from previous run {:+.2}", delta));
        }
        if trend.regression {
            out.push_str(", regression flagged");
        }
        out.push('\n');
    }
    out.push_str("\n## Rules\n\n");
    out.push_str("| Rule | Severity | Status | Checked | Failed | Detail |\n");
    out.push_str("| --- | --- | --- | ---: | ---: | --- |\n");
    for result in report.results {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            result.id,
            result.severity.name(),
            result.status.name(),
            result.checked,
            result.failed,
            result.message.replace('|', "\\|")
        ));
        if !result.metrics.is_empty() {
            let metrics: Vec<String> = result
                .metrics
                .iter()
                .map(|(name, value)| {
                    if *value != 0.0 && (value.abs() < 1e-4 || value.abs() >= 1e15) {
                        format!("{name} {value:e}")
                    } else {
                        format!("{name} {value:.4}")
                    }
                })
                .collect();
            out.push_str(&format!("| | | | | | {} |\n", metrics.join(", ")));
        }
    }
    if !report.card.deductions.is_empty() {
        out.push_str("\n## Score deductions\n\n");
        for (rule, points) in &report.card.deductions {
            out.push_str(&format!("- {}: -{:.1}\n", rule, points));
        }
    }
    if !report.quarantine.is_empty() {
        out.push_str("\n## Quarantine (first 20 rows)\n\n");
        out.push_str("| Row | Rules | Cells |\n| ---: | --- | --- |\n");
        for entry in report.quarantine.iter().take(20) {
            let cells: Vec<String> = entry
                .cells
                .iter()
                .map(|cell| format!("{} {} {}", cell.column, cell.masked, cell.fingerprint))
                .collect();
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                entry.row,
                entry.rules.join(", "),
                cells.join("; ")
            ));
        }
    }
    out
}

pub fn to_html(report: &Report) -> String {
    let mut out = String::new();
    out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str(&format!(
        "<title>{}</title>\n",
        html_escape(&headline(report))
    ));
    out.push_str(
        "<style>body{font-family:system-ui,sans-serif;margin:2rem;color:#1c2430}\
         table{border-collapse:collapse;margin:1rem 0}th,td{border:1px solid #c9d2dd;\
         padding:.4rem .6rem;text-align:left}.fail{color:#b3261e}.warn{color:#9a6a00}\
         .pass{color:#137333}</style>\n</head>\n<body>\n",
    );
    out.push_str(&format!("<h1>{}</h1>\n", html_escape(&headline(report))));
    out.push_str(&format!(
        "<p>{} rows, {} columns. {} passed, {} warnings, {} failed. {} quarantined rows.</p>\n",
        report.table.rows.len(),
        report.table.columns.len(),
        report.card.passed,
        report.card.warned,
        report.card.failed,
        report.quarantine.len()
    ));
    if let Some(trend) = report.trend {
        out.push_str(&format!(
            "<p>History: {} runs, mean {:.2}, latest {:.2}",
            trend.runs, trend.mean, trend.latest
        ));
        if let Some(delta) = trend.delta {
            out.push_str(&format!(", change from previous run {:+.2}", delta));
        }
        if trend.regression {
            out.push_str(", regression flagged");
        }
        out.push_str(".</p>\n");
    }
    out.push_str("<table>\n<tr><th>Rule</th><th>Severity</th><th>Status</th><th>Checked</th><th>Failed</th><th>Detail</th></tr>\n");
    for result in report.results {
        out.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td class=\"{}\">{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
            html_escape(&result.id),
            result.severity.name(),
            result.status.name(),
            result.status.name(),
            result.checked,
            result.failed,
            html_escape(&result.message)
        ));
    }
    out.push_str("</table>\n");
    if !report.card.deductions.is_empty() {
        out.push_str("<h2>Score deductions</h2>\n<ul>\n");
        for (rule, points) in &report.card.deductions {
            out.push_str(&format!("<li>{}: -{:.1}</li>\n", html_escape(rule), points));
        }
        out.push_str("</ul>\n");
    }
    if !report.quarantine.is_empty() {
        out.push_str("<h2>Quarantine (first 20 rows)</h2>\n<table>\n<tr><th>Row</th><th>Rules</th><th>Cells</th></tr>\n");
        for entry in report.quarantine.iter().take(20) {
            let cells: Vec<String> = entry
                .cells
                .iter()
                .map(|cell| {
                    format!(
                        "{} {} {}",
                        html_escape(&cell.column),
                        html_escape(&cell.masked),
                        cell.fingerprint
                    )
                })
                .collect();
            out.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>\n",
                entry.row,
                html_escape(&entry.rules.join(", ")),
                cells.join("; ")
            ));
        }
        out.push_str("</table>\n");
    }
    out.push_str("</body>\n</html>\n");
    out
}

pub fn to_json(report: &Report) -> Value {
    let rules = Value::Array(
        report
            .results
            .iter()
            .map(|result| {
                Value::Object(vec![
                    ("id".to_string(), Value::Text(result.id.clone())),
                    (
                        "column".to_string(),
                        result
                            .column
                            .clone()
                            .map(Value::Text)
                            .unwrap_or(Value::Null),
                    ),
                    ("kind".to_string(), Value::Text(result.kind.to_string())),
                    ("severity".to_string(), Value::Text(result.severity.name().to_string())),
                    ("status".to_string(), Value::Text(result.status.name().to_string())),
                    ("checked".to_string(), Value::Number(result.checked as f64)),
                    ("failed".to_string(), Value::Number(result.failed as f64)),
                    ("failure_rate".to_string(), Value::Number(result.failure_rate())),
                    ("message".to_string(), Value::Text(result.message.clone())),
                    (
                        "failing_rows".to_string(),
                        Value::Array(
                            result
                                .failing_rows
                                .iter()
                                .map(|row| Value::Number(*row as f64))
                                .collect(),
                        ),
                    ),
                    (
                        "metrics".to_string(),
                        Value::Object(
                            result
                                .metrics
                                .iter()
                                .map(|(name, value)| (name.clone(), Value::Number(*value)))
                                .collect(),
                        ),
                    ),
                ])
            })
            .collect(),
    );
    let trend = match report.trend {
        Some(trend) => Value::Object(vec![
            ("runs".to_string(), Value::Number(trend.runs as f64)),
            ("latest".to_string(), Value::Number(trend.latest)),
            (
                "delta".to_string(),
                trend.delta.map(Value::Number).unwrap_or(Value::Null),
            ),
            ("mean".to_string(), Value::Number(trend.mean)),
            ("minimum".to_string(), Value::Number(trend.minimum)),
            ("maximum".to_string(), Value::Number(trend.maximum)),
            ("regression".to_string(), Value::Bool(trend.regression)),
            (
                "scores".to_string(),
                Value::Array(trend.scores.iter().map(|s| Value::Number(*s)).collect()),
            ),
        ]),
        None => Value::Null,
    };
    Value::Object(vec![
        ("dataset".to_string(), Value::Text(report.config.dataset.clone())),
        ("format".to_string(), Value::Text(report.table.format.name().to_string())),
        ("rows".to_string(), Value::Number(report.table.rows.len() as f64)),
        (
            "columns".to_string(),
            Value::Array(
                report
                    .table
                    .columns
                    .iter()
                    .map(|c| Value::Text(c.clone()))
                    .collect(),
            ),
        ),
        (
            "reference_time".to_string(),
            report
                .config
                .reference_time_text
                .clone()
                .map(Value::Text)
                .unwrap_or(Value::Null),
        ),
        ("score".to_string(), Value::Number(report.card.score)),
        ("grade".to_string(), Value::Text(report.card.grade.to_string())),
        ("verdict".to_string(), Value::Text(report.card.verdict.name().to_string())),
        ("passed".to_string(), Value::Number(report.card.passed as f64)),
        ("warned".to_string(), Value::Number(report.card.warned as f64)),
        ("failed".to_string(), Value::Number(report.card.failed as f64)),
        (
            "critical_failed".to_string(),
            Value::Number(report.card.critical_failed as f64),
        ),
        (
            "deductions".to_string(),
            Value::Array(
                report
                    .card
                    .deductions
                    .iter()
                    .map(|(rule, points)| {
                        Value::Object(vec![
                            ("rule".to_string(), Value::Text(rule.clone())),
                            ("points".to_string(), Value::Number(*points)),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("rules".to_string(), rules),
        ("quarantine".to_string(), quarantine_json(report.quarantine)),
        ("trend".to_string(), trend),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_config;
    use crate::quarantine::build_quarantine;
    use crate::rules::run_rules;
    use crate::score::score;
    use crate::table::{load, Format};

    #[test]
    fn finite_drift_samples_produce_parseable_json() {
        let csv = format!("x\n{}", "1e308\n".repeat(10));
        let table = load("t", Format::Csv, &csv).unwrap();
        let config = parse_config(
            r#"{"dataset":"t","columns":[{"name":"x","type":"number","drift":{
                "baseline":[1e200,-1e200,1e200,-1e200,1e200,-1e200,1e200,-1e200,1e200,-1e200]
            }}]}"#,
        )
        .unwrap();
        let results = run_rules(&table, &config);
        let drift = results.iter().find(|r| r.kind == "drift").unwrap();
        assert!(drift.metrics.contains(&("baseline_std".to_string(), 1e200)));
        assert!(drift.metrics.contains(&("current_mean".to_string(), 1e308)));
        assert!(drift.metrics.contains(&("current_std".to_string(), 0.0)));

        let report = Report {
            table: &table,
            config: &config,
            results: &results,
            card: &score(&results, &config),
            quarantine: &build_quarantine(&table, &results),
            trend: None,
        };
        let json = to_json(&report);
        crate::json::parse(&json.to_pretty()).unwrap();
        crate::json::parse(&json.to_compact()).unwrap();
    }

    #[test]
    fn html_escapes_and_json_round_trips() {
        let table = load("t", Format::Csv, "id,note\n1,<script>alert(1)</script>\n").unwrap();
        let config = parse_config(
            r#"{"dataset":"t<script>","columns":[{"name":"id","type":"integer"}]}"#,
        )
        .unwrap();
        let results = run_rules(&table, &config);
        let card = score(&results, &config);
        let quarantine = build_quarantine(&table, &results);
        let report = Report {
            table: &table,
            config: &config,
            results: &results,
            card: &card,
            quarantine: &quarantine,
            trend: None,
        };
        let html = to_html(&report);
        assert!(!html.contains("<script>alert"));
        assert!(html.contains("&lt;script&gt;"));
        let json = to_json(&report);
        assert_eq!(crate::json::parse(&json.to_pretty()).unwrap(), json);
        assert!(to_markdown(&report).contains("quality report"));
    }
}
