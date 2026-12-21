# qualityledger

Data quality checker in Rust. A JSON contract declares what a dataset
must look like, and qualityledger checks every rule, scores the result
by severity, quarantines failing rows without exposing raw values, and
keeps a score history so quality trends and regressions stay visible.

Live demo: https://mekala27-45.github.io/qualityledger/

## Why this exists

Pipelines usually fail quietly: a column disappears, a status value
changes spelling, amounts drift after an upstream release, timestamps
go stale over a weekend. By the time a dashboard looks wrong, the bad
rows are already in every downstream table. Run qualityledger before
loading the batch to see which checks failed, how each one changed
the score and which rows need attention.

## Checks

Each column in the contract can declare any combination of:

- Schema: required column present. A missing column fails once and its
  other checks are skipped, since they would all fail for one reason.
- Type: integer, number, boolean, date, timestamp, or string.
- Nulls: maximum null rate, with an optional watch line that warns
  before the limit breaks.
- Uniqueness: duplicate occurrences beyond the first are quarantined.
- Range: numeric minimum and maximum.
- Pattern: regular expression, full match. The pattern engine is
  built in and supports classes, groups, alternation, and bounded
  quantifiers, with a step budget so hostile patterns end cleanly.
- Allowed values: closed sets such as order statuses.
- Referential: every value must resolve against a reference key set.
- Freshness: newest timestamp age against a reference time, plus
  future dated rows flagged as defects.
- Drift: population stability index and two sample Kolmogorov Smirnov
  statistic against a baseline sample, with warn and fail lines.

Table level checks cover minimum row count. Input formats are CSV,
TSV, and JSON lines. CSV and TSV accept LF, CRLF and CR record endings.
Inside a quoted field, line endings are preserved and two double quotes
represent one literal quote. A quote must open at the start of a field.
Only a separator, a record ending or the end of input may follow its
closing quote. Malformed quoting, ragged rows and duplicate headers stop
the check with a physical line number before any history or report is written.

## Score and verdict

The score starts at 100. A failed rule removes a share of its severity
weight (critical 25, major 12, minor 5) that grows with the failure
rate, from 35 percent of the weight for any failure to the full weight
when every checked row fails. Warnings remove half. The verdict is
fail when any critical rule fails or the score drops below the warn
line, warn when anything failed or warned below the pass line, and
pass only when every rule passes at or above the pass line. Every
deduction is listed in the report, so the score can be recomputed by
hand from the rule table.

## Quarantine

Rows that fail row level rules are quarantined with their data row
number, the rule identifiers that caught them, and for every cell a
SHA-256 fingerprint prefix plus a masked preview. Single-character
values show only their length. Longer values show the first character
and length. Treat reports as sensitive because fingerprints link
repeated values across runs.

## History

With `--history`, each run appends one JSON line: run identifier,
dataset, reference time, rows, score, verdict, failed rules, and
quarantined row count. The trend view reports run count, mean, range,
change from the previous run, and flags a regression when the score
drops by 5 points or more. History uses scores rounded to hundredths
in memory and on disk. A drop from 68.02 to 63.02 counts as a regression,
while a drop to 63.03 does not. The quality verdict still uses the
unrounded score. The CLI checks existing entries before
appending. If a read or parse fails, it exits with code 2 and leaves
the previous bytes intact.

### Follow one rule across runs

[Open the seven-run example](https://mekala27-45.github.io/qualityledger/rule-history.html).
In the fourth synthetic batch, 25 of 100 orders have no amount. The
dataset still scores 91.90. In the fifth, the entire column is missing,
so the schema check fails and the null check cannot run.

```sh
cargo run -- history examples/rule-history.jsonl orders --rule orders.amount.not_null
cargo run -- history examples/rule-history.jsonl orders --rule orders.amount.not_null --json
cargo run -- history examples/rule-history.jsonl orders --rule orders.amount.not_null --html > rule.html
```

For your own batches, add `--track-rules` to a check with `--history`.
For example, `cargo run -- check batch.csv contract.json --history runs.jsonl --track-rules`.
Use an exact rule ID from the report. The plain text, JSON and offline
HTML views retain append order, including repeated run IDs. A lookup
without a single observed result exits with code 2.

- `evaluated` includes status, severity, checked and failed counts, and
  the rule's point deduction. For `row_count`, failed means the shortfall.
- `not_recorded` means the entry has no rule details.
- `not_evaluated` means the entry has details but this rule is absent.
  The contract may have changed or a prerequisite may have failed.

Both gaps have a null result in JSON. Compare thresholds and severity
before interpreting changes across contracts. The optional `rule_results`
field contains aggregates and rule IDs, which reveal column names.
It excludes cell values, messages, row numbers and quarantine previews.
Omit the flag to keep the original ledger format.

## Usage

```bash
cargo run -- demo
cargo run -- eval
cargo run -- validate examples/rules.json
cargo run -- check examples/orders.csv examples/rules.json --out reports --history history.jsonl
cargo run -- history history.jsonl orders
```

Exit codes: 0 for pass or warn, 1 for a fail verdict or failed
evaluation gate, 2 for usage errors, unreadable input, or a refused
config. Invalid configuration is refused with every problem listed at
once, never partially applied.

Reports export as Markdown, HTML with no scripts, and JSON, plus a
separate quarantine JSON file.

## Contract example

```json
{
  "dataset": "orders",
  "reference_time": "2026-12-20T12:00:00Z",
  "min_rows": 100,
  "columns": [
    {"name": "order_id", "type": "string", "unique": true,
     "pattern": "ORD-\\d+", "severity": "critical"},
    {"name": "amount", "type": "number", "min": 0, "severity": "critical",
     "drift": {"baseline": [12, 17, 20, 25, 29, 31, 37, 42, 48, 55.5],
               "psi_fail": 0.25, "ks_fail": 0.2}},
    {"name": "ordered_at", "type": "timestamp", "max_age_hours": 48}
  ]
}
```

The full working example with a drift baseline and reference keys is
in `examples/rules.json`, with sample data in `examples/orders.csv`
and `examples/orders.jsonl`. The example data carries five planted
defects, so the check run fails with five quarantined rows.

## Architecture

Standard library only, zero external crates. The JSON parser, delimited
text reader, pattern engine, statistics, date handling, and SHA-256
are implemented in tree so builds are reproducible offline.

- `src/table.rs` ingestion for CSV, TSV, and JSON lines
- `src/config.rs` contract parsing and validation with full refusal
- `src/rules.rs` rule engine, one result per declared check
- `src/stats.rs` population stability index and Kolmogorov Smirnov
- `src/score.rs` severity weighted score, grade, and verdict
- `src/quarantine.rs` redacted failing rows
- `src/history.rs` append only score ledger and trend
- `src/rule_history.rs` optional rule aggregates and exact rule lookup
- `src/timeline_html.rs` offline HTML view for a single rule
- `src/report.rs` Markdown, HTML, and JSON export
- `src/eval.rs` planted defect evaluation with exact expectations
- `src/pattern.rs`, `src/json.rs`, `src/datetime.rs`, `src/hash.rs`
  supporting engines

Design notes and tradeoffs are in `ARCHITECTURE.md`.

## Evaluation

`cargo run -- eval` builds a 240 row orders table by fixed formula,
plants 31 defective rows across eight defect kinds at known positions,
and requires exact failing counts per rule, the exact quarantine row
set, defect precision and recall of 1.000, a clean table scoring 100,
a shifted amount distribution failing drift, a stale table failing
freshness, and a broken config being refused. The same gates run in
continuous integration next to the test suite.

## Limits

- Tables load fully into memory. This is a batch gate for files and
  extracts, not a streaming monitor.
- JSON numbers use 64-bit floating point. Store identifiers as strings
  when their exact digits matter. A quoted empty field in CSV or TSV
  counts as a cell even when the file has only one column.
- Referential checks take an inline key set in the contract. Very
  large reference tables belong in a join upstream.
- Drift baselines are numeric samples in the contract, at least 10
  values. Categorical drift is covered indirectly through allowed
  values and referential checks.
- Timestamps use UTC with an optional trailing `Z`. Fractional seconds
  must contain one or more digits and are truncated to whole seconds.
  Convert numeric offsets to UTC before loading the file. For example,
  `12:00:00.500+0530` becomes `06:30:00.500Z`. An invalid timestamp
  fails the type check and cannot make a stale batch appear fresh.
- The pattern engine covers the syntax rule contracts need. Lookahead,
  backreferences, and lazy quantifier semantics are out of scope.

## Roadmap

- Reference keys loaded from a second data file.
- Categorical drift with chi square distance per column.
- Contract diffing between runs to show which checks changed.
