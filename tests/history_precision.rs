use qualityledger::history::{parse_history, trend, HistoryEntry};
use qualityledger::json;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct Scratch(PathBuf);

impl Scratch {
    fn new(case: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "qualityledger-precision-{case}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_qualityledger"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn check_and_history_agree_at_the_rounded_regression_boundary() {
    let dir = Scratch::new("check");
    fs::write(
        dir.0.join("rules.json"),
        r#"{"dataset":"orders","columns":[{"name":"id","type":"integer","severity":"major"}]}"#,
    )
    .unwrap();
    let data = dir.0.join("orders.csv");
    let check = [
        "check", "orders.csv", "rules.json", "--history", "runs.jsonl", "--out", "reports",
    ];
    let prefix = format!("id\n{}", "1\n".repeat(95));
    fs::write(&data, format!("{prefix}2\n")).unwrap();
    dir.run(&check);

    // One failure in 96 costs about 4.9961 points. The ledger stores 95.00.
    fs::write(&data, format!("{prefix}bad\n")).unwrap();
    let checked = dir.run(&check);
    let history = dir.run(&["history", "runs.jsonl", "orders"]);
    let entries = parse_history(&fs::read_to_string(dir.0.join("runs.jsonl")).unwrap());
    let saved = trend(&entries, "orders").unwrap();
    assert_eq!(saved.scores, vec![100.0, 95.0]);
    assert_eq!(saved.delta, Some(-5.0));
    assert!(saved.regression);

    let text = fs::read_to_string(dir.0.join("reports").join("report.json")).unwrap();
    let report = json::parse(&text).unwrap();
    let shown = report.get("trend").unwrap();
    assert_eq!(shown.get("latest").unwrap().as_f64(), Some(saved.latest));
    assert_eq!(shown.get("delta").unwrap().as_f64(), saved.delta);
    assert_eq!(shown.get("regression").unwrap().as_bool(), Some(saved.regression));
    for name in ["report.md", "report.html"] {
        let readable = fs::read_to_string(dir.0.join("reports").join(name)).unwrap();
        assert!(readable.contains("change from previous run -5.00"), "{name}");
        assert!(readable.contains("regression flagged"), "{name}");
    }
    assert!(checked.contains("regression flagged"), "{checked}");
    assert!(history.contains("regression flagged"), "{history}");
}

#[test]
fn history_distinguishes_five_points_from_one_hundredth_less() {
    let dir = Scratch::new("history");
    let entry = |score| {
        HistoryEntry::new("orders", "", 10, score, "fail", vec![], 0).to_json_line()
    };
    // In binary floating point 68.02 - 63.02 is slightly less than 5.
    for (latest, expected) in [(63.03, false), (63.02, true), (63.01, true)] {
        let lines = format!("{}\n{}\n", entry(68.02), entry(latest));
        fs::write(dir.0.join("runs.jsonl"), lines).unwrap();
        let output = dir.run(&["history", "runs.jsonl", "orders"]);
        assert_eq!(output.contains("regression flagged"), expected, "{output}");
    }
}

#[test]
fn row_minimum_keeps_the_shortfall_exact_and_refuses_oversized_contracts() {
    let dir = Scratch::new("row-limit");
    let limit = 9_007_199_254_740_991_u64.min(usize::MAX as u64);
    let config = dir.0.join("rules.json");
    let history = dir.0.join("runs.jsonl");
    let set_minimum = |n: &str| {
        let text = format!(r#"{{"dataset":"orders","min_rows":{n},"columns":[{{"name":"id"}}]}}"#);
        fs::write(&config, text).unwrap();
    };
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_qualityledger"))
            .current_dir(&dir.0)
            .args(args)
            .output()
            .unwrap()
    };
    let check = ["check", "orders.csv", "rules.json", "--history", "runs.jsonl"];
    let validate = ["validate", "rules.json"];
    fs::write(dir.0.join("orders.csv"), "id\n1\n").unwrap();

    for n in ["0", "1e2"] {
        set_minimum(n);
        dir.run(&validate);
    }
    set_minimum(&limit.to_string());
    dir.run(&validate);
    // A legitimate row shortfall fails the check but still records the run.
    assert_eq!(run(&check).status.code(), Some(1));
    let saved = fs::read_to_string(&history).unwrap();
    assert_eq!(parse_history(&saved).len(), 1);
    let entry = json::parse(saved.trim()).unwrap();
    let row = entry.get("rule_results").unwrap().get("orders.row_count").unwrap();
    assert_eq!(row.get("failed").unwrap().as_f64(), Some((limit - 1) as f64));

    let above = (limit + 1).to_string();
    for n in [above.as_str(), "9007199254740993", "1e40", "-1", "1.5"] {
        set_minimum(n);
        for args in [&validate[..], &check[..]] {
            let out = run(args);
            assert_eq!(out.status.code(), Some(2), "accepted min_rows {n}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("min_rows"));
        }
        assert_eq!(fs::read_to_string(&history).unwrap(), saved);
    }
}
