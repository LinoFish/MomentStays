//! Execute the originals export that follows an approved conversion batch.
use super::{plan, run, Events, ExistingOutput, Native, Result, StopToken};
use crate::engine::{decisions::file_export, paths};
use serde_json::{json, Value};
use std::{collections::HashSet, path::PathBuf};

/// Inputs frozen by the client when it approves a batch with original export.
/// The client owns confirmation and presentation; the engine owns the export.
pub struct OriginalExportJob {
    pub output: PathBuf,
    pub direction: String,
    pub export_data_files: bool,
    pub existing: ExistingOutput,
    pub unconverted_rows: Vec<Value>,
    pub conversion_rows: Vec<Value>,
}

impl OriginalExportJob {
    /// Export previously unconverted rows and rows that failed conversion.
    /// A failed batch request has no item-level outcomes to add.
    pub fn run(
        self,
        native: &dyn Native,
        events: &dyn Events,
        token: &StopToken,
        batch: Option<&Value>,
    ) -> Result<Value> {
        let failed: HashSet<_> = batch
            .and_then(|reply| reply["report_data"]["files"].as_array())
            .into_iter()
            .flatten()
            .filter(|entry| entry["status"] == "failed")
            .filter_map(|entry| entry["source"].as_str())
            .collect();
        let rows =
            self.unconverted_rows
                .into_iter()
                .chain(self.conversion_rows.into_iter().filter(|row| {
                    row["source"]
                        .as_str()
                        .is_some_and(|source| failed.contains(source))
                }));
        let items: Vec<_> = rows
            .map(|row| {
                json!({
                    "source": row["source"],
                    "source_kind": "local",
                    "scan_row": row,
                })
            })
            .collect();
        if items.is_empty() || token.is_cancelled() {
            return Ok(json!({"counts": {}, "report_data": {"files": []}}));
        }
        let planned = plan(
            native,
            token,
            &json!({
                "kind": "originals", "direction": self.direction,
                "export_data_files": self.export_data_files, "items": items,
            }),
        )?;
        let mut result = run(
            events,
            token,
            &json!({
                "kind": "originals", "output": paths::json(&self.output),
                "existing_output": self.existing.as_str(), "plans": planned["plans"],
            }),
        )?;
        let initial = file_export::planned(
            file_export::system(),
            &json!("originals"),
            &planned["files"],
        );
        let merged = file_export::finished(
            &initial["counts"],
            &planned["files"],
            &result,
            token.is_cancelled(),
        );
        result["counts"] = merged["counts"].clone();
        result["report_data"] = merged["report"].clone();
        Ok(result)
    }
}
