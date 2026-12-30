//! Apple still/movie pairing, source selection and exact cover-time resolution.
use crate::engine::paths::{self, extension};
use crate::engine::scanrow::ScanRow;
use crate::engine::{failure, identity::SourceVersion, read_mapped, InputBytes, StopToken};
use crate::live::{self, TimeDomain};
use crate::model::Cover;
use crate::mp4::Movie;
use crate::{apple_hdr, live2motion, remux, Error, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const VIDEO_EXTENSIONS: [&str; 2] = ["mov", "mp4"];

/// A Live Photo still and its movie, with the cover frame.
#[derive(Clone, Debug)]
pub struct Pair {
    pub still: PathBuf,
    pub movie: PathBuf,
    pub identifier: String,
    /// Cover frame's media time, microseconds (rounded).
    pub cover_us: i64,
    /// Cover frame's media time, seconds (exact ratio).
    pub cover_seconds: f64,
    /// Presentation-sorted frame index of the cover.
    pub frame: usize,
}

pub fn image_identifier(still: &[u8]) -> Result<String> {
    match live::still_content_identifier(still) {
        Ok(Some(id)) if !id.is_empty() => Ok(id),
        _ => failure("照片缺少 Apple 实况内容标识；请从「照片」导出完整原片与配对视频"),
    }
}

pub fn video_identifier(movie: &[u8]) -> Result<String> {
    match remux::read_content_identifier(movie) {
        Ok(Some(id)) => Ok(id),
        _ => failure("视频缺少唯一实况内容标识"),
    }
}

fn siblings(of: &Path, exts: &[&str]) -> Result<Vec<PathBuf>> {
    let dir = of.parent().unwrap_or(Path::new("."));
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).map_err(|e| crate::engine::io_error(dir, e))? {
        let Ok(e) = e else { continue };
        let p = e.path();
        if exts.contains(&extension(&p).as_str()) && p.is_file() {
            out.push(p);
        }
    }
    out.sort();
    Ok(out)
}

type Candidates = HashMap<String, Vec<(PathBuf, Option<SourceVersion>)>>;
struct IndexedDirectory {
    version: Option<SourceVersion>,
    movies: Candidates,
}

type DirectoryIndex = OnceLock<Result<IndexedDirectory>>;

/// One identifier index per directory for a scan or conversion job.
#[derive(Default)]
pub(crate) struct PairIndex {
    directories: Mutex<HashMap<PathBuf, Arc<DirectoryIndex>>>,
}

impl PairIndex {
    fn directory(&self, path: &Path) -> Arc<DirectoryIndex> {
        let dir = path.parent().unwrap_or(Path::new("."));
        self.directories
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(dir.to_path_buf())
            .or_default()
            .clone()
    }
}

fn index_movies(
    still: &Path,
    wanted: &str,
    mapped_match: &mut Option<InputBytes>,
    token: &StopToken,
) -> Result<IndexedDirectory> {
    let folder = still.parent().unwrap_or(Path::new("."));
    let version = SourceVersion::read_directory(folder);
    let mut index = Candidates::new();
    for path in siblings(still, &VIDEO_EXTENSIONS)? {
        if token.is_cancelled() {
            return failure("已停止配对");
        }
        let version = SourceVersion::read(&path);
        if let Ok(bytes) = read_mapped(&path) {
            if let Ok(id) = video_identifier(&bytes) {
                if id == wanted && mapped_match.is_none() {
                    *mapped_match = Some(bytes);
                }
                index.entry(id).or_default().push((path, version));
            }
        }
    }
    if SourceVersion::read_directory(folder) != version {
        return failure("配对范围发生变化");
    }
    Ok(IndexedDirectory {
        version,
        movies: index,
    })
}

pub fn pair(still_path: &Path, domain: &str) -> Result<Pair> {
    pair_indexed(still_path, domain, &PairIndex::default(), &StopToken::new())
}

pub(crate) fn pair_indexed(
    still_path: &Path,
    domain: &str,
    index: &PairIndex,
    token: &StopToken,
) -> Result<Pair> {
    let still = read_mapped(still_path)?;
    pair_media(still_path, &still, domain, index, token).map(|(pair, _, _)| pair)
}

/// Keep the movie and version used for cover resolution available to callers
/// that must read the same media for hashing or conversion.
pub(crate) fn pair_media(
    still_path: &Path,
    still: &[u8],
    domain: &str,
    index: &PairIndex,
    token: &StopToken,
) -> Result<(Pair, InputBytes, Option<SourceVersion>)> {
    pair_media_with_movie(still_path, still, domain, index, token)
        .map(|(pair, data, version, _)| (pair, data, version))
}

pub(crate) fn pair_media_with_movie(
    still_path: &Path,
    still: &[u8],
    domain: &str,
    index: &PairIndex,
    token: &StopToken,
) -> Result<(Pair, InputBytes, Option<SourceVersion>, Movie)> {
    if token.is_cancelled() {
        return failure("已停止配对");
    }
    let id = image_identifier(still)?;
    let directory = index.directory(still_path);
    // The worker building the index can also use the movie it just inspected.
    // Keep the mapping local so directories do not retain open media after pairing.
    let mut mapped_match = None;
    let candidates = directory
        .get_or_init(|| index_movies(still_path, &id, &mut mapped_match, token))
        .as_ref()
        .map_err(Clone::clone)?;
    if SourceVersion::read_directory(still_path.parent().unwrap_or(Path::new(".")))
        != candidates.version
    {
        return failure("配对范围发生变化");
    }
    let matches = candidates
        .movies
        .get(&id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let [(movie_path, version)] = matches else {
        return failure(if matches.is_empty() {
            "未找到内容标识匹配的视频；仅分享静态图不能恢复实况"
        } else {
            "多个视频使用同一内容标识，请将正确配对单独放入文件夹"
        });
    };
    let mov = match mapped_match {
        Some(bytes) => bytes,
        None => {
            let bytes = read_mapped(movie_path)?;
            if video_identifier(&bytes)? != id {
                return failure("配对视频已变化，请重新扫描");
            }
            bytes
        }
    };
    if SourceVersion::read(movie_path) != *version {
        return failure("配对视频已变化，请重新扫描");
    }
    let parsed = Movie::parse(&mov)?;
    let marker = match live2motion::mett_cover_time_in(&mov, &parsed) {
        Ok(Some(t)) => t,
        _ => return failure("实况视频缺少唯一有效 still-image-time 封面标记"),
    };
    let video = parsed.video(0).map_err(|_| Error::new("实况缺少视频轨"))?;
    if video.samples.samples.is_empty() {
        return failure("视频没有有效画面");
    }
    let domain = match domain {
        "media" => TimeDomain::Media,
        "presentation" => TimeDomain::Presentation,
        _ => TimeDomain::Auto,
    };
    let cover =
        live::resolve_cover_in(&mov, &parsed, Cover::Time(marker), domain, 0).map_err(|_| {
            Error::new("封面时间越界或编辑时间线存在歧义；未使用中点猜测，请检查高级时间域选项")
        })?;
    let sorted = crate::cover::sorted_presentation(&video.samples);
    let pts = sorted[cover.frame].0;
    let ts = video.samples.timescale.max(1) as f64;
    let pair = Pair {
        still: still_path.to_path_buf(),
        movie: movie_path.clone(),
        identifier: id,
        cover_us: cover.frame_time_us,
        cover_seconds: pts as f64 / ts,
        frame: cover.frame,
    };
    Ok((pair, mov, *version, parsed))
}

#[derive(Default)]
pub(crate) struct StillIndex(HashMap<PathBuf, HashMap<String, Vec<PathBuf>>>);

impl StillIndex {
    pub(crate) fn matched_still(&mut self, movie: &Path, token: &StopToken) -> Result<PathBuf> {
        let id = video_identifier(&read_mapped(movie)?)?;
        let parent = movie.parent().unwrap_or(Path::new(".")).to_path_buf();
        if let std::collections::hash_map::Entry::Vacant(entry) = self.0.entry(parent.clone()) {
            let mut index = HashMap::<String, Vec<PathBuf>>::new();
            for path in siblings(movie, &paths::PHOTO_EXTENSIONS)? {
                if token.is_cancelled() {
                    return failure("已停止配对");
                }
                if let Ok(bytes) = read_mapped(&path) {
                    if let Ok(id) = image_identifier(&bytes) {
                        index.entry(id).or_default().push(path);
                    }
                }
            }
            entry.insert(index);
        }
        let matching = self.0[&parent]
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let [image] = matching else {
            return failure("所选视频缺少唯一匹配的静态照片");
        };
        Ok(image.clone())
    }
}

/// Swift `AndroidExport.selection`: a chosen movie stands for its still.
pub fn selection(sources: &[PathBuf]) -> Result<(PathBuf, Vec<PathBuf>)> {
    let mut images = Vec::new();
    let mut stills = StillIndex::default();
    let token = StopToken::new();
    for source in sources {
        if VIDEO_EXTENSIONS.contains(&extension(source).as_str()) {
            images.push(stills.matched_still(source, &token)?);
        } else {
            images.extend(paths::files(source)?);
        }
    }
    if images.is_empty() {
        return failure("未找到完整实况照片");
    }
    paths::selection(&images)
}

/// Swift `AndroidExport.scanFile`.
pub fn scan_file(path: &Path, relative: &str) -> ScanRow {
    scan_file_with_native(&crate::platform::SystemNative, path, relative)
}

pub fn scan_file_with_native(
    native: &dyn crate::engine::Native,
    path: &Path,
    relative: &str,
) -> ScanRow {
    scan_indexed(
        native,
        path,
        relative,
        &PairIndex::default(),
        &StopToken::new(),
    )
}

pub(crate) fn scan_indexed(
    native: &dyn crate::engine::Native,
    path: &Path,
    relative: &str,
    index: &PairIndex,
    token: &StopToken,
) -> ScanRow {
    let result = (|| -> Result<(Pair, bool)> {
        let still = read_mapped(path)?;
        let (p, _, _) = pair_media(path, &still, "auto", index, token)?;
        let has_map = apple_hdr::read(&still)
            .map(|r| r.maker.has_33)
            .unwrap_or(false);
        Ok((p, has_map))
    })();
    match result {
        Ok((p, has_map)) => ScanRow {
            source: path.to_path_buf(),
            relative: relative.to_string(),
            is_motion: true,
            hdr: if has_map { "Apple HDR" } else { "原始图像" }.into(),
            cover: format!("{:.6} 秒", p.cover_seconds),
            detail: "实况内容标识匹配；封面来自视频 timed metadata".into(),
            manufacturer: "苹果".into(),
            manufacturer_detail: "配对依据：Apple ContentIdentifier".into(),
            ..ScanRow::default()
        },
        Err(e) => {
            let row = crate::engine::scanrow::scan_file(native, path, relative, None);
            if row.is_static_hdr() || row.burst.is_some() {
                return row;
            }
            ScanRow {
                source: path.to_path_buf(),
                relative: relative.to_string(),
                is_motion: false,
                hdr: "—".into(),
                cover: "—".into(),
                detail: e.0,
                manufacturer: "苹果 / 待检查".into(),
                ..ScanRow::default()
            }
        }
    }
}
