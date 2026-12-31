//! Execute the originals export that follows an approved conversion batch.
use super::{plan_with_events, run, Events, ExistingOutput, Native, Result, StopToken};
use crate::engine::{decisions::file_export, paths};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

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
    /// Export previously unconverted rows and rows that were not delivered by conversion.
    /// A failed batch request has no item-level outcomes to add.
    pub fn run(
        self,
        native: &dyn Native,
        events: &dyn Events,
        token: &StopToken,
        batch: Option<&Value>,
    ) -> Result<Value> {
        let host = file_export::system();
        let completed =
            batch.map(|reply| file_export::completed_sources(host, &reply["report_data"]["files"]));
        let rows =
            self.unconverted_rows
                .into_iter()
                .chain(self.conversion_rows.into_iter().filter(|row| {
                    let Some(completed) = completed.as_ref() else {
                        return false;
                    };
                    row["source"].as_str().is_some_and(|source| {
                        !completed.contains(&host.key(source))
                            && !completed.contains(
                                &host.key(&paths::normalized(Path::new(source)).to_string_lossy()),
                            )
                    })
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
            return Ok(json!({
                "cancelled": token.is_cancelled(),
                "counts": {},
                "report_data": {"files": []},
            }));
        }
        let planned = plan_with_events(
            native,
            events,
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
