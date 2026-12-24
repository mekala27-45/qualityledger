//! Command line entry point.
//!
//! Commands:
//!   demo                              sample defective orders run
//!   eval                              planted defect evaluation gates
//!   diff OLD NEW [--old-reference name file]... [--new-reference name file]... [--json]
//!   validate <config.json> [--reference name file]...
//!   check <data> <config.json> [--reference name file]... [--out dir] [--history file]
//!   history <file> <dataset>          score trend from a history file
//!   history <file> <dataset> --rule <id> [--json|--html]
//!
//! Exit codes: 0 pass or warn verdict, 1 fail verdict or failed gate,
//! 2 usage error, unreadable input, or refused config.

mod contract_diff;
mod timeline_html;
#[cfg(windows)]
mod windows_file_id;

use qualityledger::config::{parse_config, parse_config_with_references};
use qualityledger::eval;
use qualityledger::history::{trend, HistoryEntry};
use qualityledger::json::Value;
use qualityledger::report::{to_html, to_json, to_markdown, Report};
use qualityledger::rule_history;
use qualityledger::rules::RuleResult;
use qualityledger::table::{load, Format};
use qualityledger::{run_check, trend_for};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("demo") => demo(),
        Some("eval") => run_eval_command(),
        Some("validate") => validate(&args[1..]),
        Some("diff") => contract_diff::command(&args[1..]),
        Some("check") => check(&args[1..]),
        Some("history") => history_command(&args[1..]),
        _ => {
            eprintln!("usage: qualityledger <demo|eval|validate|diff|check|history>");
            eprintln!("  diff OLD NEW [--old-reference name file]... [--new-reference name file]... [--json]");
            eprintln!("  validate <config.json> [--reference name file]...");
            eprintln!("  check <data> <config.json> [--reference name file]... [--out dir] [--history file]");
            eprintln!("  history <file> <dataset> [--rule <id> [--json|--html]]");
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

#[derive(Default)]
struct Options<'a> {
    references: BTreeMap<&'a str, &'a str>,
    history: Option<&'a str>,
    out: Option<&'a str>,
}

fn options(args: &[String], allow_outputs: bool) -> Result<Options<'_>, String> {
    let mut options = Options::default();
    let mut args = args.iter().map(String::as_str);
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .filter(|s| !s.trim().is_empty() && !s.starts_with("--"))
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match flag {
            "--reference" => {
                let name = value()?;
                let path = value()?;
                if options.references.insert(name, path).is_some() {
                    return Err(format!("duplicate reference source {name}"));
                }
            }
            "--out" if allow_outputs => options.out = Some(value()?),
            "--history" if allow_outputs => options.history = Some(value()?),
            _ => return Err(format!("unknown argument {flag}")),
        }
    }
    Ok(options)
}

fn load_config(path: &str, options: &Options<'_>) -> Result<qualityledger::config::Config, ExitCode> {
    let text = read_file(path)?;
    let mut tables = BTreeMap::new();
    for (&name, &file) in &options.references {
        let Some(format) = Format::from_path(file) else {
            eprintln!("reference {name} must end in .csv, .tsv, .jsonl, or .ndjson");
            return Err(ExitCode::from(2));
        };
        let input = read_file(file)?;
        let table = load(name, format, &input).map_err(|_| {
            // Parser diagnostics may contain text from the lookup file.
            eprintln!("reference {name} has malformed records or headers");
            ExitCode::from(2)
        })?;
        tables.insert(name.to_owned(), table);
    }
    parse_config_with_references(&text, &tables).map_err(|problems| {
        eprintln!("config refused, {} problems:", problems.len());
        for problem in &problems {
            eprintln!("  - {}", problem);
        }
        ExitCode::from(2)
    })
}

fn validate(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("usage: qualityledger validate <config.json> [--reference name file]...");
        return ExitCode::from(2);
    };
    let options = match options(&args[1..], false) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    match load_config(path, &options) {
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

fn history_entries(text: &str) -> io::Result<Vec<HistoryEntry>> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(i, line)| {
            HistoryEntry::from_json_line(line).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, format!("invalid entry on line {}", i + 1))
            })
        })
        .collect()
}

fn append_history(
    path: &str,
    entry: &HistoryEntry,
    results: &[RuleResult],
) -> io::Result<Vec<HistoryEntry>> {
    let prior = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut entries = history_entries(&prior)?;
    let mut line = String::new();
    if !prior.is_empty() && !prior.ends_with('\n') {
        line.push('\n');
    }
    let record = rule_history::record_line(entry, results);
    if HistoryEntry::from_json_line(&record).is_none() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid rule results"));
    }
    line.push_str(&record);
    line.push('\n');
    // Never rewrite old runs, even when the write fails partway through.
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())?;
    entries.push(entry.clone());
    Ok(entries)
}

const REPORT_NAMES: [&str; 4] = ["report.md", "report.html", "report.json", "quarantine.json"];

// Follow existing directories and symlinks before comparing paths. The output
// directory and the history file may not exist on the first run.
fn destination(path: &Path) -> io::Result<PathBuf> {
    let mut resolved = PathBuf::new();
    for part in std::path::absolute(path)?.components() {
        match part {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                resolved.push(name);
                match resolved.symlink_metadata() {
                    Ok(_) => resolved = resolved.canonicalize()?,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
            _ => resolved.push(part.as_os_str()),
        }
    }
    Ok(resolved)
}

fn same_file(path: &Path, target: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    if let (Ok(left), Ok(right)) = (path.metadata(), target.metadata()) {
        use std::os::unix::fs::MetadataExt;
        return Ok(left.dev() == right.dev() && left.ino() == right.ino());
    }
    #[cfg(windows)]
    {
        // The history and report names may coincide even on the first run.
        if path.as_os_str().eq_ignore_ascii_case(target.as_os_str()) {
            return Ok(true);
        }
        if let Some(id) = windows_file_id::get(target)? {
            return Ok(Some(id) == windows_file_id::get(path)?);
        }
    }
    Ok(path == target)
}

fn check_paths(data: &str, config: &str, options: &Options<'_>) -> io::Result<()> {
    let mut reserved = vec![destination(Path::new(data))?, destination(Path::new(config))?];
    for path in options.references.values() {
        reserved.push(destination(Path::new(path))?);
    }
    let mut targets = Vec::new();
    if let Some(path) = options.history {
        targets.push(destination(Path::new(path))?);
    }
    if let Some(dir) = options.out {
        let dir = destination(Path::new(dir))?;
        for name in REPORT_NAMES {
            targets.push(destination(&dir.join(name))?);
        }
    }
    for target in targets {
        for path in &reserved {
            if target.starts_with(path) || path.starts_with(&target) || same_file(path, &target)? {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("conflicting input, history or report path: {}", target.display()),
                ));
            }
        }
        reserved.push(target);
    }
    Ok(())
}

fn check(args: &[String]) -> ExitCode {
    if args.len() < 2 {
        eprintln!("usage: qualityledger check <data> <config.json> [--reference name file]... [--out dir] [--history file]");
        return ExitCode::from(2);
    }
    let data_path = &args[0];
    let config_path = &args[1];
    let options = match options(&args[2..], true) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };

    if let Err(e) = check_paths(data_path, config_path, &options) {
        eprintln!("cannot use output paths: {}", e);
        return ExitCode::from(2);
    }

    let config = match load_config(config_path, &options) {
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
    if let Some(path) = options.history {
        match append_history(path, &outcome.history_entry, &outcome.results) {
            Ok(entries) => trend_value = trend_for(&entries, &config),
            Err(e) => {
                eprintln!("cannot append history {}: {}", path, e);
                return ExitCode::from(2);
            }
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
            "history: {} runs, mean {:.2}, latest {:.2}{}",
            trend.runs,
            trend.mean,
            trend.latest,
            if trend.regression { ", regression flagged" } else { "" }
        );
    }

    if let Some(dir) = options.out {
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("cannot create {}: {}", dir, e);
            return ExitCode::from(2);
        }
        let bodies = [
            to_markdown(&report),
            to_html(&report),
            to_json(&report).to_pretty(),
            qualityledger::quarantine::quarantine_json(&outcome.quarantine).to_pretty(),
        ];
        for (name, body) in REPORT_NAMES.into_iter().zip(bodies) {
            let path = Path::new(dir).join(name);
            if let Err(e) = std::fs::write(&path, body) {
                eprintln!("cannot write {}: {}", path.display(), e);
                return ExitCode::from(2);
            }
            println!("wrote {}", path.display());
        }
    }

    match outcome.card.verdict {
        qualityledger::score::Verdict::Fail => ExitCode::from(1),
        _ => ExitCode::SUCCESS,
    }
}

// The engine uses "failed" for several different quantities. In particular,
// null warnings count observed nulls, but a passing rule clears the count.
// Never reconstruct an exact count from a rounded metric.
fn rule_counts(id: &str, run: &Value) -> String {
    let number = |key| run.get(key).and_then(Value::as_f64);
    let (Some(checked), Some(failed)) = (number("checked"), number("failed")) else {
        return "counts unavailable".into();
    };
    match id.rsplit('.').next() {
        Some("not_null") if checked == 0.0 => "0 checked".into(),
        Some("not_null") if failed == 0.0 => format!("{checked} checked · within limit"),
        Some("not_null") => format!("{checked} checked · {failed} missing"),
        Some("row_count") if failed > 0.0 => format!("{checked} present · short by {failed}"),
        Some("row_count") => format!("{checked} present · minimum met"),
        Some("drift" | "categorical_drift") if checked < 10.0 => format!("{checked} checked · too few to compare"),
        Some("drift") => format!("{checked} numeric values compared"),
        Some("categorical_drift") => format!("{checked} category observations compared"),
        _ => format!("{checked} checked · {failed} failed"),
    }
}

fn history_command(args: &[String]) -> ExitCode {
    let rule = match args {
        [_, _] => None,
        [_, _, flag, id] if flag == "--rule" => Some((id, "text")),
        [_, _, flag, id, output] if flag == "--rule" && matches!(output.as_str(), "--json" | "--html") => {
            Some((id, output.as_str()))
        }
        _ => {
            eprintln!("usage: qualityledger history <file> <dataset> [--rule <id> [--json|--html]]");
            return ExitCode::from(2);
        }
    };
    let text = match read_file(&args[0]) {
        Ok(text) => text,
        Err(code) => return code,
    };
    if let Some((id, output)) = rule {
        let report = match rule_history::timeline(&text, &args[1], id) {
            Ok(report) => report,
            Err(e) => {
                eprintln!("cannot read history {}: {}", args[0], e);
                return ExitCode::from(2);
            }
        };
        if output == "--html" {
            print!("{}", timeline_html::render(&report));
        } else if output == "--json" {
            print!("{}", report.to_pretty());
        } else {
            println!("{id} (ledger order)");
            for run in report.get("runs").unwrap().as_array().unwrap() {
                let field = |key| run.get(key).unwrap().cell_text();
                let counts = rule_counts(id, run);
                println!(
                    "{} {} {:14} {} {}",
                    field("run_id"), field("reference_time"), field("status"), counts, field("metrics")
                );
            }
        }
        return ExitCode::SUCCESS;
    }
    let entries = match history_entries(&text) {
        Ok(entries) => entries,
        Err(e) => {
            eprintln!("cannot read history {}: {}", args[0], e);
            return ExitCode::from(2);
        }
    };
    match trend(&entries, &args[1]) {
        Some(trend) => {
            println!(
                "{}: {} runs, latest {:.2}, mean {:.2}, range {:.2} to {:.2}",
                args[1], trend.runs, trend.latest, trend.mean, trend.minimum, trend.maximum
            );
            if let Some(delta) = trend.delta {
                println!("change from previous run {:+.2}", delta);
            }
            if trend.regression {
                println!("regression flagged: drop of 5 points or more");
            }
            println!(
                "scores: {}",
                trend
                    .scores
                    .iter()
                    .map(|s| format!("{:.2}", s))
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
