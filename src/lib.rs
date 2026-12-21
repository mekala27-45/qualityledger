//! qualityledger: a data quality checker with a severity weighted
//! score, redacted quarantine, and score history.
//!
//! A JSON contract declares the checks for each column. The engine
//! derives stable rule identifiers from the contract, runs schema, type,
//! null, uniqueness, range, pattern, allowed value, referential,
//! freshness, and distribution drift checks, and reports every result
//! with its denominator. Failing rows are quarantined as hash
//! fingerprints and masked previews, never raw values.

pub mod config;
pub mod datetime;
pub mod eval;
pub mod hash;
pub mod history;
pub mod json;
pub mod pattern;
pub mod quarantine;
pub mod report;
pub mod rule_history;
pub mod rules;
pub mod score;
pub mod stats;
pub mod table;
pub mod timeline_html;

use config::Config;
use history::{HistoryEntry, Trend};
use quarantine::QuarantineEntry;
use rules::RuleResult;
use score::ScoreCard;
use table::Table;

/// Everything one check run produces.
pub struct RunOutcome {
    pub results: Vec<RuleResult>,
    pub card: ScoreCard,
    pub quarantine: Vec<QuarantineEntry>,
    pub history_entry: HistoryEntry,
}

pub fn run_check(table: &Table, config: &Config) -> RunOutcome {
    let results = rules::run_rules(table, config);
    let card = score::score(&results, config);
    let quarantine = quarantine::build_quarantine(table, &results);
    let failed_rules: Vec<String> = results
        .iter()
        .filter(|r| r.status == rules::Status::Fail)
        .map(|r| r.id.clone())
        .collect();
    let history_entry = HistoryEntry::new(
        &config.dataset,
        config.reference_time_text.as_deref().unwrap_or(""),
        table.rows.len(),
        card.score,
        card.verdict.name(),
        failed_rules,
        quarantine.len(),
    );
    RunOutcome { results, card, quarantine, history_entry }
}

pub fn trend_for(entries: &[HistoryEntry], config: &Config) -> Option<Trend> {
    history::trend(entries, &config.dataset)
}
