use qualityledger::config::parse_config;
use qualityledger::eval;
use qualityledger::history::{parse_history, trend};
use qualityledger::report::{to_html, to_json, to_markdown, Report};
use qualityledger::rules::Status;
use qualityledger::score::Verdict;
use qualityledger::table::{load, Format};
use qualityledger::run_check;

#[test]
fn example_files_run_end_to_end() {
    let config_text = std::fs::read_to_string("examples/rules.json").unwrap();
    let config = parse_config(&config_text).unwrap();
    let csv = std::fs::read_to_string("examples/orders.csv").unwrap();
    let table = load("orders", Format::Csv, &csv).unwrap();
    let outcome = run_check(&table, &config);
    // Five planted defects in the example file.
    assert_eq!(outcome.quarantine.len(), 5);
    assert_eq!(outcome.card.verdict, Verdict::Fail);
    let report = Report {
        table: &table,
        config: &config,
        results: &outcome.results,
        card: &outcome.card,
        quarantine: &outcome.quarantine,
        trend: None,
    };
    assert!(to_markdown(&report).contains("orders.amount.range"));
    assert!(to_html(&report).contains("<table>"));
    let json = to_json(&report);
    assert_eq!(json.get("verdict").unwrap().as_str(), Some("fail"));
}

#[test]
fn jsonl_and_tsv_inputs_check_the_same() {
    let config = parse_config(&eval::sample_config_text()).unwrap();
    let jsonl = std::fs::read_to_string("examples/orders.jsonl").unwrap();
    let table = load("orders", Format::JsonLines, &jsonl).unwrap();
    assert_eq!(table.rows.len(), 8);
    let outcome = run_check(&table, &config);
    // Below the 100 row minimum, so the row count rule fails critically.
    let row_count = outcome.results.iter().find(|r| r.kind == "row_count").unwrap();
    assert_eq!(row_count.status, Status::Fail);

    let tsv = "id\tamount\n1\t10\n2\t-3\n";
    let table = load("t", Format::Tsv, tsv).unwrap();
    let config = parse_config(
        r#"{"dataset":"t","columns":[{"name":"amount","type":"number","min":0}]}"#,
    )
    .unwrap();
    let outcome = run_check(&table, &config);
    assert_eq!(outcome.quarantine.len(), 1);
    assert_eq!(outcome.quarantine[0].row, 2);
}

#[test]
fn history_accumulates_and_trends() {
    let config = parse_config(&eval::sample_config_text()).unwrap();
    let clean = run_check(&eval::clean_table(), &config);
    let defective = run_check(&eval::defective_table().table, &config);
    let text = format!(
        "{}\n{}\n",
        clean.history_entry.to_json_line(),
        defective.history_entry.to_json_line()
    );
    let entries = parse_history(&text);
    let trend = trend(&entries, "orders").unwrap();
    assert_eq!(trend.runs, 2);
    assert!((trend.latest - defective.card.score).abs() < 0.01);
    assert!(trend.delta.unwrap() < 0.0);
    assert!(trend.regression);
}

#[test]
fn warn_band_between_pass_and_fail() {
    // One minor failure on half the rows: small deduction, warn verdict.
    let table = load("t", Format::Csv, "status\npaid\nmystery\n").unwrap();
    let config = parse_config(
        r#"{"dataset":"t","columns":[{"name":"status","allowed_values":["paid"],"severity":"minor"}]}"#,
    )
    .unwrap();
    let outcome = run_check(&table, &config);
    assert!(outcome.card.score > 95.0 && outcome.card.score < 96.0);
    assert_eq!(outcome.card.verdict, Verdict::Warn);
}

#[test]
fn drift_exports_distinguish_tiny_spreads_from_zero() {
    let config = parse_config(
        r#"{"columns":[{"name":"amount","type":"number","drift":{
            "baseline":[1e308,1e308,1e308,1e308,1e308,1e308,1e308,1e308,1e308,1e308]
        }}]}"#,
    )
    .unwrap();
    let csv = format!("amount\n{}", "1e-200\n-1e-200\n".repeat(5));
    let table = load("sample", Format::Csv, &csv).unwrap();
    let outcome = run_check(&table, &config);
    let report = Report {
        table: &table,
        config: &config,
        results: &outcome.results,
        card: &outcome.card,
        quarantine: &outcome.quarantine,
        trend: None,
    };
    let markdown = to_markdown(&report);
    assert!(markdown.contains("baseline_mean 1e308"));
    assert!(markdown.contains("current_std 1e-200"));
    assert!(markdown.contains("current_mean 0.0000"));

    let json = to_json(&report);
    for text in [json.to_compact(), json.to_pretty()] {
        let parsed = qualityledger::json::parse(&text).unwrap();
        let rules = parsed.get("rules").unwrap().as_array().unwrap();
        let drift = rules
            .iter()
            .find(|rule| rule.get("kind").and_then(|kind| kind.as_str()) == Some("drift"))
            .unwrap();
        let metrics = drift.get("metrics").unwrap();
        assert_eq!(metrics.get("baseline_mean").unwrap().as_f64(), Some(1e308));
        assert_eq!(metrics.get("baseline_std").unwrap().as_f64(), Some(0.0));
        assert_eq!(metrics.get("current_mean").unwrap().as_f64(), Some(0.0));
        assert_eq!(metrics.get("current_std").unwrap().as_f64(), Some(1e-200));
    }
}
