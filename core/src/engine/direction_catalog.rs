//! Single source of truth for conversion directions, grouping, capability
//! badges, input/output formats, and platform-pruned import sources & output
//! destinations.
//!
//! Frontends declare their native [`PlatformCapabilities`] (defaulting to all
//! `false` for CLI / Linux / headless environments) and query
//! [`DirectionCatalog`] directly (Rust API for Linux/CLI) or via JSON
//! (`ms_workspace_call` ops `"direction-catalog"` / `"output-availability"`,
//! or `ms_core_engine` modes `"direction-catalog"` / `"output-availability"`).

use crate::engine::decisions::settings as core_settings;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Native capabilities supported by the host platform.
/// Defaults to all `false` (suitable for CLI, Linux, and headless callers).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformCapabilities {
    #[serde(default)]
    pub photos_library: bool,
    #[serde(default)]
    pub system_share: bool,
}

impl PlatformCapabilities {
    pub const fn new(photos_library: bool, system_share: bool) -> Self {
        Self {
            photos_library,
            system_share,
        }
    }

    pub const fn macos() -> Self {
        Self {
            photos_library: true,
            system_share: true,
        }
    }

    pub const fn linux() -> Self {
        Self {
            photos_library: false,
            system_share: false,
        }
    }

    pub fn from_json(v: &Value) -> Self {
        Self {
            photos_library: v["photos_library"].as_bool().unwrap_or(false),
            system_share: v["system_share"].as_bool().unwrap_or(false),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectionBadgeSpec {
    pub id: String,
    pub title: String,
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSourceAvailability {
    pub id: String,
    pub title: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputDestinationOption {
    pub id: String,
    pub title: String,
    pub enabled: bool,
    pub visible: bool,
    pub disabled_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputAvailability {
    pub direction: String,
    pub export_mode: String,
    pub allows_photos: bool,
    pub allows_folder: bool,
    pub allows_folder_and_photos: bool,
    pub allows_share: bool,
    pub allows_folder_and_share: bool,
    pub photos_unavailable_reason: Option<String>,
    pub destinations: Vec<OutputDestinationOption>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectionGroupSpec {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub is_experimental: bool,
    pub direction_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectionEntry {
    /// Preset identifier (`apple`, `honorToGoogle`, `google`, `xiaomi`, ...).
    pub id: String,
    /// Engine direction (`to-apple`, `to-android`, `android-to-android`, `honor-to-google`).
    pub direction: String,
    /// Target Android vendor (`google`, `xiaomi`, `samsung`, ...).
    pub vendor: String,
    /// UI section group (`common`, `apple-to-android`, `android-to-android`).
    pub group: String,
    /// Semantic route family (`android-to-apple`, `apple-to-android`, `android-to-android`).
    pub route_family: String,
    pub is_experimental: bool,
    /// Full preset title (e.g. `受支持照片 → Apple（实况 / HDR / 连拍）`).
    pub title: String,
    /// Short card title (e.g. `安卓 → Apple`).
    pub card_title: String,
    /// Short card note / subtitle (capability-aware).
    pub card_note: String,
    /// Detailed route description & limitations.
    pub detail: String,
    /// Import scope description (capability-aware).
    pub import_scope_description: String,
    /// Supported input formats (`["jpeg", "heic"]` or `["jpeg"]`).
    pub supported_input_formats: Vec<String>,
    /// Supported output formats (`["jpeg", "heic"]` or `["jpeg"]`).
    pub supported_output_formats: Vec<String>,
    pub supports_heic_input: bool,
    pub supports_heic_output: bool,
    pub supports_live: bool,
    pub supports_static_hdr: bool,
    pub supports_burst: bool,
    pub supports_experimental_ehdr: bool,
    pub badges: Vec<DirectionBadgeSpec>,
    pub import_sources: Vec<ImportSourceAvailability>,
    pub allows_photos_library_import: bool,
    pub photos_library_import_disabled_reason: Option<String>,
    pub output_availability: OutputAvailability,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectionCatalog {
    pub capabilities: PlatformCapabilities,
    pub groups: Vec<DirectionGroupSpec>,
    pub directions: Vec<DirectionEntry>,
}

pub const COMMON_PRESETS: [&str; 2] = ["apple", "honorToGoogle"];
pub const APPLE_TO_ANDROID_PRESETS: [&str; 7] = [
    "google", "xiaomi", "samsung", "huawei", "honor", "oppo", "vivo",
];
pub const ANDROID_TO_ANDROID_EXPERIMENTAL_PRESETS: [&str; 1] = ["googleToHonor"];

const SCOPE_TO_APPLE_LIBRARY: &str =
    "本地 JPEG / HEIC 实况、受支持的 HDR 与连拍；普通静态照片可在下一步仅处理时间或原样导出。相册来源按可用原始资源检查。";
const SCOPE_TO_ANDROID_LIBRARY: &str =
    "导入完整 Apple 实况照片（图片及同位置 MOV），或从相册选择实况；静态 HDR 按实际已支持能力处理。";
const SCOPE_ANDROID_TO_ANDROID_LIBRARY: &str =
    "仅支持已验证的 Google Motion Photo JPEG → 荣耀；从本地文件导入，不支持 HEIC 或相册来源。";
const SCOPE_HONOR_TO_GOOGLE_LIBRARY: &str =
    "仅支持已识别的荣耀实况与静态 HDR JPEG → Google（荣耀 EHDR 转 Ultra HDR 为实验功能，默认关闭）；从本地文件导入，不支持 HEIC 或相册来源。";

const SCOPE_TO_APPLE_FILES: &str =
    "本地 JPEG / HEIC 实况、受支持的 HDR 与连拍；普通静态照片可在下一步仅处理时间或原样导出。";
const SCOPE_TO_ANDROID_FILES: &str =
    "导入完整 Apple 实况照片（图片及同位置 MOV）；静态 HDR 按实际已支持能力处理。";
const SCOPE_ANDROID_TO_ANDROID_FILES: &str =
    "仅支持已验证的 Google Motion Photo JPEG → 荣耀；从本地文件导入，不支持 HEIC。";
const SCOPE_HONOR_TO_GOOGLE_FILES: &str =
    "仅支持已识别的荣耀实况与静态 HDR JPEG → Google（荣耀 EHDR 转 Ultra HDR 为实验功能，默认关闭）；从本地文件导入，不支持 HEIC。";

const REASON_LIBRARY_PLATFORM_UNSUPPORTED: &str = "当前平台不支持系统照片图库。";
const REASON_LIBRARY_LOCAL_JPEG_ONLY: &str = "当前方向只支持本地原始 JPEG";
const REASON_PHOTOS_DEST_PLATFORM_UNSUPPORTED: &str = "当前平台不支持输出到系统相册。";
const REASON_PHOTOS_DEST_UNAVAILABLE: &str = "当前方向或仅辅助视频模式不支持输出到系统相册。";
const REASON_SHARE_DEST_PLATFORM_UNSUPPORTED: &str = "当前平台不支持系统共享菜单。";
const REASON_SHARE_DEST_UNAVAILABLE: &str = "当前方向不支持系统共享菜单。";

pub fn is_experimental_preset(preset: &str) -> bool {
    !COMMON_PRESETS.contains(&preset)
}

pub fn direction_allows_photos_library_import(direction: &str, caps: PlatformCapabilities) -> bool {
    caps.photos_library && direction != "android-to-android" && direction != "honor-to-google"
}

pub fn photos_library_import_disabled_reason(
    direction: &str,
    caps: PlatformCapabilities,
) -> Option<&'static str> {
    if !caps.photos_library {
        Some(REASON_LIBRARY_PLATFORM_UNSUPPORTED)
    } else if direction == "android-to-android" || direction == "honor-to-google" {
        Some(REASON_LIBRARY_LOCAL_JPEG_ONLY)
    } else {
        None
    }
}

pub fn import_scope_description(direction: &str, caps: PlatformCapabilities) -> &'static str {
    if caps.photos_library {
        match direction {
            "to-apple" => SCOPE_TO_APPLE_LIBRARY,
            "to-android" => SCOPE_TO_ANDROID_LIBRARY,
            "android-to-android" => SCOPE_ANDROID_TO_ANDROID_LIBRARY,
            "honor-to-google" => SCOPE_HONOR_TO_GOOGLE_LIBRARY,
            _ => SCOPE_TO_APPLE_LIBRARY,
        }
    } else {
        match direction {
            "to-apple" => SCOPE_TO_APPLE_FILES,
            "to-android" => SCOPE_TO_ANDROID_FILES,
            "android-to-android" => SCOPE_ANDROID_TO_ANDROID_FILES,
            "honor-to-google" => SCOPE_HONOR_TO_GOOGLE_FILES,
            _ => SCOPE_TO_APPLE_FILES,
        }
    }
}

pub fn output_availability(
    direction: &str,
    export_mode: &str,
    caps: PlatformCapabilities,
) -> OutputAvailability {
    let exports_android = core_settings::exports_android(direction);
    let photos_supported_by_route = direction == "to-apple" && export_mode != "auxiliary-only";
    let allows_photos = caps.photos_library && photos_supported_by_route;
    let photos_reason = if !caps.photos_library {
        Some(REASON_PHOTOS_DEST_PLATFORM_UNSUPPORTED)
    } else if !photos_supported_by_route {
        Some(REASON_PHOTOS_DEST_UNAVAILABLE)
    } else {
        None
    };

    let allows_share = caps.system_share && exports_android;
    let share_reason = if !caps.system_share {
        Some(REASON_SHARE_DEST_PLATFORM_UNSUPPORTED)
    } else if !exports_android {
        Some(REASON_SHARE_DEST_UNAVAILABLE)
    } else {
        None
    };

    let destinations = vec![
        OutputDestinationOption {
            id: "photos".into(),
            title: "相册".into(),
            enabled: allows_photos,
            visible: caps.photos_library,
            disabled_reason: photos_reason.map(str::to_string),
        },
        OutputDestinationOption {
            id: "folder".into(),
            title: "文件夹".into(),
            enabled: true,
            visible: true,
            disabled_reason: None,
        },
        OutputDestinationOption {
            id: "folderAndPhotos".into(),
            title: "相册和文件夹".into(),
            enabled: allows_photos,
            visible: caps.photos_library,
            disabled_reason: photos_reason.map(str::to_string),
        },
        OutputDestinationOption {
            id: "share".into(),
            title: "共享菜单".into(),
            enabled: allows_share,
            visible: allows_share,
            disabled_reason: share_reason.map(str::to_string),
        },
        OutputDestinationOption {
            id: "folderAndShare".into(),
            title: "文件夹和共享菜单".into(),
            enabled: allows_share,
            visible: allows_share,
            disabled_reason: share_reason.map(str::to_string),
        },
    ];

    OutputAvailability {
        direction: direction.into(),
        export_mode: export_mode.into(),
        allows_photos,
        allows_folder: true,
        allows_folder_and_photos: allows_photos,
        allows_share,
        allows_folder_and_share: allows_share,
        photos_unavailable_reason: photos_reason.map(str::to_string),
        destinations,
    }
}

fn preset_title(preset: &str) -> &'static str {
    match preset {
        "apple" => "受支持照片 → Apple（实况 / HDR / 连拍）",
        "google" => "苹果实况 → Google / 通用",
        "xiaomi" => "苹果实况 → 小米",
        "samsung" => "苹果实况 → 三星",
        "huawei" => "苹果实况 → 华为",
        "honor" => "苹果实况 → 荣耀（备用）",
        "oppo" => "苹果实况 → OPPO",
        "vivo" => "苹果实况 → vivo V2",
        "googleToHonor" => "Google → 荣耀（JPEG）",
        "honorToGoogle" => "荣耀 → Google（JPEG）",
        _ => "受支持照片 → Apple（实况 / HDR / 连拍）",
    }
}

fn card_title(preset: &str) -> &'static str {
    match preset {
        "apple" => "安卓 → Apple",
        "google" => "Google / 通用",
        "xiaomi" => "小米",
        "samsung" => "三星",
        "huawei" => "华为",
        "honor" => "荣耀（备用）",
        "oppo" => "OPPO",
        "vivo" => "vivo V2",
        "googleToHonor" => "Google → 荣耀",
        "honorToGoogle" => "荣耀 → Google",
        _ => "安卓 → Apple",
    }
}

fn card_note(preset: &str, caps: PlatformCapabilities) -> &'static str {
    match preset {
        "apple" => "安卓实况、静态 HDR 与荣耀/华为 JPEG 连拍",
        "honorToGoogle" | "googleToHonor" => {
            if caps.photos_library {
                "仅本地文件；不支持 HEIC、相册或连拍"
            } else {
                "仅本地文件；不支持 HEIC 或连拍"
            }
        }
        _ => "Apple 实况 · 静态 HDR · 不支持连拍",
    }
}

fn preset_detail(preset: &str, supports_heic_output: bool) -> String {
    match preset {
        "apple" => "受支持实况、静态 HDR 与荣耀/华为同格式 JPEG 连拍 → Apple；实验支持 Google 原始文件名及三星 SEF JPEG 连拍。".into(),
        "googleToHonor" => "Google → 荣耀：仅支持已验证的 Google Motion Photo JPEG；不支持 HEIC。安卓互转仅此方向和荣耀 → Google。".into(),
        "honorToGoogle" => "荣耀 → Google：仅支持已识别荣耀实况 JPEG；静态 HDR 独立输出单图，具体支持以照片检查结果为准；不支持 HEIC。".into(),
        _ => {
            let title = preset_title(preset);
            let formats = if supports_heic_output {
                "JPEG / HEIC"
            } else {
                "仅 JPEG"
            };
            format!("{title}；{formats}。本地静态 HDR 独立处理，具体支持以照片检查结果为准。")
        }
    }
}

fn badge(id: &str, title: &str, muted: bool) -> DirectionBadgeSpec {
    DirectionBadgeSpec {
        id: id.into(),
        title: title.into(),
        muted,
    }
}

fn preset_badges(preset: &str, supports_heic_output: bool) -> Vec<DirectionBadgeSpec> {
    match preset {
        "apple" => vec![
            badge("live", "实况", false),
            badge("static-hdr", "静态 HDR", false),
            badge("burst", "连拍", false),
            badge("exp-ehdr", "实验 EHDR", true),
        ],
        "honorToGoogle" => vec![
            badge("live", "实况", false),
            badge("static-hdr", "静态 HDR", false),
            badge("jpeg-only", "仅 JPEG", false),
            badge("exp-ehdr", "实验 EHDR", true),
        ],
        "googleToHonor" => vec![
            badge("experimental", "实验", true),
            badge("live", "实况", false),
            badge("jpeg-only", "仅 JPEG", false),
        ],
        _ => vec![
            badge("experimental", "实验", true),
            badge(
                if supports_heic_output {
                    "jpeg-heic"
                } else {
                    "jpeg"
                },
                if supports_heic_output {
                    "JPEG / HEIC"
                } else {
                    "JPEG"
                },
                false,
            ),
        ],
    }
}

fn build_entry(preset: &str, caps: PlatformCapabilities) -> DirectionEntry {
    let direction = core_settings::preset_direction(preset);
    let vendor = core_settings::preset_vendor(preset);
    let is_experimental = is_experimental_preset(preset);
    let (group, route_family) = match preset {
        "apple" => ("common", "android-to-apple"),
        "honorToGoogle" => ("common", "android-to-android"),
        "googleToHonor" => ("android-to-android", "android-to-android"),
        _ => ("apple-to-android", "apple-to-android"),
    };
    let supports_heic_input = matches!(direction, "to-apple" | "to-android");
    let supports_heic_output = match direction {
        "to-apple" => true,
        "to-android" => core_settings::supports_heic(vendor),
        _ => false,
    };
    let supported_input_formats = if supports_heic_input {
        vec!["jpeg".into(), "heic".into()]
    } else {
        vec!["jpeg".into()]
    };
    let supported_output_formats = if supports_heic_output {
        vec!["jpeg".into(), "heic".into()]
    } else {
        vec!["jpeg".into()]
    };
    let allows_library = direction_allows_photos_library_import(direction, caps);
    let library_reason = photos_library_import_disabled_reason(direction, caps).map(str::to_string);
    let import_sources = vec![
        ImportSourceAvailability {
            id: "files".into(),
            title: "本地文件或文件夹".into(),
            enabled: true,
            disabled_reason: None,
        },
        ImportSourceAvailability {
            id: "photos_library".into(),
            title: "系统照片图库".into(),
            enabled: allows_library,
            disabled_reason: library_reason.clone(),
        },
    ];

    DirectionEntry {
        id: preset.into(),
        direction: direction.into(),
        vendor: vendor.into(),
        group: group.into(),
        route_family: route_family.into(),
        is_experimental,
        title: preset_title(preset).into(),
        card_title: card_title(preset).into(),
        card_note: card_note(preset, caps).into(),
        detail: preset_detail(preset, supports_heic_output),
        import_scope_description: import_scope_description(direction, caps).into(),
        supported_input_formats,
        supported_output_formats,
        supports_heic_input,
        supports_heic_output,
        supports_live: true,
        supports_static_hdr: direction != "android-to-android",
        supports_burst: direction == "to-apple",
        supports_experimental_ehdr: matches!(direction, "to-apple" | "honor-to-google"),
        badges: preset_badges(preset, supports_heic_output),
        import_sources,
        allows_photos_library_import: allows_library,
        photos_library_import_disabled_reason: library_reason,
        output_availability: output_availability(direction, "livephoto", caps),
    }
}

impl DirectionCatalog {
    /// Build the full direction catalog pruned for the caller's platform capabilities.
    pub fn for_platform(caps: PlatformCapabilities) -> Self {
        let groups = vec![
            DirectionGroupSpec {
                id: "common".into(),
                title: "常用方向".into(),
                subtitle: "已验证的主要迁移路线".into(),
                is_experimental: false,
                direction_ids: COMMON_PRESETS.iter().map(|s| (*s).to_string()).collect(),
            },
            DirectionGroupSpec {
                id: "apple-to-android".into(),
                title: "苹果到安卓".into(),
                subtitle: "Apple 实况 · 静态 HDR · 不支持连拍".into(),
                is_experimental: true,
                direction_ids: APPLE_TO_ANDROID_PRESETS
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            },
            DirectionGroupSpec {
                id: "android-to-android".into(),
                title: "安卓到安卓".into(),
                subtitle: "仅支持定向 JPEG 路线".into(),
                is_experimental: true,
                direction_ids: ANDROID_TO_ANDROID_EXPERIMENTAL_PRESETS
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            },
        ];

        let directions = core_settings::PRESETS
            .iter()
            .map(|preset| build_entry(preset, caps))
            .collect();

        Self {
            capabilities: caps,
            groups,
            directions,
        }
    }

    pub fn entry(&self, preset_id: &str) -> Option<&DirectionEntry> {
        self.directions.iter().find(|d| d.id == preset_id)
    }

    pub fn group(&self, group_id: &str) -> Option<&DirectionGroupSpec> {
        self.groups.iter().find(|g| g.id == group_id)
    }
}

/// JSON response for `direction-catalog`.
pub fn catalog_json(req: &Value) -> Value {
    let caps = req
        .get("capabilities")
        .map(PlatformCapabilities::from_json)
        .unwrap_or_default();
    serde_json::to_value(DirectionCatalog::for_platform(caps))
        .unwrap_or_else(|_| json!({"error": "Failed to serialize direction catalog"}))
}

/// JSON response for `output-availability`.
pub fn output_availability_json(req: &Value) -> Value {
    let caps = req
        .get("capabilities")
        .map(PlatformCapabilities::from_json)
        .unwrap_or_default();
    let direction = req["direction"].as_str().unwrap_or("to-apple");
    let export_mode = req["export_mode"].as_str().unwrap_or("livephoto");
    serde_json::to_value(output_availability(direction, export_mode, caps))
        .unwrap_or_else(|_| json!({"error": "Failed to serialize output availability"}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_capabilities_are_all_false() {
        let caps = PlatformCapabilities::default();
        assert!(!caps.photos_library);
        assert!(!caps.system_share);
        assert_eq!(caps, PlatformCapabilities::linux());
    }

    #[test]
    fn catalog_covers_all_presets_and_groups() {
        let mac = DirectionCatalog::for_platform(PlatformCapabilities::macos());
        assert_eq!(mac.directions.len(), core_settings::PRESETS.len());
        assert_eq!(mac.groups.len(), 3);

        let common = mac.group("common").unwrap();
        assert!(!common.is_experimental);
        assert_eq!(common.direction_ids, vec!["apple", "honorToGoogle"]);

        let a2a = mac.group("apple-to-android").unwrap();
        assert!(a2a.is_experimental);
        assert_eq!(a2a.direction_ids.len(), 7);

        let and2and = mac.group("android-to-android").unwrap();
        assert!(and2and.is_experimental);
        assert_eq!(and2and.direction_ids, vec!["googleToHonor"]);

        let mut grouped_ids: Vec<&str> = mac
            .groups
            .iter()
            .flat_map(|g| g.direction_ids.iter().map(String::as_str))
            .collect();
        grouped_ids.sort();
        let mut all_ids: Vec<&str> = mac.directions.iter().map(|d| d.id.as_str()).collect();
        all_ids.sort();
        assert_eq!(grouped_ids, all_ids);
    }

    #[test]
    fn macos_capabilities_gate_import_and_output_by_direction() {
        let mac = DirectionCatalog::for_platform(PlatformCapabilities::macos());

        let apple = mac.entry("apple").unwrap();
        assert!(!apple.is_experimental);
        assert_eq!(apple.route_family, "android-to-apple");
        assert!(apple.supports_heic_input && apple.supports_heic_output);
        assert!(apple.supports_burst && apple.supports_experimental_ehdr);
        assert!(apple.allows_photos_library_import);
        assert!(apple.output_availability.allows_photos);
        assert!(apple.output_availability.allows_folder_and_photos);
        assert!(!apple.output_availability.allows_share);
        assert!(!apple.output_availability.allows_folder_and_share);

        let honor = mac.entry("honorToGoogle").unwrap();
        assert!(!honor.is_experimental);
        assert!(!honor.supports_heic_input && !honor.supports_heic_output);
        assert!(!honor.supports_burst && honor.supports_experimental_ehdr);
        assert!(!honor.allows_photos_library_import);
        assert!(honor.photos_library_import_disabled_reason.is_some());
        assert!(!honor.output_availability.allows_photos);
        assert!(honor.output_availability.allows_share);
        assert!(honor.output_availability.allows_folder_and_share);

        let samsung = mac.entry("samsung").unwrap();
        assert!(samsung.is_experimental);
        assert!(samsung.supports_heic_input && samsung.supports_heic_output);
        assert!(samsung.allows_photos_library_import);
        assert!(!samsung.output_availability.allows_photos);
        assert!(samsung.output_availability.allows_share);
        assert!(samsung.badges.iter().any(|b| b.title == "JPEG / HEIC"));

        let google = mac.entry("google").unwrap();
        assert!(google.supports_heic_input && !google.supports_heic_output);
        assert!(google.badges.iter().any(|b| b.title == "JPEG"));
    }

    #[test]
    fn linux_cli_capabilities_prune_photos_and_share_everywhere() {
        let linux = DirectionCatalog::for_platform(PlatformCapabilities::linux());
        for entry in &linux.directions {
            assert!(
                !entry.allows_photos_library_import,
                "{} must not allow photos library import on Linux",
                entry.id
            );
            assert!(entry.photos_library_import_disabled_reason.is_some());
            assert!(
                !entry.output_availability.allows_photos,
                "{} must not allow photos output on Linux",
                entry.id
            );
            assert!(
                !entry.output_availability.allows_share,
                "{} must not allow system share on Linux",
                entry.id
            );
            assert!(entry.output_availability.allows_folder);
            assert!(entry
                .import_sources
                .iter()
                .any(|s| s.id == "files" && s.enabled));
            assert!(entry
                .import_sources
                .iter()
                .any(|s| s.id == "photos_library" && !s.enabled));
        }
        let honor = linux.entry("honorToGoogle").unwrap();
        assert!(!honor.card_note.contains("相册"));
    }

    #[test]
    fn auxiliary_only_disables_photos_even_on_macos() {
        let aux = output_availability("to-apple", "auxiliary-only", PlatformCapabilities::macos());
        assert!(!aux.allows_photos);
        assert!(!aux.allows_folder_and_photos);
        assert!(aux.allows_folder);
        assert!(!aux.allows_share);
        assert_eq!(
            aux.photos_unavailable_reason.as_deref(),
            Some(REASON_PHOTOS_DEST_UNAVAILABLE)
        );
    }

    #[test]
    fn json_endpoints_default_to_empty_capabilities() {
        let v = catalog_json(&json!({}));
        assert_eq!(v["capabilities"]["photos_library"], false);
        assert_eq!(v["capabilities"]["system_share"], false);
        assert_eq!(v["directions"].as_array().unwrap().len(), 10);

        let mac = catalog_json(&json!({
            "capabilities": {"photos_library": true, "system_share": true}
        }));
        assert_eq!(mac["capabilities"]["photos_library"], true);
        let apple = mac["directions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == "apple")
            .unwrap();
        assert_eq!(apple["allows_photos_library_import"], true);
    }
}
