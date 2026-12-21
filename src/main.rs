//! Command line entry point.
//!
//! Commands:
//!   demo                              sample defective orders run
//!   eval                              planted defect evaluation gates
//!   validate <config.json>            check a contract on its own
//!   check <data> <config.json> [--out dir] [--history file]
//!   history <file> <dataset>          score trend from a history file
//!
//! Exit codes: 0 pass or warn verdict, 1 fail verdict or failed gate,
//! 2 usage error, unreadable input, or refused config.

use qualityledger::config::parse_config;
use qualityledger::eval;
use qualityledger::history::{parse_history, trend};
use qualityledger::report::{to_html, to_json, to_markdown, Report};
use qualityledger::table::{load, Format};
use qualityledger::{run_check, trend_for};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("demo") => demo(),
        Some("eval") => run_eval_command(),
        Some("validate") => validate(&args[1..]),
        Some("check") => check(&args[1..]),
        Some("history") => history_command(&args[1..]),
        _ => {
            eprintln!("usage: qualityledger <demo|eval|validate|check|history>");
            eprintln!("  check <data.csv|data.tsv|data.jsonl> <config.json> [--out dir] [--history file]");
            ExitCode::from(2)
        }
    }
}

fn demo() -> ExitCode {
    let config = parse_config(&eval::sample_config_text()).expect("sample config");
    let planted = eval::defective_table();
    let outcome = run_check(&planted.table, &config);
    println!(
        "orders sample: {} rows, score {:.1} ({}), verdict {}",
        planted.table.rows.len(),
        outcome.card.score,
        outcome.card.grade,
        outcome.card.verdict.name()
    );
    for result in &outcome.results {
        println!(
            "  {:28} {:8} {:4} checked {:3} failed {:3}  {}",
            result.id,
            result.severity.name(),
            result.status.name(),
            result.checked,
            result.failed,
            result.message
        );
    }
    println!(
        "quarantined rows: {} (fingerprints and masked previews only)",
        outcome.quarantine.len()
    );
    if let Some(first) = outcome.quarantine.first() {
        println!(
            "first quarantined row {} caught by {}",
            first.row,
            first.rules.join(", ")
        );
    }
    let clean = run_check(&eval::clean_table(), &config);
    println!(
        "clean sample: score {:.1} ({}), verdict {}",
        clean.card.score,
        clean.card.grade,
        clean.card.verdict.name()
    );
    ExitCode::SUCCESS
}

fn run_eval_command() -> ExitCode {
    let report = eval::run_eval();
    for line in &report.lines {
        println!("{}", line);
    }
    println!(
        "defect precision {:.3}, recall {:.3}",
        report.defect_precision, report.defect_recall
    );
    if report.passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn read_file(path: &str) -> Result<String, ExitCode> {
    std::fs::read_to_string(path).map_err(|e| {
        eprintln!("cannot read {}: {}", path, e);
        ExitCode::from(2)
    })
}

fn load_config(path: &str) -> Result<qualityledger::config::Config, ExitCode> {
    let text = read_file(path)?;
    parse_config(&text).map_err(|problems| {
        eprintln!("config refused, {} problems:", problems.len());
        for problem in &problems {
            eprintln!("  - {}", problem);
        }
        ExitCode::from(2)
    })
}

fn validate(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("usage: qualityledger validate <config.json>");
        return ExitCode::from(2);
    };
    match load_config(path) {
        Ok(config) => {
            println!(
                "config ok: dataset {}, {} columns, pass at {:.0}, warn at {:.0}",
                config.dataset,
                config.columns.len(),
                config.pass_score,
                config.warn_score
            );
            ExitCode::SUCCESS
        }
        Err(code) => code,
    }
}

fn check(args: &[String]) -> ExitCode {
    if args.len() < 2 {
        eprintln!("usage: qualityledger check <data> <config.json> [--out dir] [--history file]");
        return ExitCode::from(2);
    }
    let data_path = &args[0];
    let config_path = &args[1];
    let mut out_dir: Option<String> = None;
    let mut history_path: Option<String> = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--out" if i + 1 < args.len() => {
                out_dir = Some(args[i + 1].clone());
                i += 2;
            }
            "--history" if i + 1 < args.len() => {
                history_path = Some(args[i + 1].clone());
                i += 2;
            }
            other => {
                eprintln!("unknown argument {}", other);
                return ExitCode::from(2);
            }
        }
    }

    let config = match load_config(config_path) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let Some(format) = Format::from_path(data_path) else {
        eprintln!("data file must end in .csv, .tsv, .jsonl, or .ndjson");
        return ExitCode::from(2);
    };
    let text = match read_file(data_path) {
        Ok(text) => text,
        Err(code) => return code,
    };
    let table = match load(&config.dataset, format, &text) {
        Ok(table) => table,
        Err(e) => {
            eprintln!("data refused: {}", e);
            return ExitCode::from(2);
        }
    };

    let outcome = run_check(&table, &config);

    // History: read prior entries, append this run, trend over all.
    let mut trend_value = None;
    if let Some(path) = &history_path {
        let prior = std::fs::read_to_string(path).unwrap_or_default();
        let mut entries = parse_history(&prior);
        entries.push(outcome.history_entry.clone());
        trend_value = trend_for(&entries, &config);
        let mut body = prior;
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&outcome.history_entry.to_json_line());
        body.push('\n');
        if let Err(e) = std::fs::write(path, body) {
            eprintln!("cannot write history {}: {}", path, e);
            return ExitCode::from(2);
        }
    }

    let report = Report {
        table: &table,
        config: &config,
        results: &outcome.results,
        card: &outcome.card,
        quarantine: &outcome.quarantine,
        trend: trend_value.as_ref(),
    };
    println!(
        "{}: {} rows, score {:.1} ({}), verdict {}, {} quarantined rows",
        config.dataset,
        table.rows.len(),
        outcome.card.score,
        outcome.card.grade,
        outcome.card.verdict.name(),
        outcome.quarantine.len()
    );
    for result in &outcome.results {
        if result.status != qualityledger::rules::Status::Pass {
            println!(
                "  {} {}: {}",
                result.status.name(),
                result.id,
                result.message
            );
        }
    }
    if let Some(trend) = &trend_value {
        println!(
            "history: {} runs, mean {:.1}, latest {:.1}{}",
            trend.runs,
            trend.mean,
            trend.latest,
            if trend.regression { ", regression flagged" } else { "" }
        );
    }

    if let Some(dir) = &out_dir {
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("cannot create {}: {}", dir, e);
            return ExitCode::from(2);
        }
        let files = [
            ("report.md", to_markdown(&report)),
            ("report.html", to_html(&report)),
            ("report.json", to_json(&report).to_pretty()),
            (
                "quarantine.json",
                qualityledger::quarantine::quarantine_json(&outcome.quarantine).to_pretty(),
            ),
        ];
        for (name, body) in files {
            let path = format!("{}/{}", dir.trim_end_matches('/'), name);
            if let Err(e) = std::fs::write(&path, body) {
                eprintln!("cannot write {}: {}", path, e);
                return ExitCode::from(2);
            }
            println!("wrote {}", path);
        }
    }

    match outcome.card.verdict {
        qualityledger::score::Verdict::Fail => ExitCode::from(1),
        _ => ExitCode::SUCCESS,
    }
}

fn history_command(args: &[String]) -> ExitCode {
    if args.len() < 2 {
        eprintln!("usage: qualityledger history <file> <dataset>");
        return ExitCode::from(2);
    }
    let text = match read_file(&args[0]) {
        Ok(text) => text,
        Err(code) => return code,
    };
    let entries = parse_history(&text);
    match trend(&entries, &args[1]) {
        Some(trend) => {
            println!(
                "{}: {} runs, latest {:.1}, mean {:.1}, range {:.1} to {:.1}",
                args[1], trend.runs, trend.latest, trend.mean, trend.minimum, trend.maximum
            );
            if let Some(delta) = trend.delta {
                println!("change from previous run {:+.1}", delta);
            }
            if trend.regression {
                println!("regression flagged: drop of 5 points or more");
            }
            println!(
                "scores: {}",
                trend
                    .scores
                    .iter()
                    .map(|s| format!("{:.1}", s))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            ExitCode::SUCCESS
        }
        None => {
            eprintln!("no history entries for {}", args[1]);
            ExitCode::from(2)
        }
    }
}
