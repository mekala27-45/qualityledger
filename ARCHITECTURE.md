# Architecture notes

## Shape of a run

```
data file ──> table ──┐
                      ├──> rules ──> results ──> score card
contract ───> config ─┘        │            ├──> quarantine (redacted)
                               │            ├──> history entry + trend
                               └────────────┴──> report md / html / json
```

Ingestion and contract parsing are separate refusal points. Structural
data problems (ragged rows, duplicate headers, malformed JSON lines)
refuse the load. Contract problems refuse with every issue listed.
Only after both pass does the rule engine run, so a report always
means the checks actually executed.

## Decisions

**Cells stay text until rules interpret them.** A value that does not
parse as its declared type is a finding with a row number, not a load
error. This keeps one bad cell from hiding every other result in the
file.

**Rule identifiers derive from the contract.** `orders.amount.range`
is stable across runs as long as the contract names stay stable, which
is what makes history trends and per rule comparisons meaningful.

**Missing required column short circuits.** When a required column is
absent, only the schema rule fails for that column. Reporting type,
null, and range failures for a column that does not exist would bury
the one root cause under noise.

**Score deductions scale with failure rate.** A flat weight per failed
rule makes two duplicate identifiers in 240 rows cost the same as a
column that is entirely wrong. The deduction is the severity weight
times `0.35 + 0.65 * sqrt(failure_rate)`: any failure costs a real
share, total failure costs the full weight, and the curve is steepest
where it matters most, at low rates. Table level failures such as
drift, staleness, and a missing column count every checked row as
failed, so they deduct at full weight.

**Critical failure blocks a pass verdict.** Score bands alone would
let a dataset with a broken primary key pass on the strength of many
minor checks. The verdict checks critical failures first.

**Quarantine masks cell values.** The source team can use row numbers
and SHA-256 fingerprint prefixes to locate affected records. Previews
hide the first character when it would reveal the entire value.
Fingerprints remain linkable, so restrict access to the reports.

**Drift reports both statistics.** Population stability index reacts
to share movement across baseline deciles; Kolmogorov Smirnov reacts
to the largest single gap between distribution curves. Reporting both
with warn and fail lines keeps borderline calls auditable instead of
hiding them behind one number.

**History is append only JSON lines.** One line per run, no database,
diffable in version control, and the trend is a pure function of the
file. Run identifiers hash the run facts, so duplicate appends of the
same input are recognisable. A run ID is a summary, so different
inputs can share it. Rule history keeps each occurrence in file order.

**Rule tracking is optional.** A tracked run adds a map keyed by exact
rule ID. The writer takes deductions from the scorecard and records
only aggregate counts, status, severity and points. The CLI checks
both formats before appending. An absent map and a missing key carry
different meanings. Neither supplies a zero or a pass. The integration
test replays seven synthetic batches and checks the published JSON
lines and offline page against the CLI.

**Zero external crates.** The JSON parser, delimited reader, pattern
engine, statistics, civil date conversion, and SHA-256 are small,
tested, and in tree. Builds work offline and the whole dependency
surface is the Rust standard library.

## Failure handling

- Exit 2: usage error, unreadable file, refused data, refused config.
- Exit 1: fail verdict, or an evaluation gate missed.
- Exit 0: pass or warn verdict. A warn still prints every non passing
  rule, so a pipeline can gate on exit code and a human can read why.

## Testing

Unit tests sit with each module. Integration tests run the example
files end to end across CSV, TSV, and JSON lines, and check history
trend behaviour. Property tests generate inputs with a seeded linear
congruential generator and assert invariants: score never rises when
defects are added, drift statistics stay in bounds and floor at zero
for identical samples, full pattern matches imply search matches,
fingerprints are stable and distinct, quarantine rows are sorted and
unique. The planted defect evaluation is the acceptance gate and runs
in continuous integration.
