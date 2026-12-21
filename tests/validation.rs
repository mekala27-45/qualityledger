use qualityledger::config::parse_config;
use qualityledger::history::parse_history;
use qualityledger::run_check;
use qualityledger::score::Verdict;
use qualityledger::table::{load, Format};
use std::fs;
use std::process::Command;

#[test]
fn malformed_contract_cannot_reduce_the_checks_to_row_count() {
    for input in [
        r#"{"columns":[null]}"#,
        r#"{"columns":[{"name":"id"},1]}"#,
        r#"{"columns":[{"name":"id","name":"amount"}]}"#,
        r#"{"columns":[{"name":"id","references":{"values":["A"],"valuess":["B"]}}]}"#,
        r#"{"dataset":false,"columns":[{"name":"id"}]}"#,
        r#"{"columns":[{"name":"id","type":"number","max":1e999}]}"#,
    ] {
        assert!(parse_config(input).is_err(), "accepted {input}");
    }
}

#[test]
fn invalid_drift_fields_are_reported_together() {
    let issues = parse_config(
        r#"{"columns":[{"name":"amount","type":"number","drift":{
            "baseline":[1,2,3,4,5,6,7,8,9,10],
            "psi_fial":0.4, "ks_warn":"0.1", "ks_fail":null
        }}]}"#,
    )
    .unwrap_err();
    for key in ["psi_fial", "ks_warn", "ks_fail"] {
        assert!(issues.iter().any(|message| message.contains(key)), "{issues:?}");
    }
}

#[test]
fn an_offset_after_fractional_seconds_cannot_make_a_stale_batch_look_fresh() {
    let contract = r#"{
        "reference_time":"2026-01-02T12:00:00.000Z",
        "columns":[{"name":"seen_at","type":"timestamp","max_age_hours":24}]
    }"#;
    let config = parse_config(contract).unwrap();
    let table = load(
        "t",
        Format::Csv,
        "seen_at\n2026-01-01T11:00:00.125Z\n2026-01-01T13:00:00.500+05:30\n",
    )
    .unwrap();
    let outcome = run_check(&table, &config);
    let freshness = outcome.results.iter().find(|r| r.kind == "freshness").unwrap();
    assert_eq!(freshness.status, qualityledger::rules::Status::Fail);
    assert!(freshness.metrics.contains(&("newest_age_hours".to_string(), 25.0)));
    assert_eq!(outcome.quarantine.len(), 1);
    assert_eq!(outcome.quarantine[0].row, 2);
    assert_eq!(outcome.quarantine[0].rules, ["dataset.seen_at.type"]);

    let bad_reference = contract.replace(".000Z", ".000-04:00");
    assert!(parse_config(&bad_reference).is_err());
}

#[test]
fn blank_lines_are_distinct_from_quoted_nulls() {
    let config = parse_config(r#"{"columns":[{"name":"id","severity":"critical"}]}"#).unwrap();
    for format in [Format::Csv, Format::Tsv] {
        let table = load("t", format, "id\r\n1\r\n\r\n\"\"\r\n2\r\n\"\"").unwrap();
        assert_eq!(table.rows.len(), 4);
        let outcome = run_check(&table, &config);
        assert_eq!(outcome.card.verdict, Verdict::Fail);
        let rows: Vec<_> = outcome.quarantine.iter().map(|entry| entry.row).collect();
        assert_eq!(rows, vec![2, 4]);
    }
}

#[test]
fn json_numbers_reach_range_checks_before_display_rounding() {
    let config = parse_config(
        r#"{"columns":[{"name":"amount","type":"number","min":0,"severity":"critical"}]}"#,
    )
    .unwrap();
    let table = load("t", Format::JsonLines, "{\"amount\":-1e-7}\n{\"amount\":1e-7}").unwrap();
    let outcome = run_check(&table, &config);
    assert_eq!(outcome.card.verdict, Verdict::Fail);
    assert_eq!(outcome.quarantine.len(), 1);
    assert_eq!(outcome.quarantine[0].row, 1);
    assert_eq!(outcome.quarantine[0].rules, ["dataset.amount.range"]);
}

#[test]
fn cli_keeps_old_history_bytes_and_refuses_unreadable_entries() {
    let dir = std::env::temp_dir().join(format!("qualityledger-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("history.jsonl");
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_qualityledger"))
            .args(["check", "examples/orders.csv", "examples/rules.json", "--history"])
            .arg(&path)
            .output()
            .unwrap()
            .status
            .code()
    };
    // The example contains planted defects, so a completed check exits 1.
    assert_eq!(run(), Some(1));
    let first = fs::read_to_string(&path).unwrap();
    fs::write(&path, first.trim_end()).unwrap();
    assert_eq!(run(), Some(1));
    let two = fs::read_to_string(&path).unwrap();
    assert!(two.starts_with(&first));
    assert_eq!(parse_history(&two).len(), 2);

    for bad in [b"\xff\n".as_slice(), b"{}\n".as_slice()] {
        let mut bytes = two.as_bytes().to_vec();
        bytes.extend_from_slice(bad);
        fs::write(&path, &bytes).unwrap();
        assert_eq!(run(), Some(2));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    fs::remove_file(&path).unwrap();
    fs::remove_dir(&dir).unwrap();
}

#[test]
fn conflicting_outputs_are_refused_before_creating_or_appending_files() {
    let dir = std::env::temp_dir().join(format!("qualityledger-paths-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let run = |history: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_qualityledger"))
            .args(["check", "examples/orders.csv", "examples/rules.json", "--out"])
            .arg(&dir)
            .arg("--history")
            .arg(history)
            .output()
            .unwrap()
    };
    for name in ["report.md", "report.html", "report.json", "quarantine.json"] {
        let result = run(&dir.join(".").join(name));
        assert_eq!(result.status.code(), Some(2));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    let prior = dir.join("report.json");
    let line = qualityledger::history::HistoryEntry::new("orders", "", 1, 100.0, "pass", vec![], 0)
        .to_json_line();
    fs::write(&prior, &line).unwrap();
    assert_eq!(run(&prior).status.code(), Some(2));
    assert_eq!(fs::read_to_string(&prior).unwrap(), line);
    #[cfg(unix)]
    {
        let alias = dir.join("alias.jsonl");
        std::os::unix::fs::symlink(&prior, &alias).unwrap();
        assert_eq!(run(&alias).status.code(), Some(2));
        fs::remove_file(&alias).unwrap();
        fs::hard_link(&prior, &alias).unwrap();
        assert_eq!(run(&alias).status.code(), Some(2));
        fs::remove_file(&alias).unwrap();
        assert_eq!(fs::read_to_string(&prior).unwrap(), line);
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    fs::remove_file(&prior).unwrap();
    let separate = dir.join("history.jsonl");
    assert_eq!(run(&separate).status.code(), Some(1));
    assert_eq!(parse_history(&fs::read_to_string(&separate).unwrap()).len(), 1);
    for name in ["report.md", "report.html", "report.json", "quarantine.json", "history.jsonl"] {
        fs::remove_file(dir.join(name)).unwrap();
    }
    fs::remove_dir(&dir).unwrap();
}
