//! Run progress and the unified conversion report (macOS `ConversionReport`).

use super::queue::PhotoState;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Latest progress the core reported.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProgressSnapshot {
    pub done: usize,
    pub total: usize,
    pub current: String,
}

impl ProgressSnapshot {
    pub fn fraction(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            (self.done.min(self.total) as f64) / (self.total as f64)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportEntry {
    pub id: usize,
    pub source: String,
    pub output: Option<PathBuf>,
    pub state: PhotoState,
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConversionReport {
    pub url: Option<PathBuf>,
    pub counts: BTreeMap<String, usize>,
    pub entries: Vec<ReportEntry>,
    pub cancelled: bool,
    pub summary: String,
    pub status: String,
}

impl ConversionReport {
    /// Build from a `batch` reply plus the core `batch-outcome` JSON.
    pub fn from_outcome(reply: &Value, outcome: &Value) -> ConversionReport {
        let counts: BTreeMap<String, usize> = outcome["counts"]
            .as_object()
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_u64().map(|n| (k.clone(), n as usize)))
                    .collect()
            })
            .unwrap_or_default();
        let entries = outcome["items"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .enumerate()
                    .map(|(id, item)| ReportEntry {
                        id,
                        source: item["source"].as_str().unwrap_or("").to_string(),
                        output: item["output"].as_str().map(PathBuf::from),
                        state: item["category"]
                            .as_str()
                            .and_then(PhotoState::from_code)
                            .unwrap_or(PhotoState::Failed),
                        detail: crate::i18n::core_field(item, "detail"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        ConversionReport {
            url: reply["report"].as_str().map(PathBuf::from),
            counts,
            entries,
            cancelled: reply["cancelled"] == true,
            summary: crate::i18n::core_field(outcome, "summary"),
            status: crate::i18n::core_field(outcome, "status"),
        }
    }

    pub fn count(&self, key: &str) -> usize {
        self.counts.get(key).copied().unwrap_or(0)
    }

    pub fn produced(&self) -> usize {
        self.count("converted") + self.count("resumed") + self.count("copied")
    }

    pub fn failed(&self) -> usize {
        self.count("failed")
    }

    pub fn ok(&self) -> bool {
        self.failed() == 0 && !self.cancelled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_report_from_batch_outcome() {
        let reply = json!({"cancelled": false, "report": "/out/report-x.json"});
        let outcome = json!({
            "counts": {"converted": 3, "resumed": 1, "copied": 0, "skipped": 2, "failed": 1},
            "summary": "转换 3 · 原样输出 0 · 已有 1 · 静态 0 · 跳过 2 · 失败 1",
            "status": "已完成，部分文件需要检查",
            "items": [
                {"source": "/in/a.jpg", "output": "/out/a", "category": "converted", "detail": ""},
                {"source": "/in/b.jpg", "category": "failed", "detail": "封面时间无效"}
            ]
        });
        let r = ConversionReport::from_outcome(&reply, &outcome);
        assert_eq!(r.produced(), 4);
        assert_eq!(r.failed(), 1);
        assert!(!r.ok());
        assert_eq!(r.url, Some(PathBuf::from("/out/report-x.json")));
        assert_eq!(r.entries.len(), 2);
        assert_eq!(r.entries[1].state, PhotoState::Failed);
        assert_eq!(r.entries[1].detail, "封面时间无效");
    }

    #[test]
    fn empty_report_is_zero() {
        let r = ConversionReport::from_outcome(&json!({}), &json!({}));
        assert_eq!(r, ConversionReport::default());
        assert!(r.ok());
    }

    #[test]
    fn progress_fraction_is_clamped() {
        let p = ProgressSnapshot {
            done: 5,
            total: 4,
            current: String::new(),
        };
        assert_eq!(p.fraction(), 1.0);
        assert_eq!(ProgressSnapshot::default().fraction(), 0.0);
    }
}
