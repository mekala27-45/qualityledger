//! Compare validated contracts. Only rule IDs and field names leave this module.
use super::{load_config, Options};
use qualityledger::config::Config;
use qualityledger::json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;

// Compare the actual parsed values. Formatting numbers for reports would
// erase small changes, and serializing the fields would expose lookup data.
#[derive(PartialEq)]
enum Field<'a> {
    Text(&'a str),
    Flag(bool),
    Count(usize),
    Limit(Option<f64>),
    Keys(BTreeSet<&'a str>),
    Sample(Vec<f64>),
    Histogram(&'a BTreeMap<String, u64>),
}

type Fields<'a> = BTreeMap<&'static str, Field<'a>>;

fn keys(values: &[String]) -> BTreeSet<&str> {
    values.iter().map(String::as_str).collect()
}

fn rules<'a>(config: &'a Config) -> BTreeMap<String, Fields<'a>> {
    use Field::*;
    let mut rules = BTreeMap::new();
    rules.insert(
        format!("{}.row_count", config.dataset),
        Fields::from([("min_rows", Count(config.min_rows))]),
    );
    for col in &config.columns {
        let prefix = format!("{}.{}", config.dataset, col.name);
        let mut add = |kind: &str, fields: Fields<'a>| {
            rules.insert(format!("{prefix}.{kind}"), fields);
        };
        let severity = || ("severity", Text(col.severity.name()));
        add("schema", Fields::from([("required", Flag(col.required))]));
        add("not_null", Fields::from([
            severity(),
            ("max_null_rate", Limit(Some(col.max_null_rate))),
            ("warn_null_rate", Limit(col.warn_null_rate)),
        ]));
        if let Some(kind) = col.column_type {
            add("type", Fields::from([severity(), ("type", Text(kind.name()))]));
            if col.min.is_some() || col.max.is_some() {
                add("range", Fields::from([
                    severity(), ("type", Text(kind.name())),
                    ("min", Limit(col.min)), ("max", Limit(col.max)),
                ]));
            }
        }
        if col.unique {
            add("unique", Fields::from([severity()]));
        }
        if let Some(pattern) = &col.pattern {
            add("pattern", Fields::from([severity(), ("pattern", Text(pattern.source()))]));
        }
        if let Some(values) = &col.allowed_values {
            add("allowed_values", Fields::from([severity(), ("allowed_values", Keys(keys(values)))]));
        }
        if let Some(values) = &col.references {
            add("referential", Fields::from([severity(), ("references", Keys(keys(values)))]));
        }
        if let Some(hours) = col.max_age_hours {
            add("freshness", Fields::from([severity(), ("max_age_hours", Limit(Some(hours)))]));
        }
        if let Some(drift) = &col.drift {
            let mut sample = drift.baseline.clone();
            sample.sort_by(f64::total_cmp);
            add("drift", Fields::from([
                ("severity", Text(drift.severity.name())),
                ("baseline", Sample(sample)),
                ("psi_warn", Limit(Some(drift.psi_warn))),
                ("psi_fail", Limit(Some(drift.psi_fail))),
                ("ks_warn", Limit(Some(drift.ks_warn))),
                ("ks_fail", Limit(Some(drift.ks_fail))),
            ]));
        }
        if let Some(drift) = &col.categorical_drift {
            add("categorical_drift", Fields::from([
                ("severity", Text(drift.severity.name())),
                ("baseline", Histogram(&drift.baseline)),
                ("warn", Limit(Some(drift.warn))),
                ("fail", Limit(Some(drift.fail))),
            ]));
        }
    }
    rules
}

#[derive(Default)]
struct Changes {
    added: Vec<String>,
    removed: Vec<String>,
    changed: BTreeMap<String, Vec<&'static str>>,
    settings: Vec<&'static str>,
}

fn compare(old: &Config, new: &Config) -> Changes {
    let mut diff = Changes::default();
    for (name, changed) in [
        ("null_tokens", keys(&old.null_tokens) != keys(&new.null_tokens)),
        ("pass_score", old.pass_score != new.pass_score),
        ("reference_time", old.reference_time != new.reference_time),
        ("warn_score", old.warn_score != new.warn_score),
    ] {
        if changed {
            diff.settings.push(name);
        }
    }
    let mut before = rules(old);
    for (id, fields) in rules(new) {
        let Some(prior) = before.remove(&id) else {
            diff.added.push(id);
            continue;
        };
        let names: BTreeSet<_> = prior.keys().chain(fields.keys()).copied().collect();
        let changed: Vec<_> = names.into_iter()
            .filter(|name| prior.get(name) != fields.get(name))
            .collect();
        if !changed.is_empty() {
            diff.changed.insert(id, changed);
        }
    }
    diff.removed.extend(before.into_keys());
    diff
}

fn strings(items: &[impl AsRef<str>]) -> Value {
    Value::Array(items.iter().map(|s| Value::Text(s.as_ref().into())).collect())
}

impl Changes {
    fn json(&self, dataset: &str) -> Value {
        let changed = self.changed.iter()
            .map(|(rule, fields)| (rule.clone(), strings(fields)))
            .collect();
        Value::Object(vec![
            ("dataset".into(), Value::Text(dataset.into())),
            ("added".into(), strings(&self.added)),
            ("removed".into(), strings(&self.removed)),
            ("changed".into(), Value::Object(changed)),
            ("settings".into(), strings(&self.settings)),
        ])
    }

    fn print(&self, dataset: &str) {
        println!("{dataset:?}  {} added, {} removed, {} changed, {} settings",
            self.added.len(), self.removed.len(), self.changed.len(), self.settings.len());
        for id in &self.added {
            println!("Added   {id:?}");
        }
        for id in &self.removed {
            println!("Removed {id:?}");
        }
        for (id, fields) in &self.changed {
            println!("Changed {id:?}  {}", fields.join(", "));
        }
        if !self.settings.is_empty() {
            println!("Dataset settings  {}", self.settings.join(", "));
        }
    }
}

const USAGE: &str = "usage: qualityledger diff OLD NEW [--old-reference NAME FILE]... [--new-reference NAME FILE]... [--json]";

fn run(args: &[String]) -> Result<(), ExitCode> {
    let invalid = || {
        eprintln!("{USAGE}");
        ExitCode::from(2)
    };
    let [old_path, new_path, flags @ ..] = args else {
        return Err(invalid());
    };
    let mut old_options = Options::default();
    let mut new_options = Options::default();
    let mut json = false;
    let mut args = flags.iter().map(String::as_str);
    while let Some(flag) = args.next() {
        let options = match flag {
            "--json" if !json => {
                json = true;
                continue;
            }
            "--old-reference" => &mut old_options,
            "--new-reference" => &mut new_options,
            _ => return Err(invalid()),
        };
        let mut next = || args.next().filter(|s| !s.trim().is_empty() && !s.starts_with("--"));
        let name = next().ok_or_else(invalid)?;
        let file = next().ok_or_else(invalid)?;
        if options.references.insert(name, file).is_some() {
            eprintln!("duplicate reference binding for {flag}");
            return Err(ExitCode::from(2));
        }
    }
    let old = load_config(old_path, &old_options)?;
    let new = load_config(new_path, &new_options)?;
    if old.dataset != new.dataset {
        eprintln!("cannot compare contracts for different datasets");
        return Err(ExitCode::from(2));
    }
    let diff = compare(&old, &new);
    if json {
        print!("{}", diff.json(&old.dataset).to_pretty());
    } else {
        diff.print(&old.dataset);
    }
    Ok(())
}

pub(super) fn command(args: &[String]) -> ExitCode {
    run(args).err().unwrap_or(ExitCode::SUCCESS)
}
