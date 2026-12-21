use qualityledger::json::{self, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const RULE: &str = "orders.id.type";
const SECRET: &str = "private-cell-do-not-record";
const CHECK: &[&str] = &["check", "batch.csv", "rules.json", "--history", "runs.jsonl"];
const LOOKUP: &[&str] = &["history", "runs.jsonl", "orders", "--rule", RULE, "--json"];

struct Scratch(PathBuf);

impl Scratch {
    fn new(case: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "qualityledger-rule-{case}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str], code: i32) -> String {
        let result = Command::new(env!("CARGO_BIN_EXE_qualityledger"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(code), "{args:?}: {result:?}");
        let stdout = String::from_utf8(result.stdout).unwrap();
        if code == 2 {
            assert!(stdout.is_empty(), "{stdout}");
            assert!(!result.stderr.is_empty());
        }
        stdout
    }

    fn batch(&self, dataset: &str, column: &str, value: &str) {
        let contract = format!(
            r#"{{"dataset":"{dataset}","reference_time":"2026-12-20T00:00:00Z","columns":[{{"name":"{column}","type":"integer","severity":"major"}}]}}"#
        );
        fs::write(self.0.join("rules.json"), contract).unwrap();
        fs::write(self.0.join("batch.csv"), format!("{column}\n{value}\n")).unwrap();
    }

    fn append(&self) {
        let mut args = CHECK.to_vec();
        args.push("--track-rules");
        self.run(&args, 0);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn rule_history_preserves_order_and_distinguishes_gaps_from_passing_runs() {
    let dir = Scratch::new("mixed");
    dir.batch("orders", "id", SECRET);
    dir.run(CHECK, 0); // Even a failed rule has no detailed result in a legacy entry.
    dir.batch("orders", "id", "27");
    dir.append();
    dir.batch("inventory", "id", "12");
    dir.append();
    dir.batch("orders", "quantity", "1");
    dir.append();
    dir.batch("orders", "id", SECRET);
    dir.append();

    let history = fs::read_to_string(dir.0.join("runs.jsonl")).unwrap();
    let lines: Vec<_> = history.lines().map(|line| json::parse(line).unwrap()).collect();
    assert_eq!(lines.len(), 5);
    assert!(lines[0].get("rule_results").is_none());
    let text = dir.run(&LOOKUP[..5], 0);
    assert!(text.contains(RULE), "{text}");
    let encoded = dir.run(LOOKUP, 0);
    for output in [&history, &text, &encoded] {
        assert!(!output.contains(SECRET));
    }
    let response = json::parse(&encoded).unwrap();
    assert_eq!(response.get("dataset").unwrap().as_str(), Some("orders"));
    assert_eq!(response.get("rule").unwrap().as_str(), Some(RULE));
    let runs = response.get("runs").unwrap().as_array().unwrap();
    assert_eq!(runs.len(), 4);
    for (run, (index, state)) in runs.iter().zip([
        (0, "not_recorded"),
        (1, "evaluated"),
        (3, "not_evaluated"),
        (4, "evaluated"),
    ]) {
        for key in ["run_id", "reference_time", "score", "verdict"] {
            assert_eq!(run.get(key).unwrap(), lines[index].get(key).unwrap());
        }
        assert_eq!(run.get("state").unwrap().as_str(), Some(state));
        let result = run.get("result").unwrap();
        if state != "evaluated" {
            assert_eq!(result, &Value::Null);
            continue;
        }
        assert_eq!(result, lines[index].get("rule_results").unwrap().get(RULE).unwrap());
        let (status, failed, cost) = if index == 1 {
            ("pass", 0.0, 0.0)
        } else {
            ("fail", 1.0, 12.0)
        };
        assert_eq!(result.get("status").unwrap().as_str(), Some(status));
        assert_eq!(result.get("severity").unwrap().as_str(), Some("major"));
        assert_eq!(result.get("checked").unwrap().as_f64(), Some(1.0));
        assert_eq!(result.get("failed").unwrap().as_f64(), Some(failed));
        assert_eq!(result.get("deduction").unwrap().as_f64(), Some(cost));
    }
}

#[test]
fn tracking_requires_history_and_lookup_requires_an_evaluated_rule() {
    let dir = Scratch::new("usage");
    dir.batch("orders", "id", "27");
    dir.run(&["check", "batch.csv", "rules.json", "--track-rules"], 2);
    assert!(!dir.0.join("runs.jsonl").exists());
    dir.append();
    dir.run(&["history", "runs.jsonl", "orders", "--rule", "orders.id.typo", "--json"], 2);
}

#[test]
fn invalid_rule_results_block_lookup_and_append_without_changing_prior_bytes() {
    let dir = Scratch::new("corrupt");
    dir.batch("orders", "id", "27");
    dir.append();
    let path = dir.0.join("runs.jsonl");
    let clean = fs::read_to_string(&path).unwrap();
    let valid = json::parse(&clean).unwrap();
    let line = valid.to_compact();
    let invalid = line.replacen(r#""status":"pass""#, r#""status":"unknown""#, 1);
    let result = valid.get("rule_results").unwrap().get(RULE).unwrap().to_compact();
    let field = format!(r#""{RULE}":{result}"#);
    let duplicate = line.replacen(&field, &format!("{field},{field}"), 1);
    let fractional = line.replacen(r#""checked":1"#, r#""checked":0.5"#, 1);
    let bad_cost = line.replacen(r#""deduction":0"#, r#""deduction":1"#, 1);
    let mismatch = line.replacen(r#""failed_rules":[]"#, r#""failed_rules":["orders.id.type"]"#, 1);
    for bad in [invalid, duplicate, fractional, bad_cost, mismatch] {
        assert_ne!(bad, line);
        let bytes = format!("{clean}\n{bad}\n");
        fs::write(&path, &bytes).unwrap();
        dir.run(LOOKUP, 2);
        assert_eq!(fs::read(&path).unwrap(), bytes.as_bytes());
        dir.run(CHECK, 2);
        assert_eq!(fs::read(&path).unwrap(), bytes.as_bytes());
    }
}

#[test]
fn sample_ledger_and_published_report_match_the_cli() {
    let dir = Scratch::new("sample");
    // The first run predates tracking. Batch five lacks the required column.
    for (index, nulls) in [0, 0, 9, 25, 0, 16, 0].into_iter().enumerate() {
        let contract = format!(
            r#"{{"dataset":"orders","reference_time":"2026-12-{:02}T12:00:00Z",
            "columns":[{{"name":"amount","type":"number","required":true,
            "max_null_rate":0.12,"warn_null_rate":0.04,"severity":"major"}}]}}"#,
            index + 1
        );
        let header = if index == 4 { "other" } else { "amount" };
        let csv = format!("{}\n{}{}", header, "\"\"\n".repeat(nulls), "42\n".repeat(100 - nulls));
        fs::write(dir.0.join("batch.csv"), csv).unwrap();
        fs::write(dir.0.join("rules.json"), contract).unwrap();
        let mut args = CHECK.to_vec();
        if index > 0 {
            args.push("--track-rules");
        }
        dir.run(&args, if index == 4 { 1 } else { 0 });
    }

    let generated = fs::read_to_string(dir.0.join("runs.jsonl")).unwrap();
    let sample = include_str!("../examples/rule-history.jsonl");
    assert_eq!(generated.lines().count(), 7);
    assert_eq!(sample.lines().count(), 7);
    for (actual, expected) in generated.lines().zip(sample.lines()) {
        assert_eq!(actual, expected);
    }
    let html = dir.run(&[
        "history", "runs.jsonl", "orders", "--rule", "orders.amount.not_null", "--html"
    ], 0);
    assert_eq!(html, include_str!("../docs/rule-history.html").replace("\r\n", "\n"));
}

#[test]
fn shortfall_can_exceed_the_batch_size_and_repeated_ids_stay_visible() {
    let dir = Scratch::new("shortfall");
    dir.batch("orders", "id", "27");
    fs::write(dir.0.join("rules.json"),
        r#"{"dataset":"orders","min_rows":10,"columns":[{"name":"id"}]}"#
    ).unwrap();
    let mut args = CHECK.to_vec();
    args.push("--track-rules");
    dir.run(&args, 1);
    dir.run(&args, 1);
    let text = dir.run(&["history", "runs.jsonl", "orders", "--rule", "orders.row_count"], 0);
    assert_eq!(text.matches("1 checked  9 failed").count(), 2);
}
