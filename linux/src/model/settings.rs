//! Conversion route, the per-run feature choices of the workflow, and the
//! core requests they produce. Keys, defaults, and constraints delegate to
//! `momentstays_core::engine::decisions::settings` and match the macOS app's
//! `ConversionSettings.options`.

use momentstays_core::engine::decisions::settings as core_settings;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Android Motion Photos (and static HDR, bursts) → Apple Live Photos.
    #[default]
    ToApple,
    /// Apple Live Photos → Android Motion Photos for one vendor.
    ToAndroid,
    /// Verified Google Motion Photo JPEG → HONOR.
    AndroidToAndroid,
    /// Recognized HONOR Motion Photo JPEG → Google.
    HonorToGoogle,
}

impl Direction {
    /// The core's `direction` value.
    pub fn engine(self) -> &'static str {
        match self {
            Direction::ToApple => "to-apple",
            Direction::ToAndroid => "to-android",
            Direction::AndroidToAndroid => "android-to-android",
            Direction::HonorToGoogle => "honor-to-google",
        }
    }
    /// Burst groups are converted only towards Apple (core: "连拍目前仅支持 Apple 目标").
    pub fn supports_burst(self) -> bool {
        self == Direction::ToApple
    }
}

/// Android target vendors (Apple → Android), as the core writes them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Vendor {
    #[default]
    Google,
    Xiaomi,
    Samsung,
    Huawei,
    Honor,
    Oppo,
    Vivo,
}

impl Vendor {
    #[cfg(test)]
    pub const ALL: [Vendor; 7] = [
        Vendor::Google,
        Vendor::Xiaomi,
        Vendor::Samsung,
        Vendor::Huawei,
        Vendor::Honor,
        Vendor::Oppo,
        Vendor::Vivo,
    ];
    pub fn engine(self) -> &'static str {
        match self {
            Vendor::Google => "google",
            Vendor::Xiaomi => "xiaomi",
            Vendor::Samsung => "samsung",
            Vendor::Huawei => "huawei",
            Vendor::Honor => "honor",
            Vendor::Oppo => "oppo",
            Vendor::Vivo => "vivo",
        }
    }
    /// Only the Samsung writer has a HEIC target (core `heifwrite`).
    pub fn supports_heic(self) -> bool {
        core_settings::supports_heic(self.engine())
    }
}

/// The direction cards of step 1 (macOS `MigrationTargetPreset`), in the
/// order the macOS app shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Apple,
    Android(Vendor),
    GoogleToHonor,
    HonorToGoogle,
}

impl Preset {
    #[cfg(test)]
    pub const ALL: [Preset; 10] = [
        Preset::Apple,
        Preset::Android(Vendor::Google),
        Preset::Android(Vendor::Xiaomi),
        Preset::Android(Vendor::Samsung),
        Preset::Android(Vendor::Huawei),
        Preset::Android(Vendor::Honor),
        Preset::Android(Vendor::Oppo),
        Preset::Android(Vendor::Vivo),
        Preset::GoogleToHonor,
        Preset::HonorToGoogle,
    ];
    pub const COMMON: [Preset; 2] = [Preset::Apple, Preset::HonorToGoogle];
    pub const APPLE_TO_ANDROID: [Preset; 7] = [
        Preset::Android(Vendor::Google),
        Preset::Android(Vendor::Xiaomi),
        Preset::Android(Vendor::Samsung),
        Preset::Android(Vendor::Huawei),
        Preset::Android(Vendor::Honor),
        Preset::Android(Vendor::Oppo),
        Preset::Android(Vendor::Vivo),
    ];
    pub fn is_experimental(self) -> bool {
        !matches!(self, Preset::Apple | Preset::HonorToGoogle)
    }
    pub fn direction(self) -> Direction {
        match self {
            Preset::Apple => Direction::ToApple,
            Preset::Android(_) => Direction::ToAndroid,
            Preset::GoogleToHonor => Direction::AndroidToAndroid,
            Preset::HonorToGoogle => Direction::HonorToGoogle,
        }
    }
    pub fn vendor(self) -> Option<Vendor> {
        match self {
            Preset::Android(v) => Some(v),
            _ => None,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Preset::Apple => "apple",
            Preset::Android(v) => v.engine(),
            Preset::GoogleToHonor => "googleToHonor",
            Preset::HonorToGoogle => "honorToGoogle",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Container {
    #[default]
    Jpeg,
    Heic,
}

/// What to do when a result for a photo already exists in the output folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExistingOutput {
    /// Verify and keep finished results; redo incomplete ones (core default).
    #[default]
    Resume,
    Skip,
    Overwrite,
}

impl ExistingOutput {
    pub const ALL: [ExistingOutput; 3] = [
        ExistingOutput::Resume,
        ExistingOutput::Skip,
        ExistingOutput::Overwrite,
    ];
    pub fn engine(self) -> &'static str {
        match self {
            ExistingOutput::Resume => "resume",
            ExistingOutput::Skip => "skip",
            ExistingOutput::Overwrite => "overwrite",
        }
    }
}

/// Live Photo output content towards Apple (macOS `ExportMode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportMode {
    #[default]
    LivePhoto,
    WithAuxiliary,
    AuxiliaryOnly,
    WithCandidates,
}

impl ExportMode {
    pub const ALL: [ExportMode; 4] = [
        ExportMode::LivePhoto,
        ExportMode::WithAuxiliary,
        ExportMode::AuxiliaryOnly,
        ExportMode::WithCandidates,
    ];
    pub fn engine(self) -> &'static str {
        match self {
            ExportMode::LivePhoto => "livephoto",
            ExportMode::WithAuxiliary => "livephoto+auxiliary",
            ExportMode::AuxiliaryOnly => "auxiliary-only",
            ExportMode::WithCandidates => "livephoto+candidates",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoTrack {
    #[default]
    Primary,
    Secondary,
}

impl VideoTrack {
    pub const ALL: [VideoTrack; 2] = [VideoTrack::Primary, VideoTrack::Secondary];
    pub fn engine(self) -> &'static str {
        match self {
            VideoTrack::Primary => "primary",
            VideoTrack::Secondary => "secondary",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CandidateDelivery {
    #[default]
    StaticPhotos,
    LivePhotos,
}

impl CandidateDelivery {
    pub fn engine(self) -> &'static str {
        match self {
            CandidateDelivery::StaticPhotos => "static",
            CandidateDelivery::LivePhotos => "livephoto",
        }
    }
}

/// Export the photos of this run that are not converted, unchanged
/// (macOS `UnconvertedExportChoice`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Unconverted {
    #[default]
    None,
    SameLocation,
    SeparateLocation,
}

impl Unconverted {
    pub fn engine(self) -> &'static str {
        match self {
            Unconverted::None => "none",
            Unconverted::SameLocation => "sameLocation",
            Unconverted::SeparateLocation => "separateLocation",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportSettings {
    pub direction: Direction,
    pub vendor: Vendor,
    pub container: Container,
    pub preserve_jpeg: bool,
    pub image_quality: f64,
    pub gain_quality: f64,
    /// HDR feature of step 3 (core `legacy_hdr`). Off by default.
    pub legacy_hdr: bool,
    /// Independent experimental switch for Honor dual-track EHDR -> Ultra HDR. Off by default.
    pub honor_ehdr: bool,
    /// Write the manifest / report JSON next to the results.
    pub export_data_files: bool,
    /// Stamp output files with the EXIF capture time. Off by default.
    pub exif_file_times: bool,
    pub existing_output: ExistingOutput,
    /// Step 3 features. `true` until the user turns them off.
    pub live_conversion: bool,
    pub burst_conversion: bool,
    pub export_mode: ExportMode,
    pub track: VideoTrack,
    pub missing_time: String,
    pub candidate_delivery: CandidateDelivery,
    /// "Photo Dates" master switch and its options.
    pub time_options_enabled: bool,
    pub photo_time_repair: bool,
    pub photo_time_synthetic: bool,
    /// IANA zone used for filename dates and synthetic dates.
    pub photo_time_zone: String,
    /// Frozen base for synthetic dates, set when date repair is turned on.
    pub photo_time_reference: f64,
    /// Normalized source path → chosen high-resolution cover candidate.
    pub cover_selections: BTreeMap<String, i64>,
    /// Normalized source path → confirmed manual midpoint flag.
    pub manual_midpoints: BTreeMap<String, bool>,
    /// Normalized source path → `{source_sha256, source_version, track_index, frame_index}`.
    pub manual_covers: BTreeMap<String, Value>,
    /// Burst group id → `{signature, representative, independent}`.
    pub burst_choices: BTreeMap<String, Value>,
}

impl Default for ExportSettings {
    fn default() -> Self {
        ExportSettings {
            direction: Direction::ToApple,
            vendor: Vendor::Google,
            container: Container::Jpeg,
            preserve_jpeg: true,
            image_quality: 0.95,
            gain_quality: 0.95,
            legacy_hdr: false,
            honor_ehdr: false,
            export_data_files: false,
            exif_file_times: false,
            existing_output: ExistingOutput::Resume,
            live_conversion: true,
            burst_conversion: true,
            export_mode: ExportMode::LivePhoto,
            track: VideoTrack::Primary,
            missing_time: "error".into(),
            candidate_delivery: CandidateDelivery::StaticPhotos,
            time_options_enabled: false,
            photo_time_repair: false,
            photo_time_synthetic: false,
            photo_time_zone: "UTC".into(),
            photo_time_reference: 0.0,
            cover_selections: BTreeMap::new(),
            manual_midpoints: BTreeMap::new(),
            manual_covers: BTreeMap::new(),
            burst_choices: BTreeMap::new(),
        }
    }
}

impl ExportSettings {
    fn core_settings(&self) -> core_settings::Settings {
        core_settings::Settings {
            direction: self.direction.engine().into(),
            destination: "folder".into(),
            vendor: self.vendor.engine().into(),
            container: match self.container {
                Container::Jpeg => "jpeg",
                Container::Heic => "heic",
            }
            .into(),
            image_quality: self.image_quality,
            gain_quality: self.gain_quality,
            preserve_jpeg: self.preserve_jpeg,
            legacy_hdr: self.legacy_hdr,
            export_data_files: self.export_data_files,
            track: self.track.engine().into(),
            export_mode: self.export_mode.engine().into(),
            missing_time: self.missing_time.clone(),
            time_domain: "auto".into(),
            repair_auxiliary_duration: false,
            exif_file_times: Some(self.exif_file_times),
            photo_time_repair: Some(self.photo_time_repair),
            photo_time_synthetic: Some(self.photo_time_synthetic),
            photo_time_zone: Some(self.photo_time_zone.clone()),
            photo_time_reference: Some(self.photo_time_reference),
            candidate_delivery: Some(self.candidate_delivery.engine().into()),
            has_cover_selections: !self.cover_selections.is_empty(),
            ..Default::default()
        }
    }

    pub fn private_hdr_available(&self) -> bool {
        self.core_settings().private_hdr_available()
    }

    pub fn private_hdr_enabled(&self) -> bool {
        self.core_settings().private_hdr_enabled()
    }

    pub fn honor_ehdr_enabled(&self) -> bool {
        self.honor_ehdr && self.private_hdr_available()
    }

    /// Apply core constraints (`decisions::settings::Settings::normalize`).
    pub fn normalize(&mut self) {
        let mut s = self.core_settings();
        s.normalize();
        self.container = if s.container == "heic" {
            Container::Heic
        } else {
            Container::Jpeg
        };
        self.track = if s.track == "secondary" {
            VideoTrack::Secondary
        } else {
            VideoTrack::Primary
        };
        self.image_quality = s.image_quality;
        self.gain_quality = s.gain_quality;
    }

    /// The container actually written: HEIC falls back to JPEG for vendors
    /// without a HEIC writer.
    pub fn effective_container(&self) -> Container {
        if self.container == Container::Heic && self.vendor.supports_heic() {
            Container::Heic
        } else {
            Container::Jpeg
        }
    }

    pub fn set_vendor(&mut self, vendor: Vendor) {
        self.vendor = vendor;
        self.normalize();
    }

    pub fn preset(&self) -> Preset {
        match self.direction {
            Direction::ToApple => Preset::Apple,
            Direction::ToAndroid => Preset::Android(self.vendor),
            Direction::AndroidToAndroid => Preset::GoogleToHonor,
            Direction::HonorToGoogle => Preset::HonorToGoogle,
        }
    }

    pub fn apply_preset(&mut self, preset: Preset) {
        self.direction = preset.direction();
        if let Some(vendor) = preset.vendor() {
            self.set_vendor(vendor);
        }
        self.normalize();
    }

    /// The video track the core gets: a chosen high-resolution cover or
    /// extra covers need the motion video (macOS `normalize`).
    pub fn effective_track(&self) -> VideoTrack {
        if self.export_mode == ExportMode::WithCandidates || !self.cover_selections.is_empty() {
            VideoTrack::Primary
        } else {
            self.track
        }
    }

    /// The "Photo Dates" switch: turning it on enables date repair where
    /// the route can write metadata times; turning it off clears its options.
    pub fn set_time_options(&mut self, enabled: bool, metadata_time_available: bool, now: f64) {
        self.time_options_enabled = enabled;
        self.set_photo_time_repair(enabled && metadata_time_available, now);
        if !enabled {
            self.exif_file_times = false;
            self.photo_time_synthetic = false;
        }
    }

    pub fn set_photo_time_repair(&mut self, on: bool, now: f64) {
        if on && (!self.photo_time_repair || self.photo_time_reference == 0.0) {
            self.photo_time_reference = now;
        }
        self.photo_time_repair = on;
    }

    /// `photo_time` options (macOS `photoTimeOptions`).
    pub fn photo_time(&self) -> Option<Value> {
        if !self.photo_time_repair
            || (self.direction == Direction::ToApple
                && self.export_mode == ExportMode::AuxiliaryOnly)
        {
            return None;
        }
        Some(json!({
            "policy": "phototime-1",
            "synthetic": self.photo_time_synthetic,
            "zone": self.photo_time_zone,
            "epoch": self.photo_time_reference,
            "file_times": self.exif_file_times,
        }))
    }

    /// Settings payload passed to `momentstays_core::engine::workspace_state`.
    pub fn workspace_settings_json(&self, output_confirmed: bool) -> Value {
        json!({
            "direction": self.direction.engine(),
            "destination": "folder",
            "output_confirmed": output_confirmed,
            "export_mode": self.export_mode.engine(),
            "track": self.effective_track().engine(),
            "missing_time": self.missing_time,
            "container": match self.effective_container() {
                Container::Jpeg => "jpeg",
                Container::Heic => "heic",
            },
            "legacy_hdr": self.legacy_hdr,
            "honor_ehdr": self.honor_ehdr,
            "honor_ehdr_enabled": self.honor_ehdr_enabled(),
            "private_hdr_experiment_available": self.private_hdr_available(),
            "private_hdr_experiment_enabled": self.private_hdr_enabled(),
            "burst_conversion": self.burst_conversion,
            "live_conversion": self.live_conversion,
            "photo_time_repair": self.photo_time_repair,
            "photo_time_synthetic": self.photo_time_synthetic,
            "photo_time_zone": self.photo_time_zone,
        })
    }

    /// Effective options signature used to clear stale results when a user
    /// modifies an option that changes output bytes (matching macOS `updateSettings`).
    pub fn options_signature(&self) -> Value {
        json!({
            "direction": self.direction.engine(),
            "vendor": self.vendor.engine(),
            "container": match self.effective_container() {
                Container::Jpeg => "jpeg",
                Container::Heic => "heic",
            },
            "preserve_jpeg": self.preserve_jpeg,
            "image_quality": self.image_quality,
            "gain_quality": self.gain_quality,
            "legacy_hdr": self.legacy_hdr,
            "honor_ehdr": self.honor_ehdr_enabled(),
            "export_data_files": self.export_data_files,
            "exif_file_times": self.exif_file_times,
            "existing_output": self.existing_output.engine(),
            "export_mode": self.export_mode.engine(),
            "track": self.effective_track().engine(),
            "missing_time": self.missing_time,
            "candidate_delivery": self.candidate_delivery.engine(),
            "photo_time": self.photo_time(),
            "cover_selections": self.cover_selections,
            "manual_midpoints": self.manual_midpoints,
            "manual_covers": self.manual_covers,
            "burst_choices": self.burst_choices,
        })
    }
}

fn paths_json(paths: &[PathBuf]) -> Value {
    Value::from(
        paths
            .iter()
            .map(|p| Value::from(p.to_string_lossy().into_owned()))
            .collect::<Vec<_>>(),
    )
}

/// `batch` request for the photos expected to run. `rows` are the scan
/// rows of exactly those photos; the core rejects the run if they differ.
pub fn batch_request(
    settings: &ExportSettings,
    sources: &[PathBuf],
    rows: &[Value],
    burst_plans: &[Value],
    output: &Path,
) -> Value {
    let mut req = json!({
        "mode": "batch",
        "inputs": paths_json(sources),
        "output": output.to_string_lossy(),
        "scan_rows": rows,
        "direction": settings.direction.engine(),
        "legacy_hdr": settings.legacy_hdr,
        "honor_ehdr": settings.honor_ehdr_enabled(),
        "export_data_files": settings.export_data_files,
        "exif_file_times": settings.exif_file_times,
        "existing_output": settings.existing_output.engine(),
        "include_report_data": true,
    });
    if let Some(time) = settings.photo_time() {
        req["photo_time"] = time;
    }
    match settings.direction {
        Direction::ToApple => {
            req["output_mode"] = json!(settings.export_mode.engine());
            req["video_track"] = json!(settings.effective_track().engine());
            req["missing_time"] = json!(settings.missing_time);
            req["time_domain"] = json!("auto");
            req["candidate_delivery"] = json!(settings.candidate_delivery.engine());
            if settings.export_mode != ExportMode::AuxiliaryOnly
                && !settings.cover_selections.is_empty()
            {
                req["cover_selections"] = Value::Object(
                    settings
                        .cover_selections
                        .iter()
                        .map(|(k, v)| (k.clone(), json!(v)))
                        .collect::<Map<_, _>>(),
                );
            }
            if !settings.manual_covers.is_empty() {
                req["manual_covers"] = Value::Object(
                    settings
                        .manual_covers
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect::<Map<_, _>>(),
                );
            }
            if !burst_plans.is_empty() {
                req["burst_plans"] = Value::Array(burst_plans.to_vec());
            }
            if !settings.burst_choices.is_empty() {
                req["burst_choices"] = Value::Object(
                    settings
                        .burst_choices
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect::<Map<_, _>>(),
                );
            }
        }
        Direction::ToAndroid => {
            req["vendor"] = json!(settings.vendor.engine());
            req["container"] = json!(match settings.effective_container() {
                Container::Jpeg => "jpeg",
                Container::Heic => "heic",
            });
            req["preserve_jpeg"] = json!(settings.preserve_jpeg);
            req["image_quality"] = json!(settings.image_quality.clamp(0.01, 1.0));
            req["gain_quality"] = json!(settings.gain_quality.clamp(0.01, 1.0));
        }
        Direction::AndroidToAndroid | Direction::HonorToGoogle => {}
    }
    req
}

/// `export-plan` request that freezes the complete resources of photos
/// exported unchanged (`kind: originals`).
pub fn originals_plan_request(
    direction: Direction,
    rows: &[Value],
    export_data_files: bool,
) -> Value {
    json!({
        "mode": "export-plan",
        "kind": "originals",
        "export_data_files": export_data_files,
        "direction": direction.engine(),
        "items": rows.iter().map(|row| json!({
            "source": row["source"],
            "scan_row": row,
            "source_kind": "local",
        })).collect::<Vec<_>>(),
    })
}

/// `export` request that copies the frozen plans into `output`.
pub fn originals_export_request(plans: &Value, output: &Path, existing: ExistingOutput) -> Value {
    json!({
        "mode": "export",
        "kind": "originals",
        "plans": plans,
        "output": output.to_string_lossy(),
        "existing_output": existing.engine(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use momentstays_core::engine::options::ConversionOptions;

    #[test]
    fn defaults_keep_experimental_and_time_options_off() {
        let s = ExportSettings::default();
        assert!(!s.legacy_hdr);
        assert!(!s.honor_ehdr);
        assert!(!s.exif_file_times);
        assert!(!s.photo_time_repair);
        assert!(s.photo_time().is_none());
        assert!(!s.export_data_files);
        assert!(s.live_conversion && s.burst_conversion);
        assert_eq!(s.direction, Direction::ToApple);
    }

    #[test]
    fn heic_only_for_samsung() {
        let mut s = ExportSettings {
            container: Container::Heic,
            ..Default::default()
        };
        s.set_vendor(Vendor::Samsung);
        assert_eq!(s.effective_container(), Container::Heic);
        s.set_vendor(Vendor::Google);
        assert_eq!(s.container, Container::Jpeg);
        assert!(Vendor::ALL
            .iter()
            .all(|v| v.supports_heic() == (*v == Vendor::Samsung)));
    }

    #[test]
    fn burst_only_towards_apple() {
        assert!(Direction::ToApple.supports_burst());
        assert!(!Direction::ToAndroid.supports_burst());
        assert!(!Direction::HonorToGoogle.supports_burst());
    }

    #[test]
    fn common_and_experimental_presets() {
        assert_eq!(Preset::COMMON, [Preset::Apple, Preset::HonorToGoogle]);
        assert!(!Preset::Apple.is_experimental());
        assert!(!Preset::HonorToGoogle.is_experimental());
        assert!(Preset::GoogleToHonor.is_experimental());
        for p in Preset::APPLE_TO_ANDROID {
            assert!(p.is_experimental());
        }
    }

    #[test]
    fn presets_round_trip() {
        let mut s = ExportSettings::default();
        for preset in Preset::ALL {
            s.apply_preset(preset);
            assert_eq!(s.preset(), preset);
        }
        assert_eq!(Preset::ALL[0], Preset::Apple);
    }

    #[test]
    fn honor_ehdr_respects_availability() {
        let mut s = ExportSettings {
            honor_ehdr: true,
            direction: Direction::HonorToGoogle,
            ..Default::default()
        };
        assert!(s.honor_ehdr_enabled());
        s.direction = Direction::AndroidToAndroid;
        assert!(!s.honor_ehdr_enabled());
        s.direction = Direction::ToApple;
        s.export_mode = ExportMode::AuxiliaryOnly;
        assert!(!s.honor_ehdr_enabled());
    }

    #[test]
    fn batch_request_round_trips_through_core_options() {
        let settings = ExportSettings {
            direction: Direction::ToAndroid,
            container: Container::Heic,
            vendor: Vendor::Samsung,
            legacy_hdr: true,
            honor_ehdr: true,
            image_quality: 0.8,
            ..Default::default()
        };
        let req = batch_request(
            &settings,
            &[PathBuf::from("/in/a.heic")],
            &[],
            &[],
            Path::new("/out"),
        );
        let o = ConversionOptions::from_request(&req);
        assert_eq!(o.direction, "to-android");
        assert_eq!(o.android.vendor, "samsung");
        assert_eq!(o.android.container, "heic");
        assert_eq!(o.android.image_quality, 0.8);
        assert!(o.legacy_hdr);
        assert!(o.honor_ehdr);
        assert!(!o.exif_file_times);
        assert_eq!(req["existing_output"], "resume");
        assert_eq!(req["inputs"][0], "/in/a.heic");
    }

    #[test]
    fn apple_request_carries_live_options_covers_and_manual_covers() {
        let mut s = ExportSettings {
            export_mode: ExportMode::WithAuxiliary,
            track: VideoTrack::Secondary,
            ..Default::default()
        };
        let req = batch_request(
            &s,
            &[],
            &[json!({"source": "/in/a.jpg"})],
            &[json!({"id": "g"})],
            Path::new("/out"),
        );
        let o = ConversionOptions::from_request(&req);
        assert_eq!(o.output_mode, "livephoto+auxiliary");
        assert_eq!(o.video_track, "secondary");
        assert_eq!(o.burst_plans.len(), 1);
        s.cover_selections.insert("/in/a.jpg".into(), 2);
        s.manual_covers.insert(
            "/in/m.jpg".into(),
            json!({"source_sha256":"abc","source_version":"1:2:3:4:5","track_index":0,"frame_index":7}),
        );
        let req = batch_request(&s, &[], &[], &[], Path::new("/out"));
        let o = ConversionOptions::from_request(&req);
        assert_eq!(o.video_track, "primary");
        assert_eq!(o.cover_selections.get("/in/a.jpg"), Some(&2));
        assert_eq!(
            o.manual_covers.get("/in/m.jpg").map(|c| c.frame_index),
            Some(7)
        );
    }

    #[test]
    fn photo_time_follows_the_dates_switch() {
        let mut s = ExportSettings::default();
        s.set_time_options(true, true, 1000.0);
        assert!(s.photo_time_repair);
        let req = batch_request(&s, &[], &[], &[], Path::new("/out"));
        let o = ConversionOptions::from_request(&req);
        let time = o.photo_time.expect("photo_time");
        assert_eq!(time["policy"], "phototime-1");
        assert_eq!(time["epoch"], 1000.0);
        s.exif_file_times = true;
        s.photo_time_synthetic = true;
        s.set_time_options(false, true, 2000.0);
        assert!(!s.photo_time_repair && !s.exif_file_times && !s.photo_time_synthetic);
        s.set_time_options(true, true, 3000.0);
        s.export_mode = ExportMode::AuxiliaryOnly;
        assert!(s.photo_time().is_none());
    }

    #[test]
    fn originals_requests() {
        let row = json!({"source": "/in/a.jpg", "relative": "a.jpg"});
        let plan = originals_plan_request(Direction::ToApple, std::slice::from_ref(&row), false);
        assert_eq!(plan["mode"], "export-plan");
        assert_eq!(plan["items"][0]["scan_row"], row);
        assert_eq!(plan["items"][0]["source_kind"], "local");
        let run = originals_export_request(&json!([]), Path::new("/out/o"), ExistingOutput::Skip);
        assert_eq!(run["kind"], "originals");
        assert_eq!(run["existing_output"], "skip");
    }
}
