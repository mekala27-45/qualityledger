//! Exercise the on-disk ledger with the same binary that writes it.
use qualityledger::json::{parse, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const RULE: &str = "orders.amount.type";
const OLD: &str = r#"{"run_id":"old","dataset":"orders","reference_time":"","rows":2,"score":100,"verdict":"pass","failed_rules":[],"quarantined_rows":0}"#;
const CHECK: &[&str] = &["check", "batch.csv", "rules.json", "--history", "runs.jsonl"];

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rule-history-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let fixture = Self(dir);
        fixture.write("rules.json", r#"{
            "dataset":"orders","min_rows":1,
            "columns":[{"name":"amount","type":"number","required":true,"severity":"critical"}]
        }"#);
        fixture
    }

    fn write(&self, name: &str, data: &str) {
        fs::write(self.0.join(name), data).unwrap();
    }

    fn history(&self) -> String {
        fs::read_to_string(self.0.join("runs.jsonl")).unwrap()
    }

    fn run(&self, args: &[&str], code: i32) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_qualityledger"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn distinguishes_legacy_failures_unknown_counts_and_skipped_checks() {
    let f = Fixture::new("mixed");
    let failed = r#"{"run_id":"early","dataset":"orders","reference_time":"","rows":2,"score":75,"verdict":"fail","failed_rules":["orders.amount.type"],"quarantined_rows":1}"#;
    let other = OLD.replace("orders", "returns");
    let prior = format!("{failed}\n{other}\n{OLD}");
    f.write("runs.jsonl", &prior);
    f.write("batch.csv", "unrelated\nprivate-value\n");
    f.run(CHECK, 1);
    f.write("batch.csv", "amount\n10\nprivate-value\n");
    f.run(CHECK, 1);
    f.write("batch.csv", "amount\n12\n");
    f.run(CHECK, 0);

    let stored = f.history();
    assert!(stored.starts_with(&format!("{prior}\n")));
    let result = f.run(&["history", "runs.jsonl", "orders", "--rule", RULE, "--json"], 0);
    let text = f.run(&["history", "runs.jsonl", "orders", "--rule", RULE], 0);
    for output in [&stored, &result, &text] {
        assert!(!output.contains("private-value"));
        assert!(!output.contains("failing_rows"));
    }
    let report = parse(&result).unwrap();
    assert_eq!(report.get("dataset").unwrap().as_str(), Some("orders"));
    assert_eq!(report.get("rule").unwrap().as_str(), Some(RULE));
    let runs = report.get("runs").unwrap().as_array().unwrap();
    let statuses: Vec<_> = runs.iter().map(|r| r.get("status").unwrap().as_str().unwrap()).collect();
    assert_eq!(statuses, ["fail", "unrecorded", "not_evaluated", "fail", "pass"]);
    for run in &runs[..3] {
        assert_eq!(run.get("checked"), Some(&Value::Null));
        assert_eq!(run.get("failed"), Some(&Value::Null));
    }
    assert_eq!(runs[3].get("checked").unwrap().as_f64(), Some(2.0));
    assert_eq!(runs[3].get("failed").unwrap().as_f64(), Some(1.0));
    assert_eq!(runs[4].get("failed").unwrap().as_f64(), Some(0.0));
    f.run(&["history", "runs.jsonl", "orders", "--rule", "orders.unknown"], 2);
    assert_eq!(f.history(), stored);
}

#[test]
fn malformed_rule_detail_refuses_read_and_append_without_rewriting() {
    let f = Fixture::new("invalid");
    f.write("batch.csv", "amount\n12\n");
    let bad = r#","rule_results":{"orders.row_count":{"status":"pass","checked":2,"failed":0,"metrics":{}},"orders.amount.type":{"status":"pass","checked":1.5,"failed":0,"metrics":{}}}}"#;
    let prior = format!("{OLD}\n{}{bad}", OLD.strip_suffix('}').unwrap());
    f.write("runs.jsonl", &prior);
    f.run(&["history", "runs.jsonl", "orders"], 2);
    f.run(CHECK, 2);
    assert_eq!(f.history(), prior);
}
