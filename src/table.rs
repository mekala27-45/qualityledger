//! Table ingestion for comma separated, tab separated, and JSON lines
//! input. Every cell is kept as text; type interpretation happens in the
//! rule engine so a bad value becomes a finding instead of a load error.
//! Structural problems such as ragged rows or duplicate headers refuse
//! the load with the line number, because checks on a shifted table
//! would produce confident nonsense.

use crate::json::{self, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum Format {
    Csv,
    Tsv,
    JsonLines,
}

impl Format {
    pub fn from_path(path: &str) -> Option<Format> {
        let lower = path.to_lowercase();
        if lower.ends_with(".csv") {
            Some(Format::Csv)
        } else if lower.ends_with(".tsv") {
            Some(Format::Tsv)
        } else if lower.ends_with(".jsonl") || lower.ends_with(".ndjson") {
            Some(Format::JsonLines)
        } else {
            None
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Tsv => "tsv",
            Format::JsonLines => "jsonl",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Table {
    pub name: String,
    pub format: Format,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl Table {
    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c == name)
    }

    pub fn cell(&self, row: usize, column: usize) -> &str {
        &self.rows[row][column]
    }

    /// Values of one column in row order. Empty when the column is absent.
    pub fn column_values(&self, name: &str) -> Vec<&str> {
        match self.column_index(name) {
            Some(index) => self.rows.iter().map(|row| row[index].as_str()).collect(),
            None => Vec::new(),
        }
    }
}

pub fn load(name: &str, format: Format, text: &str) -> Result<Table, String> {
    match format {
        Format::Csv => load_delimited(name, format, text, ','),
        Format::Tsv => load_delimited(name, format, text, '\t'),
        Format::JsonLines => load_json_lines(name, text),
    }
}

fn check_header(columns: &[String]) -> Result<(), String> {
    if columns.is_empty() || columns.iter().all(|c| c.trim().is_empty()) {
        return Err("header row is empty".to_string());
    }
    for (i, column) in columns.iter().enumerate() {
        if column.trim().is_empty() {
            return Err(format!("header column {} is empty", i + 1));
        }
        if columns[..i].contains(column) {
            return Err(format!("duplicate header column {}", column));
        }
    }
    Ok(())
}

fn load_delimited(
    name: &str,
    format: Format,
    text: &str,
    delimiter: char,
) -> Result<Table, String> {
    let mut columns: Option<Vec<String>> = None;
    let mut rows = Vec::new();
    read_records(text, delimiter, |line, record| {
        if let Some(header) = &columns {
            if record.is_empty() {
                return Ok(()); // tolerate blank lines between records
            }
            if record.len() != header.len() {
                return Err(format!(
                    "line {} has {} fields, header has {}",
                    line,
                    record.len(),
                    header.len()
                ));
            }
            rows.push(record);
        } else {
            check_header(&record).map_err(|e| format!("line {}: {}", line, e))?;
            columns = Some(record);
        }
        Ok(())
    })?;
    let columns = columns.ok_or("input has no header row")?;
    Ok(Table { name: name.to_string(), format, columns, rows })
}

/// Delimited text parser with quoted fields, escaped quotes, and
/// newlines inside quotes. A blank line has no fields, while "" is one cell.
pub fn parse_delimited(text: &str, delimiter: char) -> Result<Vec<Vec<String>>, String> {
    let mut records = Vec::new();
    read_records(text, delimiter, |_, record| {
        records.push(record);
        Ok(())
    })?;
    Ok(records)
}

/// Pass the starting physical line with each record so a multiline field
/// cannot shift later diagnostics. Preserve the original line endings in cells.
fn read_records(
    text: &str,
    delimiter: char,
    mut emit: impl FnMut(usize, Vec<String>) -> Result<(), String>,
) -> Result<(), String> {
    #[derive(PartialEq)]
    enum State {
        Start,
        Plain,
        Quoted(usize),
        Closed,
    }

    let mut chars = text.chars().peekable();
    let mut record = Vec::new();
    let mut field = String::new();
    let mut state = State::Start;
    let mut line = 1;
    let mut start = 1;
    while let Some(ch) = chars.next() {
        if ch == '\r' || ch == '\n' {
            let crlf = ch == '\r' && chars.next_if_eq(&'\n').is_some();
            if matches!(state, State::Quoted(_)) {
                field.push(ch);
                if crlf {
                    field.push('\n');
                }
            } else {
                if state != State::Start || !record.is_empty() {
                    record.push(std::mem::take(&mut field));
                }
                emit(start, std::mem::take(&mut record))?;
                state = State::Start;
                start = line + 1;
            }
            line += 1;
        } else if matches!(state, State::Quoted(_)) {
            if ch == '"' && chars.next_if_eq(&'"').is_none() {
                state = State::Closed;
            } else {
                field.push(ch);
            }
        } else if ch == delimiter {
            record.push(std::mem::take(&mut field));
            state = State::Start;
        } else if state == State::Closed {
            return Err(format!("line {}: unexpected text after closing quote", line));
        } else if ch == '"' {
            if state != State::Start {
                return Err(format!("line {}: quote in unquoted field", line));
            }
            state = State::Quoted(line);
        } else {
            field.push(ch);
            state = State::Plain;
        }
    }
    if let State::Quoted(opening) = state {
        return Err(format!("line {}: unterminated quoted field", opening));
    }
    if state != State::Start || !record.is_empty() {
        record.push(field);
        emit(start, record)?;
    }
    Ok(())
}

fn load_json_lines(name: &str, text: &str) -> Result<Table, String> {
    let mut columns: Vec<String> = Vec::new();
    let mut objects: Vec<Vec<(String, Value)>> = Vec::new();
    for (offset, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let value = json::parse_row(line)
            .map_err(|e| format!("line {} is not valid JSON: {}", offset + 1, e))?;
        let fields = value
            .as_object()
            .ok_or_else(|| format!("line {} is not a JSON object", offset + 1))?;
        for (key, _) in fields {
            if !columns.contains(key) {
                columns.push(key.clone());
            }
        }
        objects.push(fields.to_vec());
    }
    check_header(&columns)?;
    let rows = objects
        .iter()
        .map(|fields| {
            columns
                .iter()
                .map(|column| {
                    fields
                        .iter()
                        .find(|(k, _)| k == column)
                        .map(|(_, v)| v.cell_text())
                        .unwrap_or_default()
                })
                .collect()
        })
        .collect();
    Ok(Table {
        name: name.to_string(),
        format: Format::JsonLines,
        columns,
        rows,
    })
}

/// Null tokens recognised before type checks. Config can replace the set.
pub fn default_null_tokens() -> Vec<String> {
    ["", "null", "NULL", "Null", "NA", "N/A", "na", "nan", "NaN", "~"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

pub fn is_null(value: &str, tokens: &[String]) -> bool {
    tokens.iter().any(|token| token == value.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_quoting() {
        let table = load(
            "t",
            Format::Csv,
            "id,note\n1,\"hello, world\"\n2,\"say \"\"hi\"\"\"\n3,\"line one\nline two\"\n",
        )
        .unwrap();
        assert_eq!(table.rows.len(), 3);
        assert_eq!(table.cell(0, 1), "hello, world");
        assert_eq!(table.cell(1, 1), "say \"hi\"");
        assert_eq!(table.cell(2, 1), "line one\nline two");
    }

    #[test]
    fn ragged_and_duplicate_refused() {
        assert!(load("t", Format::Csv, "a,b\n1\n").is_err());
        assert!(load("t", Format::Csv, "a,a\n1,2\n").is_err());
        assert!(load("t", Format::Csv, "a,b\n\"open,2\n").is_err());
    }

    #[test]
    fn json_lines_union_columns() {
        let table = load(
            "t",
            Format::JsonLines,
            "{\"id\":1,\"amount\":9.5}\n{\"id\":2,\"status\":\"paid\"}\n",
        )
        .unwrap();
        assert_eq!(table.columns, vec!["id", "amount", "status"]);
        assert_eq!(table.cell(0, 2), "");
        assert_eq!(table.cell(1, 1), "");
        assert_eq!(table.cell(0, 1), "9.5");
    }

    #[test]
    fn tsv_loads() {
        let table = load("t", Format::Tsv, "id\tname\n1\tada\n").unwrap();
        assert_eq!(table.cell(0, 1), "ada");
    }
}
