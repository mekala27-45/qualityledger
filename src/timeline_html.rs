//! A self-contained ledger of one rule in history-file order.

use crate::json::html_escape;
use crate::rule_history::Timeline;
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
  .points{grid-column:2}
}
@media print{body{background:white}main{width:100%;margin:0}.track{print-color-adjust:exact}}
"#;

pub fn render(timeline: &Timeline) -> String {
    let rule = html_escape(&timeline.rule);
    let dataset = html_escape(&timeline.dataset);
    let runs = timeline.runs.len();
    let results = timeline.runs.iter().filter_map(|run| run.result.as_ref());
    let evaluated = results.clone().count();
    let peak = results.map(|r| r.deduction).fold(0.0, f64::max);
    let mut out = format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{rule} · {dataset} | QualityLedger</title>
<style>{STYLE}</style></head><body><main>
<header><b>QualityLedger</b><small>Rule history</small></header>
<p class="dataset"><small>Dataset</small> &nbsp; <bdi>{dataset}</bdi></p>
<h1><bdi>{rule}</bdi></h1>
<div class="summary"><b>Evaluated in {evaluated} of {runs} runs</b>
<span>Append order · Earliest entry first</span></div>"#
    );
    if runs == 0 {
        out.push_str("<p>No runs recorded for this dataset.</p></main></body></html>\n");
        return out;
    }
    out.push_str(r#"<ol role="list" aria-label="Runs in append order">"#);
    for (index, run) in timeline.runs.iter().enumerate() {
        let time = if run.reference_time.is_empty() {
            "No reference time".to_owned()
        } else {
            html_escape(&run.reference_time)
        };
        write!(
            out,
            r#"<li><div class="no">{:02}</div><h2><bdi>{}</bdi><span>{time}</span></h2>"#,
            index + 1,
            html_escape(&run.run_id)
        )
        .unwrap();
        if let Some(result) = &run.result {
            let width = if peak > 0.0 {
                100.0 * (result.deduction / peak)
            } else {
                0.0
            };
            let status = html_escape(&result.status);
            write!(
                out,
                r#"<div class="rule {status}"><small>Rule · {}</small><br><strong>{status}</strong>
<span>{} checked · {} failed</span></div>
<div class="points {status}"><div class="label">Points deducted</div><strong>{:.2}</strong>
<div class="track" aria-hidden="true"><i style="width:{width:.3}%"></i></div></div>"#,
                html_escape(&result.severity),
                result.checked,
                result.failed,
                result.deduction
            )
            .unwrap();
        } else {
            let label = match run.state {
                "not_recorded" => "Not recorded",
                "not_evaluated" => "Not evaluated",
                _ => "Unavailable",
            };
            write!(
                out,
                r#"<div class="rule gap"><small>Rule</small><br><strong>{label}</strong></div>
<div class="points gap"><div class="label">Points deducted</div>Unknown
<div class="track" aria-hidden="true"></div></div>"#
            )
            .unwrap();
        }
        write!(
            out,
            r#"<div class="score"><div class="label">Dataset score</div>
<strong>{:.2}</strong> · {}</div></li>"#,
            run.score,
            html_escape(&run.verdict)
        )
        .unwrap();
    }
    out.push_str("</ol><footer>");
    if peak > 0.0 {
        write!(out, "<p>Bars compare deductions on a scale from 0 to {peak:.2} points.</p>").unwrap();
    }
    out.push_str(
        "<p>Hatching marks missing evidence. Not recorded means the run lacks rule history. \
         Not evaluated means the run has rule history but no result for this rule. \
         Neither counts as a pass.</p></footer></main></body></html>\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule_history::{Observation, Run};

    #[test]
    fn gaps_stay_in_order_and_do_not_count_as_passes() {
        let mut runs = Vec::new();
        for state in ["not_recorded", "evaluated", "not_evaluated"] {
            runs.push(Run {
                run_id: "<script>".into(),
                reference_time: String::new(),
                score: 100.0,
                verdict: "pass".into(),
                state,
                result: (state == "evaluated").then_some(Observation {
                    severity: "minor".into(),
                    status: "pass".into(),
                    checked: 1,
                    failed: 0,
                    deduction: 0.0,
                }),
            });
        }
        let page = render(&Timeline {
            dataset: "orders & returns".into(),
            rule: "count".into(),
            runs,
        });
        assert!(page.contains("Evaluated in 1 of 3 runs"));
        assert!(page.contains("orders &amp; returns") && page.contains("&lt;script&gt;"));
        assert!(!page.contains("<script>") && !page.contains("NaN"));
        let checked = page.find("1 checked").unwrap();
        assert!(page.find("Not recorded").unwrap() < checked);
        assert!(page.find("Not evaluated").unwrap() > checked);
        assert_eq!(page.matches("Unknown").count(), 2);
    }
}
