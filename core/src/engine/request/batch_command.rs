//! Batch input and orchestration shared by the JSON bridge and the CLI.
use super::{concurrency, path, row_from_json, Events};
use crate::engine::batch::{self, ExistingOutput, Outcome, RunRequest};
use crate::engine::options::ConversionOptions;
use crate::engine::scanrow::ScanRow;
use crate::engine::{Native, StopToken};
use crate::Result;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Owned batch arguments after decoding at the host boundary.
pub struct BatchCommand {
    pub sources: Vec<PathBuf>,
    pub output: PathBuf,
    pub options: ConversionOptions,
    pub scan_rows: Option<Vec<ScanRow>>,
    pub concurrency: Option<usize>,
    pub existing_output: Option<ExistingOutput>,
    pub ask_existing_output: bool,
    pub cancel_after: Option<usize>,
}

impl BatchCommand {
    pub fn execute(
        &self,
        native: &dyn Native,
        events: &dyn Events,
        token: &StopToken,
    ) -> Result<Outcome> {
        let decide = |source: &Path, target: &Path| {
            events
                .existing_output(source, target)
                .or(self.existing_output)
                .unwrap_or(ExistingOutput::Cancel)
        };
        let has_decider = self.existing_output.is_some() || self.ask_existing_output;
        batch::run(
            native,
            &RunRequest {
                sources: &self.sources,
                output: &self.output,
                options: &self.options,
                scan_rows: self.scan_rows.as_deref(),
                concurrency: self.concurrency,
            },
            token,
            has_decider.then_some(&decide as &(dyn Fn(&Path, &Path) -> ExistingOutput + Sync)),
            |progress| {
                events.progress(progress);
                if self
                    .cancel_after
                    .is_some_and(|after| progress.index >= after)
                {
                    token.cancel();
                }
            },
        )
    }
}

pub(super) fn respond(
    native: &dyn Native,
    events: &dyn Events,
    token: &StopToken,
    request: &Value,
    sources: Vec<PathBuf>,
) -> Result<Value> {
    let options = ConversionOptions::from_request_with_layout(request, true);
    let command = BatchCommand {
        sources,
        output: path(request, "output")?,
        concurrency: concurrency(request, false, batch::is_heavy_options(&options)),
        options,
        scan_rows: request["scan_rows"]
            .as_array()
            .map(|rows| rows.iter().filter_map(row_from_json).collect()),
        existing_output: request["existing_output"]
            .as_str()
            .map(|value| ExistingOutput::parse(value).unwrap_or(ExistingOutput::Cancel)),
        ask_existing_output: request["ask_existing_output"].as_bool().unwrap_or(false),
        cancel_after: request["cancel_after"]
            .as_u64()
            .map(|amount| amount as usize),
    };
    let outcome = command.execute(native, events, token)?;
    let derived = request["outcome"].as_object().map(|fields| {
        let mut extra = Value::Object(fields.clone());
        extra["files"] = outcome.report_data["files"].clone();
        extra["counts"] = json!(outcome.counts);
        extra["cancelled"] = json!(outcome.cancelled);
        crate::engine::decisions::batch_outcome::request(&extra)
    });
    let mut reply = outcome.into_json(request["include_report_data"].as_bool().unwrap_or(false));
    if let Some(derived) = derived {
        reply["outcome"] = derived;
    }
    Ok(reply)
}
