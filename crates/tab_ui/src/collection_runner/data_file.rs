use std::{collections::BTreeMap, path::Path};

/// One iteration's values from a data file, by column or key name. CSV
/// values are text; JSON values keep their types for scripts.
pub(crate) type DataRow = BTreeMap<String, serde_json::Value>;

/// The rows of a Collection Runner data file: a JSON array of objects, or
/// CSV whose first row names the columns. A `.json` file is JSON; other
/// files are JSON when they start with `[`.
pub(crate) fn parse(path: &Path, bytes: &[u8]) -> Result<Vec<DataRow>, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "The data file is not UTF-8 text.".to_owned())?
        .trim_start_matches('\u{feff}');
    let extension = |name: &str| {
        path.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case(name))
    };
    let json = extension("json") || text.trim_start().starts_with('[');
    let rows = if json {
        json_rows(text)?
    } else {
        csv_rows(text)?
    };

    if rows.is_empty() {
        // A file of another kind reads as CSV with only a header.
        return Err(if json || extension("csv") {
            "The data file has no rows.".into()
        } else {
            "The data file has no rows. Choose a CSV file whose first row names the columns, or a JSON array of objects.".into()
        });
    }

    Ok(rows)
}

fn json_rows(text: &str) -> Result<Vec<DataRow>, String> {
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|error| format!("The data file is not valid JSON: {error}"))?;
    let serde_json::Value::Array(items) = value else {
        return Err("A JSON data file must be an array of objects.".into());
    };

    items
        .into_iter()
        .enumerate()
        .map(|(index, item)| match item {
            serde_json::Value::Object(fields) => Ok(fields.into_iter().collect()),
            _ => Err(format!(
                "Item {} of the JSON data file is not an object.",
                index + 1
            )),
        })
        .collect()
}

fn csv_rows(text: &str) -> Result<Vec<DataRow>, String> {
    let csv_error = |error: csv::Error| format!("The CSV data file cannot be read: {error}");
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(text.as_bytes());
    let columns: Vec<_> = reader
        .headers()
        .map_err(csv_error)?
        .iter()
        .map(str::trim)
        .enumerate()
        .filter(|(_, name)| !name.is_empty())
        .map(|(column, name)| (column, name.to_owned()))
        .collect();

    reader
        .records()
        .map(|record| {
            let record = record.map_err(csv_error)?;

            // A short row leaves its last columns empty.
            Ok(columns
                .iter()
                .map(|(column, name)| {
                    (name.clone(), record.get(*column).unwrap_or_default().into())
                })
                .collect())
        })
        .collect()
}
