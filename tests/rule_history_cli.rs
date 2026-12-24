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

#[test]
fn null_rate_keeps_its_side_of_the_threshold_in_reports_and_history() {
    let f = Fixture::new("rate-precision");
    let id = "orders.amount.not_null";
    let check = [CHECK, &["--out", "out"]].concat();
    // Six-place rounding puts 1/3 below 0.3333331 and 2/3 above 0.6666669.
    let cases = [
        ("1\n2\nNULL\n", r#""max_null_rate":0.3333331"#,
         1, "fail", 1.0 / 3.0, "above limit 0.3333331"),
        ("1\nNULL\nNULL\n", r#""max_null_rate":0.6666669"#,
         0, "pass", 2.0 / 3.0, "within limit 0.6666669"),
        ("1\n2\nNULL\n", r#""max_null_rate":1,"warn_null_rate":0.3333331"#,
         0, "warn", 1.0 / 3.0, "above watch line 0.3333331"),
    ];
    for (data, limits, code, status, rate, reason) in cases {
        f.write("rules.json", &format!(r#"{{
            "dataset":"orders",
            "columns":[{{"name":"amount","severity":"critical",{limits}}}]
        }}"#));
        f.write("batch.csv", &format!("amount\n{data}"));
        f.run(&check, code);
        let report = parse(&fs::read_to_string(f.0.join("out/report.json")).unwrap()).unwrap();
        let rule = report.get("rules").unwrap().as_array().unwrap().iter()
            .find(|rule| rule.get("id").and_then(Value::as_str) == Some(id)).unwrap();
        let message = format!("null rate {rate} {reason}");
        assert_eq!(rule.get("message").and_then(Value::as_str), Some(message.as_str()));

        let record = parse(f.history().lines().last().unwrap()).unwrap();
        let stored = record.get("rule_results").unwrap().get(id).unwrap();
        let view = parse(&f.run(
            &["history", "runs.jsonl", "orders", "--rule", id, "--json"], 0,
        )).unwrap();
        let latest = view.get("runs").unwrap().as_array().unwrap().last().unwrap();
        for detail in [rule, stored, latest] {
            assert_eq!(detail.get("status").and_then(Value::as_str), Some(status));
            let metrics = detail.get("metrics").unwrap();
            assert_eq!(metrics.get("null_rate").and_then(Value::as_f64), Some(rate));
        }
    }
}

#[test]
fn drift_thresholds_agree_with_the_saved_ks_statistic() {
    let f = Fixture::new("ks");
    f.write("rules.json", r#"{
        "dataset":"orders",
        "columns":[{"name":"amount","type":"number","drift":{
            "severity":"critical","baseline":[0,0,0,0,10,10,10,10,10,10]
        }}]
    }"#);
    // Replacing 10 with 9 leaves the PSI bin counts unchanged. At 9 the
    // cumulative shares are 4/10 versus 5/10 or 6/10, the default KS limits.
    for (replaced, code) in [(0, 0), (1, 0), (2, 1)] {
        let csv = format!(
            "amount\n{}{}{}",
            "0\n".repeat(4),
            "9\n".repeat(replaced),
            "10\n".repeat(6 - replaced)
        );
        f.write("batch.csv", &csv);
        f.run(CHECK, code);
    }
    let output = f.run(
        &["history", "runs.jsonl", "orders", "--rule", "orders.amount.drift", "--json"],
        0,
    );
    let report = parse(&output).unwrap();
    let runs = report.get("runs").unwrap().as_array().unwrap();
    assert_eq!(runs.len(), 3);
    for (run, (status, ks)) in runs.iter().zip([("pass", 0.0), ("warn", 0.1), ("fail", 0.2)]) {
        assert_eq!(run.get("status").unwrap().as_str(), Some(status));
        assert_eq!(run.get("verdict").unwrap().as_str(), Some(status));
        let metrics = run.get("metrics").unwrap();
        assert_eq!(metrics.get("ks").unwrap().as_f64(), Some(ks));
        assert_eq!(metrics.get("psi").unwrap().as_f64(), Some(0.0));
    }
}

#[test]
fn sample_ledger_and_published_report_match_the_cli() {
    let dir = Fixture::new("sample");
    // Use the original summary writer for the batch before rule tracking.
    let prior = qualityledger::history::HistoryEntry::new(
        "orders", "2026-12-01T12:00:00Z", 100, 100.0, "pass", vec![], 0,
    );
    dir.write("runs.jsonl", &prior.to_json_line());

    // Batch five lacks the required column.
    for (index, nulls) in [3, 9, 25, 0, 16, 0].into_iter().enumerate() {
        let batch = index + 2;
        let contract = format!(
            r#"{{"dataset":"orders","reference_time":"2026-12-{:02}T12:00:00Z",
            "columns":[{{"name":"amount","type":"number","required":true,
            "max_null_rate":0.12,"warn_null_rate":0.04,"severity":"major"}}]}}"#,
            batch
        );
        let header = if batch == 5 { "other" } else { "amount" };
        let csv = format!("{}\n{}{}", header, "\"\"\n".repeat(nulls), "42\n".repeat(100 - nulls));
        dir.write("batch.csv", &csv);
        dir.write("rules.json", &contract);
        dir.run(CHECK, if batch == 5 { 1 } else { 0 });
    }

    let generated = dir.history();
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
    let text = dir.run(&["history", "runs.jsonl", "orders", "--rule", "orders.amount.not_null"], 0);
    for view in [&html, &text] {
        assert!(view.contains("100 checked · within limit"));
        assert!(view.contains("100 checked · 9 missing"));
        assert!(view.contains("100 checked · 25 missing"));
        assert!(!view.contains("9 failed"));
    }
    let warning = parse(sample.lines().nth(2).unwrap()).unwrap();
    let rule = warning.get("rule_results").unwrap().get("orders.amount.not_null").unwrap();
    assert_eq!(rule.get("status").unwrap().as_str(), Some("warn"));
    assert_eq!(rule.get("failed").unwrap().as_f64(), Some(9.0));
}

#[test]
fn shortfalls_and_small_drift_samples_are_not_row_failures() {
    let f = Fixture::new("counts");
    f.write("rules.json", r#"{
        "dataset":"orders","min_rows":10,
        "columns":[{"name":"amount","type":"number","drift":{"baseline":[1,2,3,4,5,6,7,8,9,10]}}]
    }"#);
    f.write("batch.csv", "amount\n42\n");
    f.run(CHECK, 1);
    for (id, expected) in [
        ("orders.row_count", "1 present · short by 9"),
        ("orders.amount.drift", "1 checked · too few to compare"),
    ] {
        let args = ["history", "runs.jsonl", "orders", "--rule", id, "--html"];
        assert!(f.run(&args[..5], 0).contains(expected));
        assert!(f.run(&args, 0).contains(expected));
    }
}

#[test]
fn offline_report_escapes_labels_and_retains_legacy_failures() {
    let f = Fixture::new("escape");
    let dataset = "orders & <table>";
    let id = "orders & <table>.amount.type";
    let row = qualityledger::history::HistoryEntry::new(
        dataset, "<script>alert(1)</script>", 1, 75.0, "fail", vec![id.into()], 1,
    );
    f.write("runs.jsonl", &row.to_json_line());
    let page = f.run(&["history", "runs.jsonl", dataset, "--rule", id, "--html"], 0);
    assert!(page.contains("orders &amp; &lt;table&gt;.amount.type"));
    assert!(page.contains("&lt;script&gt;") && !page.contains("<script"));
    assert!(page.contains("Fail · counts unavailable"));
    assert!(!page.contains("0 checked") && !page.contains("NaN"));
    f.run(&["history", "runs.jsonl", dataset, "--rule", id, "--json", "--html"], 2);
}

#[test]
fn categorical_drift_tracks_changes_without_exposing_categories() {
    let f = Fixture::new("categorical");
    let id = "orders.amount.categorical_drift";
    let metric = "chi_square_distance";
    f.write("rules.json", r#"{
        "dataset":"orders",
        "columns":[{"name":"amount","type":"string","nullable":true,
            "categorical_drift":{"baseline":{"first-label":6,"second-label":4},
                "warn":0.04,"fail":0.3,"severity":"critical"}}]
    }"#);
    let check = [CHECK, &["--out", "out"]].concat();
    let redacted = |text: &str| {
        for label in ["first-label", "second-label", "private-category"] {
            assert!(!text.contains(label), "category appeared in output");
        }
    };

    // Nine non-null observations, an exact warning threshold, then no overlap.
    let samples = [
        (format!("{}NULL\n", "first-label\n".repeat(9)), 0),
        (format!("{}{}", " first-label \n".repeat(4), "second-label\n".repeat(6)), 0),
        ("private-category\n".repeat(10), 1),
    ];
    for (sample, code) in samples {
        f.write("batch.csv", &format!("amount\n{sample}"));
        redacted(&f.run(&check, code));
        for file in ["report.json", "report.md", "report.html"] {
            redacted(&fs::read_to_string(f.0.join("out").join(file)).unwrap());
        }
        let quarantine = fs::read_to_string(f.0.join("out/quarantine.json")).unwrap();
        assert!(parse(&quarantine).unwrap().as_array().unwrap().is_empty());
    }

    let stored = f.history();
    let args = ["history", "runs.jsonl", "orders", "--rule", id, "--json"];
    let json = f.run(&args, 0);
    let text = f.run(&args[..5], 0);
    let html = f.run(&["history", "runs.jsonl", "orders", "--rule", id, "--html"], 0);
    for output in [&stored, &json, &text, &html] {
        redacted(output);
    }
    assert!(html.contains("Chi-square distance"));
    assert!(text.contains("9 checked · too few to compare"));
    assert!(text.contains("10 category observations compared"));
    let report = parse(&json).unwrap();
    let runs = report.get("runs").unwrap().as_array().unwrap();
    assert_eq!(runs.len(), 3);
    let expected = [
        ("warn", 9.0, 0.0, None),
        ("warn", 10.0, 0.0, Some(0.04)),
        ("fail", 10.0, 10.0, Some(1.0)),
    ];
    for (run, (status, checked, failed, distance)) in runs.iter().zip(expected) {
        assert_eq!(run.get("status").unwrap().as_str(), Some(status));
        assert_eq!(run.get("verdict").unwrap().as_str(), Some(status));
        assert_eq!(run.get("checked").unwrap().as_f64(), Some(checked));
        assert_eq!(run.get("failed").unwrap().as_f64(), Some(failed));
        let metrics = run.get("metrics").unwrap();
        assert_eq!(metrics.get(metric).and_then(Value::as_f64), distance);
        assert_eq!(metrics.as_object().unwrap().len(), usize::from(distance.is_some()));
    }

    for replacement in [r#""chi_square_distance":1.1"#, r#""other":1"#, ""] {
        let bad = stored.replace(r#""chi_square_distance":1"#, replacement);
        assert_ne!(bad, stored);
        f.write("runs.jsonl", &bad);
        f.run(&args, 2);
        f.run(CHECK, 2);
        assert_eq!(f.history(), bad);
    }
}
