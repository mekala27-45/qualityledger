use qualityledger::json::{parse, Value};
use std::{fs, path::PathBuf, process::Command};

const LOOKUP: &str = r#"{"dataset":"orders","columns":[
    {"name":"customer_id","references":{"source":"customers","column":"id"}}
]}"#;
const OLD: &[&str] = &["--old-reference", "customers", "old.csv"];
const NEW: &[&str] = &["--new-reference", "customers", "new.csv"];

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str, before: &str, after: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ql-diff-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let f = Self(dir);
        f.write("old.json", before);
        f.write("new.json", after);
        f
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.0.join(file), text).unwrap();
    }

    fn run(&self, flags: &[&str], code: i32) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_qualityledger"))
            .current_dir(&self.0)
            .args(["diff", "old.json", "new.json"])
            .args(flags)
            .output().unwrap();
        let stdout = String::from_utf8(out.stdout).unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(!stdout.contains("private-") && !stderr.contains("private-"));
        assert_eq!(out.status.code(), Some(code), "{flags:?}: {stderr}");
        if code == 2 {
            assert!(stdout.is_empty());
        }
        stdout
    }

    fn report(&self, flags: &[&str]) -> Value {
        parse(&self.run(&[flags, &["--json"]].concat(), 0)).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn compares_distinct_lookup_keys_without_disclosing_them() {
    let f = Fixture::new("keys", LOOKUP, LOOKUP);
    f.write("old.csv", "id\nprivate-A\nprivate-B\n");
    f.write("new.csv", "id\nprivate-B\n private-A \nprivate-B\n");
    let both = [OLD, NEW].concat();
    let same = f.report(&both);
    assert!(same.get("changed").unwrap().as_object().unwrap().is_empty());

    f.write("new.csv", "id\nprivate-A\nprivate-C\n");
    let diff = f.report(&both);
    assert_eq!(diff.get("dataset").unwrap().as_str(), Some("orders"));
    for field in ["added", "removed", "settings"] {
        assert!(diff.get(field).unwrap().as_array().unwrap().is_empty());
    }
    let changed = diff.get("changed").unwrap();
    assert_eq!(changed.as_object().unwrap().len(), 1);
    let fields = changed.get("orders.customer_id.referential").unwrap().as_array().unwrap();
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].as_str(), Some("references"));
    assert!(f.run(&both, 0).contains("orders.customer_id.referential"));
}

#[test]
fn invalid_inputs_produce_no_partial_report() {
    let f = Fixture::new("invalid", LOOKUP, LOOKUP);
    f.write("old.csv", "id\nprivate-A\n");
    f.write("new.csv", "id\nprivate-B\n");
    f.run(OLD, 2);
    f.run(NEW, 2);
    f.run(&[OLD, OLD, NEW].concat(), 2);
    f.run(&[OLD, NEW, NEW].concat(), 2);
    f.run(&[OLD, NEW, &["--json", "--json"]].concat(), 2);
    f.run(&[OLD, NEW, &["--out", "reports"]].concat(), 2);
    assert!(!f.0.join("reports").exists());
    let both = [OLD, NEW].concat();
    f.write("new.csv", "id\nprivate-A\nNULL\n");
    f.run(&both, 2);
    f.write("new.csv", "id\nprivate-A\n");
    f.write("new.json", &LOOKUP.replace("orders", "returns"));
    f.run(&both, 2);
    f.write("new.json", "{");
    f.run(&both, 2);
}

#[test]
fn compares_effective_rules_and_preserves_small_numeric_changes() {
    let old = r#"{"dataset":"orders","null_tokens":["none",""],"columns":[
        {"name":"amount","type":"number","min":0,"unique":true,
         "drift":{"baseline":[1,2,3,4,5,6,7,8,9,10]}},
        {"name":"state","type":"text","nullable":true,
         "allowed_values":["a","b"],"categorical_drift":{
             "baseline":{"private-A":10,"private-B":4},"warn":0.1,"fail":0.2}}
    ]}"#;
    let reordered = r#"{"dataset":"orders","min_rows":1,"null_tokens":["","none"],"columns":[
        {"type":"string","name":"state","max_null_rate":1,"required":true,
         "allowed_values":["b","a","a"],"categorical_drift":{
             "fail":0.2,"warn":0.1,"baseline":{"private-B":4,"private-A":10}}},
        {"name":"amount","unique":true,"min":0,"type":"number",
         "drift":{"baseline":[10,9,8,7,6,5,4,3,2,1]}}
    ]}"#;
    let f = Fixture::new("rules", old, reordered);
    assert_eq!(f.report(&[]), parse(r#"{"dataset":"orders","added":[],"removed":[],
        "changed":{},"settings":[]}"#).unwrap());
    let revised = reordered
        .replace("\"min_rows\":1", "\"min_rows\":2,\"warn_score\":65")
        .replace("\"unique\":true", "\"max\":100")
        .replace("10,9,8", "9,9,8")
        .replace("\"required\":true", "\"required\":false,\"unique\":true")
        .replace("\"private-B\":4", "\"private-B\":5")
        .replace("\"warn\":0.1", "\"warn\":0.10000001");
    f.write("new.json", &revised);
    let expected = parse(r#"{"dataset":"orders",
        "added":["orders.state.unique"],"removed":["orders.amount.unique"],
        "changed":{"orders.amount.drift":["baseline"],"orders.amount.range":["max"],
                   "orders.row_count":["min_rows"],
                   "orders.state.categorical_drift":["baseline","warn"],
                   "orders.state.schema":["required"]},"settings":["warn_score"]}"#).unwrap();
    assert_eq!(f.report(&[]), expected);
    assert!(f.run(&[], 0).contains("orders.state.categorical_drift"));
}

#[test]
fn status_example_matches_documentation() {
    let f = Fixture::new(
        "example",
        include_str!("../examples/status-drift.json"),
        include_str!("../examples/status-revised.json"),
    );
    let expected = parse(r#"{"dataset":"orders","added":["orders.status.allowed_values"],
        "removed":[],"changed":{"orders.status.categorical_drift":["fail"]},"settings":[]}"#).unwrap();
    assert_eq!(f.report(&[]), expected);
}

#[test]
fn changes_use_engine_rule_ids_and_escape_text_identifiers() {
    let old = r#"{"dataset":"orders","reference_time":"2026-12-20T12:00:00Z",
        "columns":[{"name":"ts","type":"timestamp","max_age_hours":5},
            {"name":"id\nlabel","type":"integer","min":1},
            {"name":"code","pattern":"private-value","severity":"minor"}]}"#;
    let after = old.replace("12:00", "13:00").replace("hours\":5", "hours\":6")
        .replace("integer", "number").replace("private-value", "private-other")
        .replace("minor", "critical");
    let f = Fixture::new("fields", old, &after);
    let expected = parse(r#"{"dataset":"orders","added":[],"removed":[],"changed":{
        "orders.code.not_null":["severity"],
        "orders.code.pattern":["pattern","severity"],
        "orders.id\nlabel.range":["type"],
        "orders.id\nlabel.type":["type"],
        "orders.ts.freshness":["max_age_hours"]},"settings":["reference_time"]}"#).unwrap();
    assert_eq!(f.report(&[]), expected);
    let text = f.run(&[], 0);
    assert!(text.contains(r"orders.id\nlabel.type"));
    assert!(!text.contains("id\nlabel"));
}

#[test]
fn adding_and_removing_checks_matches_the_rule_engine() {
    use qualityledger::config::parse_config;
    use qualityledger::rules::run_rules;
    use qualityledger::table::{load, Format};
    use std::collections::BTreeSet;

    let old = r#"{"dataset":"orders","columns":[{"name":"id"}]}"#;
    let new = r#"{"dataset":"orders","reference_time":"2026-12-20","columns":[
        {"name":"id"},
        {"name":"amount","type":"number","min":0,
         "drift":{"baseline":[1,2,3,4,5,6,7,8,9,10]}},
        {"name":"status","type":"string","unique":true,"pattern":"a+",
         "allowed_values":["a"],"references":["a"],
         "categorical_drift":{"baseline":{"a":10},"warn":0.1,"fail":0.2}},
        {"name":"date","type":"date","max_age_hours":48}
    ]}"#;
    let table = load("orders", Format::Csv, "id,amount,status,date\n1,2,a,2026-12-19\n").unwrap();
    let ids = |contract| {
        run_rules(&table, &parse_config(contract).unwrap()).into_iter()
            .map(|result| result.id).collect::<BTreeSet<_>>()
    };
    let added: Vec<_> = ids(new).difference(&ids(old)).cloned().collect();
    let expected = Value::Array(added.into_iter().map(Value::Text).collect());
    let forward = Fixture::new("forward", old, new).report(&[]);
    let reverse = Fixture::new("reverse", new, old).report(&[]);
    assert_eq!(forward.get("added"), Some(&expected));
    assert_eq!(reverse.get("removed"), Some(&expected));
}
