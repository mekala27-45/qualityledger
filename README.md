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
- Numeric drift compares a batch with its baseline using the population stability
  index (PSI) and the two-sample Kolmogorov-Smirnov statistic (KS).
  Thresholds are inclusive. By default, a KS gap of exactly 0.10 triggers
  a warning and a gap of 0.20 fails the rule. The checker counts tied
  values together and divides once after finding the largest gap.
- Categorical drift checks how the share of each label in a string column
  changed, including labels that appeared or disappeared.

JSON uses scientific notation for nonzero numbers with magnitude below
0.000001. Markdown uses it for metrics below 0.0001 in magnitude or at
least 1e15 in magnitude. For example, a drift report with a mean of zero
and a population standard deviation of 1e-200 shows `current_mean 0.0000`
and `current_std 1e-200` in Markdown.

Table level checks cover minimum row count. Input formats are CSV,
TSV, and JSON lines. CSV and TSV accept LF, CRLF and CR record endings.
Inside a quoted field, line endings are preserved and two double quotes
represent one literal quote. A quote must open at the start of a field.
Only a separator, a record ending or the end of input may follow its
closing quote. Malformed quoting, ragged rows and duplicate headers stop
the check with a physical line number before any history or report is written.

For JSON Lines, a plain integer in a top-level field keeps its exact digits
and sign. The IDs `9007199254740992` and `9007199254740993` remain distinct
for uniqueness and reference checks, just as in CSV. These checks compare
text, so `-0` and `0` are distinct keys. Use strings for identifiers with
leading zeros. Decimal and exponent forms still use floating-point conversion.

Integer ranges compare each signed 64-bit cell directly with the inclusive
limits. With a maximum of `9007199254740992`, the next integer fails
even though both values round to the same floating-point number.
Fractional limits round inward for an integer column. A malformed integer
is reported by the type rule.

Contract limits are stored as 64-bit floats. A plain integer literal for
an integer column's `min` or `max` must be exactly representable or
validation fails. Decimal and exponent notation and `number` columns
retain floating-point semantics.

## Check a change in order status

A feed can use the right status codes while the fraction of orders marked
paid drops from 80% to one third. The [example contract](examples/status-drift.json)
compares the current batch with 80 paid, 10 shipped and 10 pending orders.

```sh
cargo run -- check examples/orders.csv examples/status-drift.json --history status.jsonl --out reports
cargo run -- history status.jsonl orders --rule orders.status.categorical_drift --html > status.html
```

The first command intentionally exits with code 1. The 30 orders include
10 paid, 10 shipped, 9 pending and 1 previously unseen status. The distance
is about 0.225566, above the critical rule's 0.20 failure threshold.
Open `status.html` to see the measurement. A shift applies to the whole
batch, so this rule alone quarantines no rows. Use `allowed_values` to
flag individual unknown codes.

- Set `type` to `string`. Supply a `categorical_drift.baseline` object with
  positive integer counts totaling 10 to 9,007,199,254,740,991. Labels
  are case sensitive and trimmed on both sides. Blank, null and duplicate
  baseline labels are rejected.
- Set both thresholds with `0 < warn < fail <= 1`. Each threshold includes
  equality. The rule inherits column severity unless you override it.
  Fewer than 10 non-null current values give a warning without a distance.
- For baseline shares `p` and current shares `q`, the symmetric chi-square
  distance is `0.5 * sum((p - q)^2 / (p + q))` over all observed labels.
  Identical proportions give 0 and disjoint sets give 1. Choose thresholds
  from typical variation in your own batches. This distance is not a p-value.
  The rule compares the unrounded distance and stores only aggregate
  measurements in history.

Existing JSON contracts work unchanged. Rust callers constructing
`ColumnSpec` directly can set `categorical_drift: None` to omit this check.

## Score and verdict

The score starts at 100. A failed rule removes a share of its severity
weight (critical 25, major 12, minor 5) that grows with the failure
rate, from 35 percent of the weight for any failure to the full weight
when every checked row fails. Warnings remove half. The verdict is
fail when any critical rule fails or the score drops below the warn
line, warn when anything failed or warned below the pass line, and
pass only when every rule passes at or above the pass line. Every
deduction is listed in the report, so the score can be recomputed by
hand from the rule table. Reordering checks leaves the score and verdict
unchanged. The report lists deductions in the order the checks ran.

For the row count rule, `checked` counts rows present and `failed`
counts rows missing from the required minimum. The failure rate is
the shortfall divided by the number present, capped at 1. An empty
batch has a rate of 1 when rows are required and 0 when `min_rows`
is zero. Missing rows never create quarantine entries.

## Quarantine

Rows that fail row level rules are quarantined with their data row
number, the rule identifiers that caught them, and for every cell a
SHA-256 fingerprint prefix plus a masked preview. Single-character
values show only their length. Longer values show the first character
and length. Treat reports as sensitive because fingerprints link
repeated values across runs.

## History

With `--history`, each run appends one JSON line with the run identifier,
dataset, reference time, rows, score, verdict, failed rules, quarantined
row count and an aggregate for each check. The trend view reports run count, mean, range,
change from the previous run, and flags a regression when the score
drops by 5 points or more. History uses scores rounded to hundredths
in memory and on disk. A drop from 68.02 to 63.02 counts as a regression,
while a drop to 63.03 does not. The quality verdict still uses the
unrounded score. The CLI checks existing entries before
appending. If a read or parse fails, it exits with code 2 and leaves
the previous bytes intact.

Before writing history or reports, `check` rejects output paths that
overlap an input, a reference file or another output. This includes
existing hard links on Unix and Windows. If Windows cannot identify
an existing file during this comparison, the command stops with code 2.
Keep these paths stable during the run. The check happens before writing
and cannot prevent another process from replacing a path afterward.

### Follow a single rule

A batch can still score 100 when the fraction of missing discounts
climbs from 2% to 12%. Both rates are below the sample contract's 15%
warning threshold. Use the rule ID from a report to see each observation
in file order, including repeated runs.

```bash
cargo run -- history history.jsonl orders --rule orders.discount.not_null
cargo run -- history history.jsonl orders --rule orders.amount.drift --json
```

Each entry in `rule_results` stores the status, checked and failed counts,
and selected measurements when available. These include null rate, the age
in hours of the newest valid timestamp, future row count, PSI, KS and
categorical chi-square distance.
Cell values, row numbers and previews stay out of history. A row count
failure measures the shortfall. A drift check can warn with zero failures
when fewer than ten usable observations are available.

The JSON view returns `dataset`, `rule` and a `runs` array. Each run includes
its ID, reference time, dataset score and verdict, rule status, counts
and metrics. Older entries still
show a failure if they list the rule in `failed_rules`. Otherwise they
show `unrecorded`. A newer entry that skipped a check shows
`not_evaluated`. Unavailable counts are JSON null. A rule with no recorded
observations exits with code 2. To investigate a changed threshold,
[compare the contracts](#compare-two-contracts) saved for the two runs.

### Inspect a rule offline

[Open the sample report](https://mekala27-45.github.io/qualityledger/rule-history.html)
or generate it locally. The HTML needs no scripts or network access.

```sh
cargo run -- history examples/rule-history.jsonl orders --rule orders.amount.not_null --html > rule.html
```

These seven synthetic batches include an older summary, a warning,
two failed null checks, a missing column and a recovery. In batch four,
25 of 100 orders lack an amount even though the dataset scores 91.90.
In batch five the column itself is missing, so the null check never
runs. The report leaves that measurement blank. An older summary can
still prove a failure even when it lacks the counts.

The sample warns above 4% missing and fails above 12%. Batch three
has 9 missing amounts in 100 rows, so the rule warns. The engine keeps
that count in the JSON `failed` field for scoring. Use the rule status
to distinguish a warning from a failure. A passing batch can still
have a positive null rate and a zero `failed` count.

## Compare two contracts

A score can drop after someone tightens a check. Keep the contract and
lookup files used for each run. History stores results, so it cannot
reconstruct those inputs on its own.

```sh
cargo run -- diff examples/status-drift.json examples/status-revised.json --json
```

The revised contract adds an allowed-values check and lowers the failure
threshold on the existing drift rule. The report identifies both changes.

```json
{
  "dataset": "orders",
  "added": ["orders.status.allowed_values"],
  "removed": [],
  "changed": {"orders.status.categorical_drift": ["fail"]},
  "settings": []
}
```

Omit `--json` for a text summary. Bind lookup tables independently with
`--old-reference NAME FILE` and `--new-reference NAME FILE`, repeating
each flag for additional sources. For example, to check the effect of
refreshing a lookup while keeping the same contract, run

```sh
cargo run -- diff examples/customer-check.json examples/customer-check.json \
  --old-reference customers before.csv --new-reference customers after.csv
```

The comparison uses validated defaults, reports sorted rule IDs and field
names, and excludes values and lookup keys. Reordering columns, lookup
rows or allowed values leaves the report unchanged. A numeric baseline
keeps repeated observations even though their order is ignored. Pattern
changes compare the pattern text. Global score limits, null tokens and
reference time appear under `settings`.

A valid comparison exits with code 0 even if rules changed. Invalid inputs,
unresolved references and different dataset names exit with code 2
without writing a report. The command reads both snapshots without
modifying history or either input.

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

### Check customer IDs against another file

The [customer contract](examples/customer-check.json) checks the orders
against a separate [customer list](examples/customers.csv). Run both
commands from the repository root.

```sh
cargo run -- validate examples/customer-check.json --reference customers examples/customers.csv
cargo run -- check examples/orders.csv examples/customer-check.json --reference customers examples/customers.csv --out reports
```

Validation passes. The check exits with code 1 because order row 22 is
the only one of 30 whose customer is missing from the list. The report
uses the same `orders.customer_id.referential` rule as an inline key set.

The contract declares `"references": {"source": "customers", "column": "id"}`.
Only the caller supplies a file path. Bind each source once with
`--reference NAME FILE`. A table can supply several columns. CSV, TSV,
JSON Lines and NDJSON use the same readers as the batch. Library callers
can pass a `BTreeMap<String, Table>` to
`config::parse_config_with_references` without reading files in the parser.

Keys match as case-sensitive text after trimming surrounding whitespace.
Repeated lookup keys count once. Use strings for IDs with leading zeros.
Batch nulls still follow the column's null rule. A missing, blank or
null lookup key invalidates the source, including a key matching the
contract's `null_tokens`. An empty lookup, unknown column, unused or
missing binding, or a mix of inline and external keys stops the command
with code 2 before reports or history are written.

Lookup rows stay out of reports and history. Quarantine still masks
the failing batch rows. Keep the lookup snapshot with the contract if
you need to reproduce a run. The history ID describes the run summary
and does not identify the lookup file.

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

The `min_rows` setting defaults to 1. Use a nonnegative whole number up to
9,007,199,254,740,991 on 64-bit systems or 4,294,967,295 on 32-bit systems.
These bounds keep both the minimum and any row shortfall exact in JSON
history. Both `validate` and `check` reject larger limits.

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
- `src/rule_history.rs` aggregate measurements and rule timelines
- `src/timeline_html.rs` standalone report for a single rule across runs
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
- Numeric drift needs at least 10 baseline values. Categorical drift uses
  one counter per distinct label. Use it for categories with repeat
  observations, and avoid high-cardinality identifiers.
- Timestamps use UTC with an optional trailing `Z`. Fractional seconds
  must contain one or more digits and are truncated to whole seconds.
  Convert numeric offsets to UTC before loading the file. For example,
  `12:00:00.500+0530` becomes `06:30:00.500Z`. An invalid timestamp
  fails the type check and cannot make a stale batch appear fresh.
- The pattern engine covers the syntax rule contracts need. Lookahead,
  backreferences, and lazy quantifier semantics are out of scope.
