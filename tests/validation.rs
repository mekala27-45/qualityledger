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
        "seen_at\n2026-01-01T11:00:00.125Z\n2026-01-01T13:00:00.500+0530\n",
    )
    .unwrap();
    let outcome = run_check(&table, &config);
    let freshness = outcome.results.iter().find(|r| r.kind == "freshness").unwrap();
    assert_eq!(freshness.status, qualityledger::rules::Status::Fail);
    assert!(freshness.metrics.contains(&("newest_age_hours".to_string(), 25.0)));
    assert_eq!(outcome.quarantine.len(), 1);
    assert_eq!(outcome.quarantine[0].row, 2);
    assert_eq!(outcome.quarantine[0].rules, ["dataset.seen_at.type"]);

    let bad_reference = contract.replace(".000Z", ".000-0400");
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
fn malformed_quotes_are_refused_at_the_physical_line() {
    for format in [Format::Csv, Format::Tsv] {
        for (input, line, reason) in [
            ("amount\n\"1\"2\n", 2, "after closing quote"),
            ("am\"ount\n12", 1, "quote in unquoted field"),
            ("amount\n\"private\" \n", 2, "after closing quote"),
            ("amount\r\n\"a\r\nb\"\r\npri\"vate", 4, "quote in unquoted field"),
            ("amount\r\"a\nb\"private", 3, "after closing quote"),
            ("amount\n\n\"private\nmore", 3, "unterminated quoted field"),
        ] {
            let err = load("t", format.clone(), input).unwrap_err();
            assert!(err.starts_with(&format!("line {}:", line)), "{err}");
            assert!(err.contains(reason), "{err}");
            assert!(!err.contains("private"));
        }
    }
    let err = load("t", Format::Csv, "a,b\r\n1,\"x\ny\"\r\n2").unwrap_err();
    assert!(err.starts_with("line 4 has 1 fields"), "{err}");
}

#[test]
fn record_endings_separate_numbers_and_survive_inside_quoted_fields() {
    for (format, sep) in [(Format::Csv, ','), (Format::Tsv, '\t')] {
        let amounts = load("t", format.clone(), "amount\n1\r2\n").unwrap();
        assert_eq!(amounts.column_values("amount"), ["1", "2"]);
        for end in ["\r\n", "\r", "\n"] {
            let input = format!(
                "id{sep}note{end}1{sep}\"α{sep}\"\"β\"\"{end}γ\"{end}{end}2{sep}{end}3{sep}\"\""
            );
            let table = load("t", format.clone(), &input).unwrap();
            assert_eq!(table.rows.len(), 3);
            assert_eq!(table.cell(0, 1), format!("α{sep}\"β\"{end}γ"));
            assert_eq!(table.cell(1, 1), "");
            assert_eq!(table.cell(2, 1), "");
            let raw = qualityledger::table::parse_delimited(&input, sep).unwrap();
            assert!(raw[2].is_empty());
            assert_eq!(raw[1], table.rows[0]);
        }
    }
}

#[test]
fn malformed_amount_stops_before_history_or_report_writes() {
    let dir = std::env::temp_dir().join(format!("qualityledger-quotes-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let history = dir.join("history.jsonl");
    let prior = qualityledger::history::HistoryEntry::new("t", "", 1, 100.0, "pass", vec![], 0)
        .to_json_line();
    fs::write(&history, &prior).unwrap();
    let config = dir.join("config.json");
    fs::write(
        &config,
        r#"{"columns":[{"name":"amount","type":"integer","min":10,"severity":"critical"}]}"#,
    )
    .unwrap();
    for ext in ["csv", "tsv"] {
        let data = dir.join(format!("amounts.{ext}"));
        fs::write(&data, "amount\n\"1\"2\n").unwrap();
        let out = dir.join("reports");
        let result = Command::new(env!("CARGO_BIN_EXE_qualityledger"))
            .arg("check")
            .arg(&data)
            .arg(&config)
            .arg("--history")
            .arg(&history)
            .arg("--out")
            .arg(&out)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&result.stderr).contains("data refused: line 2"));
        assert_eq!(fs::read_to_string(&history).unwrap(), prior);
        assert!(!out.exists());
        fs::remove_file(data).unwrap();
    }
    fs::remove_file(config).unwrap();
    fs::remove_file(history).unwrap();
    fs::remove_dir(dir).unwrap();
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
    }
    #[cfg(any(unix, windows))]
    {
        let alias = dir.join("hard-link.jsonl");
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

#[test]
fn large_json_integer_keys_match_csv_and_only_actual_repeats_fail() {
    let ids = [
        "9007199254740992", "9007199254740993", "-9007199254740992", "-9007199254740993",
        "9223372036854775806", "9223372036854775807", "-9223372036854775808",
        "-9223372036854775807", "9007199254740993",
    ];
    let lines = ids
        .iter()
        .map(|id| format!(r#"{{"id":{id}}}"#))
        .collect::<Vec<_>>()
        .join("\n");
    let json = load("t", Format::JsonLines, &lines).unwrap();
    let csv = load("t", Format::Csv, &format!("id\n{}", ids.join("\n"))).unwrap();
    assert_eq!(json.rows, csv.rows);

    let config = parse_config(
        r#"{"columns":[{"name":"id","type":"integer","unique":true,"severity":"critical"}]}"#,
    )
    .unwrap();
    let result = run_check(&json, &config);
    assert_eq!(result.quarantine.len(), 1);
    assert_eq!(result.quarantine[0].row, 9);
    assert_eq!(result.quarantine[0].rules, ["dataset.id.unique"]);
}

#[test]
fn adjacent_json_ids_require_distinct_reference_keys() {
    let config = parse_config(
        r#"{"columns":[{"name":"id","type":"integer","severity":"critical","references":["9007199254740992"]}]}"#,
    )
    .unwrap();
    let lines = concat!(
        "{\"id\":9007199254740992}\n",
        "{\"id\":9007199254740993}\n",
        "{\"id\":\"9007199254740992\"}\n",
    );
    let table = load("t", Format::JsonLines, lines).unwrap();
    let result = run_check(&table, &config);
    assert_eq!(result.quarantine.len(), 1);
    assert_eq!(result.quarantine[0].row, 2);
    assert_eq!(result.quarantine[0].rules, ["dataset.id.referential"]);
}

#[test]
fn only_plain_integer_cells_keep_their_token_text() {
    let row = r#"{"a":-0,"b":0,"c":1e5,"d":100000.0,"e":{"id":42},"f":[1,2]}"#;
    let table = load("t", Format::JsonLines, row).unwrap();
    assert_eq!(table.rows[0], ["-0", "0", "100000", "100000", r#"{"id":42}"#, "[1,2]"]);
    for bad in ["01", "-", "-01", "3e+", "1.", "1e999"] {
        let input = format!(r#"{{"id":{bad}}}"#);
        assert!(load("t", Format::JsonLines, &input).is_err(), "{input}");
    }
}
