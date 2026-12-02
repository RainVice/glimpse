use std::{fs::File, io::Read};

use anyhow::{Result, bail};
use calamine::{Data, Reader, open_workbook_auto};
use chardetng::EncodingDetector;
use encoding_rs::Encoding;
use glimpse_core::{
    CancelToken, Decoder, FileProbe, PreviewBody, PreviewDocument, PropertyItem, TableSheet,
    format_bytes,
};

const MAX_CSV_BYTES: usize = 2 * 1024 * 1024;
const MAX_TABLE_ROWS: usize = 300;
const MAX_TABLE_COLS: usize = 40;

pub struct TableDecoder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableKind {
    Csv,
    Tsv,
    Workbook,
}

impl TableDecoder {
    fn detect(probe: &FileProbe) -> Option<TableKind> {
        match probe.extension.as_deref()? {
            "csv" => Some(TableKind::Csv),
            "tsv" => Some(TableKind::Tsv),
            "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => Some(TableKind::Workbook),
            _ => None,
        }
    }
}

impl Decoder for TableDecoder {
    fn id(&self) -> &'static str {
        "builtin.table"
    }

    fn priority(&self) -> i32 {
        55
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        !probe.is_dir && Self::detect(probe).is_some()
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        let kind = Self::detect(probe).ok_or_else(|| anyhow::anyhow!("unsupported table"))?;

        let (format_label, sheets, truncated) = match kind {
            TableKind::Csv => read_delimited(probe, b',', "CSV", cancel)?,
            TableKind::Tsv => read_delimited(probe, b'\t', "TSV", cancel)?,
            TableKind::Workbook => read_workbook(probe, cancel)?,
        };

        let first_rows = sheets.first().map_or(0, |s| s.total_rows);
        let first_cols = sheets.first().map_or(0, |s| s.headers.len());

        let subtitle = Some(format!(
            "{format_label} · {} sheet(s) · {first_rows} rows × {first_cols} cols · {}",
            sheets.len(),
            format_bytes(probe.file_size)
        ));

        let properties = vec![
            PropertyItem::new("Format", format_label.clone()),
            PropertyItem::new("Sheets", sheets.len().to_string()),
            PropertyItem::new("Rows (active)", first_rows.to_string()),
            PropertyItem::new("Columns (active)", first_cols.to_string()),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
        ];

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle,
            decoder_id: self.id().to_string(),
            body: PreviewBody::Table {
                format: format_label,
                sheets,
                truncated,
            },
            properties,
            actions: Vec::new(),
        })
    }
}

fn read_delimited(
    probe: &FileProbe,
    delimiter: u8,
    label: &str,
    cancel: &CancelToken,
) -> Result<(String, Vec<TableSheet>, bool)> {
    let mut raw = Vec::new();
    let mut file_truncated = false;
    if probe.file_size > 0 {
        let mut file = File::open(&probe.path)?;
        let to_read =
            usize::try_from(probe.file_size.min(MAX_CSV_BYTES as u64)).unwrap_or(MAX_CSV_BYTES);
        file_truncated = probe.file_size > to_read as u64;
        raw.resize(to_read, 0);
        let n = file.read(&mut raw)?;
        raw.truncate(n);
    }

    let text = decode_text_auto(&raw);
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(true)
        .from_reader(text.as_bytes());

    let headers: Vec<String> = reader
        .headers()
        .map(|h| {
            h.iter()
                .take(MAX_TABLE_COLS)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut rows = Vec::new();
    let mut total_rows = 0usize;
    let mut truncated = file_truncated;

    for record in reader.records() {
        if cancel.is_cancelled() {
            bail!("csv decode cancelled");
        }
        let Ok(record) = record else {
            continue;
        };
        total_rows += 1;
        if rows.len() < MAX_TABLE_ROWS {
            rows.push(
                record
                    .iter()
                    .take(MAX_TABLE_COLS)
                    .map(ToString::to_string)
                    .collect(),
            );
        } else {
            truncated = true;
        }
    }

    let sheet = TableSheet {
        name: probe.file_name.clone(),
        headers,
        rows,
        total_rows,
    };
    Ok((label.to_string(), vec![sheet], truncated))
}

fn read_workbook(
    probe: &FileProbe,
    cancel: &CancelToken,
) -> Result<(String, Vec<TableSheet>, bool)> {
    let mut workbook = open_workbook_auto(&probe.path)?;
    let sheet_names = workbook.sheet_names().to_vec();
    let mut sheets = Vec::new();
    let mut truncated = false;

    for name in sheet_names {
        if cancel.is_cancelled() {
            bail!("workbook decode cancelled");
        }
        let Ok(range) = workbook.worksheet_range(&name) else {
            continue;
        };
        let mut iter = range.rows();
        let headers: Vec<String> = iter
            .next()
            .map(|row| {
                row.iter()
                    .take(MAX_TABLE_COLS)
                    .map(cell_to_string)
                    .collect()
            })
            .unwrap_or_default();

        let mut rows = Vec::new();
        let mut total_rows = 0usize;
        for row in iter {
            total_rows += 1;
            if rows.len() < MAX_TABLE_ROWS {
                rows.push(
                    row.iter()
                        .take(MAX_TABLE_COLS)
                        .map(cell_to_string)
                        .collect(),
                );
            } else {
                truncated = true;
            }
        }
        sheets.push(TableSheet {
            name,
            headers,
            rows,
            total_rows,
        });
    }

    let label = probe
        .extension
        .as_deref()
        .unwrap_or("WORKBOOK")
        .to_ascii_uppercase();
    Ok((label, sheets, truncated))
}

fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Int(v) => v.to_string(),
        Data::Float(v) => {
            if (v.fract()).abs() < f64::EPSILON {
                format!("{:.0}", v)
            } else {
                format!("{v}")
            }
        }
        Data::Bool(b) => b.to_string(),
        Data::Error(e) => format!("#{e:?}"),
        Data::DateTime(dt) => dt.to_string(),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
    }
}

fn decode_text_auto(bytes: &[u8]) -> String {
    if let Some((enc, bom_len)) = Encoding::for_bom(bytes) {
        return enc.decode(&bytes[bom_len..]).0.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let mut detector = EncodingDetector::new();
    detector.feed(bytes, true);
    detector.guess(None, true).decode(bytes).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parses_csv_with_headers_and_rows() {
        let dir = std::env::temp_dir().join(format!("glimpse-csv-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("metrics.csv");
        fs::write(
            &path,
            "Name,RAM,Latency\nGlimpse,4MB,20ms\nOldApp,120MB,350ms\n",
        )
        .unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let decoder = TableDecoder;
        assert!(decoder.can_handle(&probe));

        let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();
        match doc.body {
            PreviewBody::Table { sheets, .. } => {
                assert_eq!(sheets.len(), 1);
                assert_eq!(sheets[0].headers, vec!["Name", "RAM", "Latency"]);
                assert_eq!(sheets[0].rows.len(), 2);
                assert_eq!(sheets[0].rows[0][0], "Glimpse");
            }
            other => panic!("expected Table body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
