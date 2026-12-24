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
    // The smallest possible deduction is a minor warning (5 * 0.35 / 2
    // = 0.875). Every f64 from 0.5 through 25 is a multiple of 2^-53.
    // Keep those units until the final conversion so rule order cannot
    // change a threshold decision. The full 100 points fit in 60 bits.
    const UNITS_PER_POINT: u64 = 1 << f64::MANTISSA_DIGITS;
    let mut remaining = 100 * UNITS_PER_POINT;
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
            let units = points * UNITS_PER_POINT as f64;
            debug_assert_eq!(units.fract(), 0.0);
            remaining = remaining.saturating_sub(units as u64);
        }
    }
    let score = remaining as f64 / UNITS_PER_POINT as f64;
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
    fn reordering_checks_preserves_the_verdict_at_the_warn_line() {
        // 4, 9 and 16 missing values out of 36 deduct 6.8, 8.1 and 9.4.
        let csv = "a,b,c\n".to_owned()
            + &"NULL,NULL,NULL\n".repeat(4)
            + &"ok,NULL,NULL\n".repeat(5)
            + &"ok,ok,NULL\n".repeat(7)
            + &"ok,ok,ok\n".repeat(20);
        let table = load("t", Format::Csv, &csv).unwrap();
        let mut config = parse_config(
            r#"{"dataset":"t","columns":[{"name":"a"},{"name":"b"},{"name":"c"}]}"#,
        )
        .unwrap();
        let columns = config.columns.clone();
        let line = 75.7_f64;
        for order in [
            [0_usize, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0],
        ] {
            config.columns = order.iter().map(|&i| columns[i].clone()).collect();
            let results = run_rules(&table, &config);
            for (threshold, verdict) in [
                (f64::from_bits(line.to_bits() - 1), Verdict::Warn),
                (line, Verdict::Warn),
                (f64::from_bits(line.to_bits() + 1), Verdict::Fail),
            ] {
                config.warn_score = threshold;
                let card = score(&results, &config);
                assert_eq!(card.score, line, "{order:?}");
                assert_eq!(card.verdict, verdict, "{order:?}");
                assert_eq!(card.deductions.len(), 3);
                for ((id, _), spec) in card.deductions.iter().zip(&config.columns) {
                    assert_eq!(id, &format!("t.{}.not_null", spec.name));
                }
            }
        }
    }

    #[test]
    fn exhausting_the_score_still_records_every_deduction() {
        let table = load("t", Format::Csv, "id\n1\n").unwrap();
        let config = parse_config(r#"{"min_rows":5,"columns":[{"name":"id"}]}"#).unwrap();
        let failure = run_rules(&table, &config).remove(0);
        let card = score(&vec![failure; 5], &config);
        assert_eq!(card.score, 0.0);
        assert_eq!(card.deductions.len(), 5);
        assert_eq!(card.critical_failed, 5);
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
