//! A self-contained ledger of one rule in history-file order.

use qualityledger::json::{html_escape, Value};
use std::fmt::Write;

const STYLE: &str = r#"
*{box-sizing:border-box}
body{margin:0;color:#211f1c;background:#faf7ee;font:16px/1.5 system-ui,sans-serif;
  font-variant-numeric:tabular-nums;overflow-wrap:anywhere}
main{width:min(94%,70rem);margin:clamp(1rem,4vw,4rem) auto}
header,.summary{display:flex;flex-wrap:wrap;align-items:baseline;justify-content:space-between;gap:.5rem 2rem}
header{padding:.65rem 0;border-top:5px solid;border-bottom:1px solid;font:700 1.4rem Georgia,serif}
header b{border-left:.62rem solid #e7a528;padding-left:.55rem}
small,.label,.no{font:600 .75rem/1.45 ui-monospace,monospace;text-transform:uppercase;letter-spacing:.08em}
.dataset{margin:2.4rem 0 .45rem;color:#7c2436}
h1{margin:0;font:normal clamp(2rem,6vw,4.5rem)/1.08 Georgia,serif;letter-spacing:-.035em}
.summary{margin:1rem 0 2rem;color:#514c43}
ol{padding:0;list-style:none;border-block:2px solid #211f1c}
li{display:grid;grid-template-columns:2rem 1.3fr 1.3fr 1fr .75fr;gap:1rem;
  align-items:baseline;padding:1.25rem 0;break-inside:avoid}
li+li{border-top:1px solid #c6bfaf}
li>*{min-width:0}
.no,.label,footer,span{color:#5e594f}
.label,span{display:block}
span,footer{font-size:.875rem}
h2{font:600 1rem/1.5 ui-monospace,monospace;margin:0}
strong{font-size:1.125rem}
.pass{color:#275745;--fill:#397460}
.warn{color:#794600;--fill:#c67a00}
.fail{color:#922238;--fill:#922238}
.gap{color:#5e594f;font-style:italic}
.track{margin-top:.35rem;background:#e8e0cf;height:.6rem}
.track i{display:block;background:var(--fill,currentColor);height:100%}
.gap .track{background:repeating-linear-gradient(120deg,transparent 0 4px,#cdc5b6 4px 6px)}
footer{max-width:78ch}
@media(max-width:52rem){
  li{grid-template-columns:2rem 1fr 1fr;gap:.75rem}
  h2{grid-column:2/-1}
  .rule{grid-column:2}
  .score{grid-column:2/-1}
}
@media(max-width:28rem){
  main{width:90%}
  li{grid-template-columns:1.7rem 1fr;gap:.65rem}
  .metrics{grid-column:2}
}
@media print{body{background:white}main{width:100%;margin:0}.track{print-color-adjust:exact}}
"#;

// Only the validated output of rule_history::timeline reaches this renderer.
fn field(value: &Value, key: &str) -> String {
    html_escape(&value.get(key).unwrap().cell_text())
}

fn metrics(out: &mut String, values: &Value) {
    let items = values.as_object().unwrap();
    if items.is_empty() {
        out.push_str(r#"<span>No additional metrics</span>"#);
    }
    for (name, value) in items {
        // Counts include only failures outside the allowance. Plot the
        // observed rate, which can be positive even on a passing batch.
        if name == "null_rate" {
            let percent = 100.0 * value.as_f64().unwrap();
            write!(
                out,
                r#"<div class="label">Null rate</div><strong>{percent:.2}%</strong>
<div class="track" aria-hidden="true"><i style="width:{percent:.4}%"></i></div>"#
            ).unwrap();
        } else {
            let label = match name.as_str() {
                "newest_age_hours" => "Newest age (hours)",
                "future_rows" => "Future rows",
                "psi" => "PSI",
                "ks" => "KS",
                _ => "Value",
            };
            write!(
                out,
                r#"<div class="label">{label}</div><strong>{}</strong>"#,
                html_escape(&value.cell_text())
            ).unwrap();
        }
    }
}

pub(super) fn render(report: &Value) -> String {
    let rule = field(report, "rule");
    let dataset = field(report, "dataset");
    let runs = report.get("runs").unwrap().as_array().unwrap();
    let total = runs.len();
    let counted = runs.iter().filter(|r| r.get("checked") != Some(&Value::Null)).count();
    let mut out = format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{rule} · {dataset} | QualityLedger</title>
<style>{STYLE}</style></head><body><main>
<header><b>QualityLedger</b><small>Rule history</small></header>
<p class="dataset"><small>Dataset</small> &nbsp; <bdi>{dataset}</bdi></p>
<h1><bdi>{rule}</bdi></h1>
<div class="summary"><b>Counts available for {counted} of {total} runs</b>
<span>Append order · First entry at the top</span></div>"#
    );
    out.push_str(r#"<ol role="list" aria-label="Runs in append order">"#);
    for (index, run) in runs.iter().enumerate() {
        let mut time = field(run, "reference_time");
        if time.is_empty() {
            time = "No reference time".into();
        }
        write!(
            out,
            r#"<li><div class="no">{:02}</div><h2><bdi>{}</bdi><span>{time}</span></h2>"#,
            index + 1,
            field(run, "run_id")
        ).unwrap();
        let status = field(run, "status");
        if run.get("checked") == Some(&Value::Null) {
            let (class, label) = match status.as_str() {
                "fail" => ("fail", "Fail · counts unavailable"),
                "not_evaluated" => ("gap", "Not evaluated"),
                _ => ("gap", "Not recorded"),
            };
            write!(
                out,
                r#"<div class="rule {class}"><small>Rule</small><br><strong>{label}</strong></div>
<div class="metrics gap"><span>Measurement unavailable</span>
<div class="track" aria-hidden="true"></div></div>"#
            ).unwrap();
        } else {
            write!(
                out,
                r#"<div class="rule {status}"><small>Rule</small><br><strong>{status}</strong>
<span>{} checked · {} failed</span></div>
<div class="metrics {status}">"#,
                field(run, "checked"),
                field(run, "failed")
            ).unwrap();
            metrics(&mut out, run.get("metrics").unwrap());
            out.push_str("</div>");
        }
        write!(
            out,
            r#"<div class="score"><div class="label">Dataset score</div>
<strong>{:.2}</strong> · {}</div></li>"#,
            run.get("score").unwrap().as_f64().unwrap(),
            field(run, "verdict")
        ).unwrap();
    }
    out.push_str("</ol><footer>");
    if rule.ends_with(".not_null") {
        out.push_str("<p>Bars show the measured null rate from 0% to 100%. Values within the allowance do not count as failures.</p>");
    }
    out.push_str(
        "<p>Hatching marks missing measurements. An older summary can confirm a failure \
         without storing counts. Not recorded means the summary has no result for this rule. \
         Not evaluated means the batch has rule details but this check did not run.</p></footer></main></body></html>\n",
    );
    out
}
