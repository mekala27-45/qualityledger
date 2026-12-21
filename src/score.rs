//! Severity weighted quality score and verdict.
//!
//! The score starts at 100. A failed rule removes a share of its
//! severity weight that grows with the failure rate: 35 percent of the
//! weight for any failure at all, rising to the full weight as the rate
//! approaches every checked row. A warning removes half of that share.
//! One critical failure therefore cannot hide
//! behind a long list of passing minor checks, and the verdict also
//! refuses a pass while any critical rule fails, whatever the score.

use crate::config::{Config, Severity};
use crate::rules::{RuleResult, Status};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Warn,
    Fail,
}

impl Verdict {
    pub fn name(&self) -> &'static str {
        match self {
            Verdict::Pass => "pass",
            Verdict::Warn => "warn",
            Verdict::Fail => "fail",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ScoreCard {
    pub score: f64,
    pub grade: &'static str,
    pub verdict: Verdict,
    pub passed: usize,
    pub warned: usize,
    pub failed: usize,
    pub critical_failed: usize,
    /// Points removed per rule, in rule order, for report audit.
    pub deductions: Vec<(String, f64)>,
}

pub fn grade_of(score: f64) -> &'static str {
    if score >= 90.0 {
        "A"
    } else if score >= 80.0 {
        "B"
    } else if score >= 70.0 {
        "C"
    } else if score >= 60.0 {
        "D"
    } else {
        "F"
    }
}

fn deduction(result: &RuleResult) -> f64 {
    let rate = result.failure_rate().clamp(0.0, 1.0);
    result.severity.weight() * (0.35 + 0.65 * rate.sqrt())
}

pub fn score(results: &[RuleResult], config: &Config) -> ScoreCard {
    let mut deductions = Vec::new();
    let mut total = 0.0;
    let (mut passed, mut warned, mut failed, mut critical_failed) = (0, 0, 0, 0);
    for result in results {
        let points = match result.status {
            Status::Pass => {
                passed += 1;
                0.0
            }
            Status::Warn => {
                warned += 1;
                deduction(result) / 2.0
            }
            Status::Fail => {
                failed += 1;
                if result.severity == Severity::Critical {
                    critical_failed += 1;
                }
                deduction(result)
            }
        };
        if points > 0.0 {
            deductions.push((result.id.clone(), points));
            total += points;
        }
    }
    let score = (100.0 - total).clamp(0.0, 100.0);
    let verdict = if critical_failed > 0 || score < config.warn_score {
        Verdict::Fail
    } else if score < config.pass_score || warned > 0 || failed > 0 {
        Verdict::Warn
    } else {
        Verdict::Pass
    };
    ScoreCard {
        score,
        grade: grade_of(score),
        verdict,
        passed,
        warned,
        failed,
        critical_failed,
        deductions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_config;
    use crate::rules::run_rules;
    use crate::table::{load, Format};

    #[test]
    fn critical_failure_blocks_pass() {
        let table = load("t", Format::Csv, "id\n1\n").unwrap();
        let config = parse_config(
            r#"{"dataset":"t","min_rows":5,"columns":[{"name":"id","type":"integer"}]}"#,
        )
        .unwrap();
        let card = score(&run_rules(&table, &config), &config);
        assert_eq!(card.verdict, Verdict::Fail);
        assert_eq!(card.critical_failed, 1);
        assert_eq!(card.score, 75.0);
    }

    #[test]
    fn clean_table_scores_full() {
        let table = load("t", Format::Csv, "id\n1\n2\n").unwrap();
        let config =
            parse_config(r#"{"dataset":"t","columns":[{"name":"id","type":"integer","unique":true}]}"#)
                .unwrap();
        let card = score(&run_rules(&table, &config), &config);
        assert_eq!(card.score, 100.0);
        assert_eq!(card.grade, "A");
        assert_eq!(card.verdict, Verdict::Pass);
    }
}
