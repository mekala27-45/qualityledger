//! Resolve external keys through the CLI, including the refusal path before writes.
use qualityledger::json::parse;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const CONTRACT: &str = r#"{"dataset":"orders","columns":[
    {"name":"customer","severity":"critical","nullable":true,
     "references":{"source":"customers","column":"id"}}]}"#;
const RULE: &str = "orders.customer.referential";
const BIND: &[&str] = &["--reference", "customers", "keys.jsonl"];
const CHECK: &[&str] = &["check", "batch.csv", "rules.json", "--out", "out"];
const RECORD: &[&str] = &["check", "batch.csv", "rules.json", "--out", "out", "--history", "runs.jsonl"];
const KEYS: &str = "{\"id\":9007199254740993}\n{\"id\":\" lookup-private \"}\n";

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ql-ref-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let f = Self(path);
        f.write("rules.json", CONTRACT);
        f.write("keys.jsonl", KEYS);
        f.write("batch.csv", "customer\n9007199254740993\nlookup-private\nNULL\n");
        f
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.0.join(path), text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }

    fn run(&self, command: &[&str], bindings: &[&str], code: i32) {
        let result = Command::new(env!("CARGO_BIN_EXE_qualityledger"))
            .current_dir(&self.0).args(command).args(bindings).output().unwrap();
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert_eq!(result.status.code(), Some(code), "{command:?} {bindings:?}: {stderr}");
        assert_redacted(&stderr);
        assert_redacted(&String::from_utf8(result.stdout).unwrap());
    }

    fn refuse(&self, bindings: &[&str]) {
        self.run(&["validate", "rules.json"], bindings, 2);
        self.run(RECORD, bindings, 2);
        assert!(!self.0.join("runs.jsonl").exists());
        assert!(!self.0.join("out").exists());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_redacted(text: &str) {
    for value in ["lookup-private", "9007199254740992", "9007199254740993"] {
        assert!(!text.contains(value));
    }
}

#[test]
fn trimmed_distinct_keys_preserve_large_ids_and_redact_failures() {
    let f = Fixture::new("exact");
    f.run(&["validate", "rules.json"], BIND, 0);
    f.run(CHECK, BIND, 0);
    let clean = f.read("out/report.json");
    assert_redacted(&clean);
    f.write("keys.jsonl", &format!("{KEYS}{{\"id\":\"lookup-private\"}}\n"));
    f.run(CHECK, BIND, 0);
    assert_eq!(f.read("out/report.json"), clean);

    f.write("batch.csv", "customer\n9007199254740993\n9007199254740992\nNULL\n");
    f.run(RECORD, BIND, 1);
    for file in ["runs.jsonl", "out/report.json", "out/report.html", "out/report.md", "out/quarantine.json"] {
        assert_redacted(&f.read(file));
    }
    let history = parse(&f.read("runs.jsonl")).unwrap();
    assert_eq!(history.get("verdict").unwrap().as_str(), Some("fail"));
    let rule = history.get("rule_results").unwrap().get(RULE).unwrap();
    assert_eq!(rule.get("status").unwrap().as_str(), Some("fail"));
    assert_eq!(rule.get("checked").unwrap().as_f64(), Some(2.0));
    assert_eq!(rule.get("failed").unwrap().as_f64(), Some(1.0));
    let entries = parse(&f.read("out/quarantine.json")).unwrap();
    let rows = entries.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("row").unwrap().as_f64(), Some(2.0));
    assert_eq!(rows[0].get("rules").unwrap().as_array().unwrap()[0].as_str(), Some(RULE));
}

#[test]
fn invalid_sources_and_ambiguous_bindings_cannot_write_results() {
    let f = Fixture::new("invalid");
    f.refuse(&[]);
    f.refuse(&["--reference", "customers"]);
    f.refuse(&["--reference", "customers", "missing.csv"]);
    f.refuse(&[BIND, BIND].concat());
    f.refuse(&[BIND, &["--reference", "unused", "keys.jsonl"]].concat());
    f.write("rules.json", &CONTRACT.replace(r#""column":"id""#, r#""column":"id","values":["x"]"#));
    f.refuse(BIND);
    f.write("rules.json", CONTRACT);
    f.write("keys.jsonl", "");
    f.refuse(BIND);
    for bad in [r#"{"other":1}"#, r#"{"id":null}"#, r#"{"id":"  "}"#, r#"{"id":" NA "}"#, "{"] {
        f.write("keys.jsonl", &format!("{KEYS}{bad}\n"));
        f.refuse(BIND);
    }
    f.write("rules.json", &CONTRACT.replace(r#""columns""#, r#""null_tokens":["VOID"],"columns""#));
    f.write("keys.jsonl", "{\"id\":\" VOID \"}\n");
    f.refuse(BIND);
}

#[test]
fn distinct_bindings_can_resolve_two_columns_in_one_check() {
    let f = Fixture::new("multiple");
    f.write("rules.json", r#"{"dataset":"orders","columns":[
        {"name":"customer","references":{"source":"customers","column":"id"}},
        {"name":"product","references":{"source":"items","column":"sku"}}
    ]}"#);
    f.write("batch.csv", "customer,product\nlookup-private,001\n");
    f.write("items.tsv", "sku\tnote\n001\tin stock\n");
    let args = [BIND, &["--reference", "items", "items.tsv"]].concat();
    f.run(&["validate", "rules.json"], &args, 0);
    f.run(CHECK, &args, 0);
    let report = f.read("out/report.json");
    assert!(report.contains(RULE) && report.contains("orders.product.referential"));
}

#[test]
fn history_cannot_append_to_a_lookup_that_is_also_a_valid_ledger() {
    let f = Fixture::new("history");
    let entry = qualityledger::history::HistoryEntry::new(
        "old", "", 1, 100.0, "pass", vec![], 0,
    );
    f.write("rules.json", &CONTRACT.replace(r#""id""#, r#""run_id""#));
    f.write("runs.jsonl", &entry.to_json_line());
    f.write("batch.csv", &format!("customer\n{}\n", entry.run_id));
    let bindings = ["--reference", "customers", "./runs.jsonl"];
    f.run(&["validate", "rules.json"], &bindings, 0);
    f.run(RECORD, &bindings, 2);
    assert_eq!(f.read("runs.jsonl"), entry.to_json_line());
    assert!(!f.0.join("out").exists());

    #[cfg(any(unix, windows))]
    {
        fs::hard_link(f.0.join("runs.jsonl"), f.0.join("lookup.jsonl")).unwrap();
        f.run(RECORD, &["--reference", "customers", "lookup.jsonl"], 2);
        assert_eq!(f.read("lookup.jsonl"), entry.to_json_line());
        assert!(!f.0.join("out").exists());
    }
}

#[cfg(any(unix, windows))]
#[test]
fn report_alias_cannot_overwrite_the_lookup_or_append_history() {
    let f = Fixture::new("alias");
    fs::create_dir(f.0.join("out")).unwrap();
    fs::hard_link(f.0.join("keys.jsonl"), f.0.join("out/report.json")).unwrap();
    f.run(RECORD, BIND, 2);
    assert_eq!(f.read("keys.jsonl"), KEYS);
    assert!(!f.0.join("runs.jsonl").exists());
    assert!(!f.0.join("out/report.md").exists());
}

#[test]
fn a_separate_file_with_the_same_bytes_can_be_replaced() {
    let f = Fixture::new("distinct");
    fs::create_dir(f.0.join("out")).unwrap();
    f.write("out/report.json", KEYS);
    f.write("out/report.json.jsonl", KEYS);
    f.run(RECORD, &["--reference", "customers", "out/report.json.jsonl"], 0);
    assert_eq!(f.read("out/report.json.jsonl"), KEYS);
    assert!(f.read("out/report.json").contains(RULE));
    assert!(f.0.join("runs.jsonl").exists());
}
