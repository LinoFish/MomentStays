import Foundation
import AVFoundation
import CryptoKit
import ImageIO
import CoreGraphics
import Darwin

struct ManualCoverChoice: Codable, Equatable {
    let source_sha256: String
    let source_version: String
    let track_index: Int
    let frame_index: Int
    var json: [String:Any] { ["source_sha256":source_sha256,"source_version":source_version,"track_index":track_index,"frame_index":frame_index] }
}

typealias OutputTimeProcessor = (URL, URL, [String:Any]) throws -> [String:Any]

struct ConversionOptions {
    var direction = "to-apple"
    var android = AndroidOptions()
    var legacyHDR = false
    var honorEHDR = false
    var missingTime = "error"
    var timeDomain = "auto"
    var videoTrack = "primary"
    var outputMode = "livephoto"
    var repairAuxiliaryDuration = false
    var exportDataFiles = true
    var exifFileTimes = false
    var photoTime: [String:Any]?
    var photoTimeOriginalNames: [String:String] = [:]
    var coverIndex: Int?
    var coverSelections: [String:Int] = [:]
    var candidateDelivery = "static"
    var burstPlans: [BurstGroup] = []
    var burstChoices: [String:BurstChoice] = [:]
    var manualCover: ManualCoverChoice?
    var manualCovers: [String:ManualCoverChoice] = [:]
    var json: [String:Any] {
        var value = baseJSON
        if let time = photoTime { value["photo_time"] = time }
        return value
    }
    private var baseJSON: [String:Any] {
        if direction == "honor-to-google" { var r: [String:Any] = ["direction":direction,"legacy_hdr":legacyHDR,"hdr_policy":"supported-private-hdr-2","export_data_files":exportDataFiles]; if honorEHDR { r["honor_ehdr"] = true }; if exifFileTimes { r["exif_file_times"] = true }; return r }
        if direction == "android-to-android" { var r: [String:Any] = ["direction":direction,"target":"honor","layout":AndroidTransfer.revision,"vendor":"google","container":"jpeg","export_data_files":exportDataFiles]; if exifFileTimes { r["exif_file_times"] = true }; return r }
        if direction == "to-android" { var r: [String:Any] = ["direction":direction,"android":android.json,"legacy_hdr":legacyHDR,"hdr_policy":"supported-private-hdr-2","time_domain":timeDomain,"export_data_files":exportDataFiles]; if honorEHDR { r["honor_ehdr"] = true }; if exifFileTimes { r["exif_file_times"] = true }; return r }
        var result: [String:Any] = ["legacy_hdr": legacyHDR ? "auto" : "preserve", "missing_time": missingTime, "time_domain": timeDomain,
            "video_track":videoTrack,"output_mode":outputMode,"repair_auxiliary_duration":outputMode != "livephoto" && repairAuxiliaryDuration,"export_data_files":exportDataFiles]
        if honorEHDR { result["honor_ehdr"] = true }
        if exifFileTimes { result["exif_file_times"] = true }
        if let index = coverIndex { result["cover_candidate_index"] = index }
        if outputMode == "livephoto+candidates" && candidateDelivery != "static" { result["candidate_delivery"] = candidateDelivery }
        if let choice = manualCover { result["manual_cover"] = choice.json }
        return result
    }
}

enum ExistingOutputDecision { case resume, skip, overwrite, cancel }

final class StopToken {
    let rustToken = ms_stop_new()!
    deinit { ms_stop_free(rustToken) }
    private let lock = NSLock()
    private var stopped = false
    func cancel() { lock.lock(); stopped = true;
        ms_stop_cancel(rustToken)
 lock.unlock() }
    var isCancelled: Bool { lock.lock(); defer { lock.unlock() }; return stopped }
}

// Rust owns grouping, evidence, ordering and plans; these are transport/UI values.
struct BurstFrame: Codable, Equatable {
    let group_id: String
    let source_group: String
    let index: Int
    let source_cover: Bool
    let source_sha256: String?
    let supported: Bool
    let reason: String
    var source_format: String? = nil
    var google_group: String? = nil
    var vendor_group: String? = nil
}
struct BurstMember: Codable, Equatable, Identifiable {
    let source: String
    let index: Int
    let source_cover: Bool
    let version: String?
    let source_sha256: String?
    var google_group: String? = nil
    var vendor_group: String? = nil
    var id: String { source }
}
struct BurstGroup: Codable, Equatable, Identifiable {
    let id: String
    let label: String
    let members: [BurstMember]
    let signature: String
    let representative: String?
    let reason: String
    let ordered: Bool
    let has_gaps: Bool?
    let supported: Bool
    let source_cover_count: Int
    var source_format: String? = nil
}
struct BurstChoice: Codable, Equatable {
    var signature: String
    var representative: String?
    var independent = false
}
func transportJSON<T: Encodable>(_ value: T) -> Any? {
    (try? JSONEncoder().encode(value)).flatMap { try? JSONSerialization.jsonObject(with:$0) }
}

struct ScanRow {
    let source: URL
    let relative: String
    let isMotion: Bool
    let hdr: String
    let cover: String
    let detail: String
    var manufacturer: String = "未知"
    var manufacturerDetail: String = ""
    var confirmedStatic = false
    var version: SourceVersion?
    var burst: BurstFrame? = nil
    var captureTimeMissing: Bool? = nil
    var privateHDRSupported: Bool? = nil
    var privateHDRReason: String? = nil
    // Stable HDR code from the Rust row (`hdr_kind`, core/src/engine/decisions/hdr_kind.rs);
    // `hdr` stays display text. Rows built in Swift (placeholders, errors) have no code and
    // fall back to the label, so both paths give the same answer.
    var hdrKind: String? = nil
    // Static HDR, convertibility and queue state come from the core (`queue-state`,
    // PhotoQueueItem.coreQueueStates).
    var isHonorPrivateHDR: Bool { hdrKind.map { $0 == "honor_private" } ?? (hdr == "荣耀私有 HDR") }
}

// A batch-local reuse check, including inode and change time. Never persisted as
// proof of content identity; conversion still hashes its input and output.
struct SourceVersion: Equatable {
    let device: Int32
    let inode: UInt64
    let size: Int64
    let modified: timespec
    let changed: timespec
    static func read(_ url: URL) -> SourceVersion? {
        var value = stat()
        guard lstat(url.path, &value) == 0, (value.st_mode & S_IFMT) == S_IFREG else { return nil }
        return SourceVersion(device:value.st_dev,inode:value.st_ino,size:value.st_size,modified:value.st_mtimespec,changed:value.st_ctimespec)
    }
    static func readDirectory(_ url:URL) -> SourceVersion? {
        var value = stat()
        guard lstat(url.path,&value) == 0, (value.st_mode & S_IFMT) == S_IFDIR else { return nil }
        return SourceVersion(device:value.st_dev,inode:value.st_ino,size:value.st_size,modified:value.st_mtimespec,changed:value.st_ctimespec)
    }
    static func == (a: Self, b: Self) -> Bool {
        a.device == b.device && a.inode == b.inode && a.size == b.size &&
        a.modified.tv_sec == b.modified.tv_sec && a.modified.tv_nsec == b.modified.tv_nsec &&
        a.changed.tv_sec == b.changed.tv_sec && a.changed.tv_nsec == b.changed.tv_nsec
    }
}

/// Host facts for the shared Rust core's batch scheduling decisions
/// (core/src/engine/decisions/scheduling.rs): a `scan` / `batch` request without
/// `concurrency` gets its worker count from them (one per scan or batch, no extra
/// bridge call), and `engine::batch::perform` admits weighted work under the core's
/// memory budget. Reading the CPU count, physical memory and thermal state stays here.
enum CoreScheduling {
    static func thermal(_ state: ProcessInfo.ThermalState) -> String {
        switch state {
        case .nominal: return "nominal"
        case .fair: return "fair"
        case .serious: return "serious"
        case .critical: return "critical"
        @unknown default: return "nominal"
        }
    }
    static func host(_ info: ProcessInfo = .processInfo) -> [String:Any] {
        ["cpus":info.activeProcessorCount,"physical_memory":info.physicalMemory,"thermal":thermal(info.thermalState)]
    }
    /// `concurrency` when the caller chose one, else the host facts for the core.
    static func apply(_ concurrency: Int?, to request: inout [String:Any]) {
        if let concurrency { request["concurrency"] = concurrency } else { request["host"] = host() }
    }
}

struct BatchProgress {
    let index: Int
    let total: Int
    let relative: String
    let status: String
    let detail: String
}

struct BatchOutcome {
    let counts: [String:Int]
    let report: URL?
    let reportData: [String:Any]
    let cancelled: Bool
    /// The `batch-outcome` reply the run answered in the same call (asked with `outcome`).
    var outcome: [String:Any]? = nil
}

/// What a finished batch's report rows mean, decided by the shared Rust core in one call
/// (`batch-outcome`, core/src/engine/decisions/batch_outcome.rs): per row its category
/// (`converted|resumed|copied|skipped|static|failed`), whether it is an unchanged copy, its
/// result files (the names the manifest lists, else the names a conversion writes for the
/// output mode and a chosen cover) and its candidate photo/movie pairs; the counts as shown,
/// the summary (static photos apart from the skipped ones) and the completion status.
enum CoreBatchOutcome {
    static func reply(_ outcome: BatchOutcome, outputMode: String? = nil, coverSources: [String] = []) -> [String:Any] {
        var request: [String:Any] = ["mode":"batch-outcome","files":outcome.reportData["files"] ?? [Any](),"counts":outcome.counts,
                                     "cancelled":outcome.cancelled,"cover_sources":coverSources]
        if let outputMode { request["output_mode"] = outputMode }
        return (try? RustCore.engine(request)) ?? [:]
    }
}

enum NativeBatch {
    static func normalized(_ url: URL) -> URL { url.standardizedFileURL.resolvingSymlinksInPath() }
    static func root(_ url: URL) -> URL {
        (try? url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true ? url : url.deletingLastPathComponent()
    }
    static func relative(_ source: URL, root: URL) throws -> String {
        let sourcePath = normalized(source).path, rootPath = normalized(root).path
        let prefix = rootPath.hasSuffix("/") ? rootPath : rootPath + "/"
        guard sourcePath.hasPrefix(prefix) else { throw Failure("输入文件位于所选目录之外：\(sourcePath) / \(rootPath)") }
        return String(sourcePath.dropFirst(prefix.count))
    }
    static func scan(source: URL, token: StopToken, progress: @escaping (Int,Int)->Void) throws -> [ScanRow] {
        try scan(sources: [source], token: token, progress: progress)
    }
    static func scan(sources: [URL], direction:String = "to-apple", token: StopToken,
                     concurrency: Int? = nil, rowsReady: (([ScanRow])->Void)? = nil,
                     progress: @escaping (Int,Int)->Void) throws -> [ScanRow] {
        var req: [String:Any] = ["mode":"scan","inputs":sources.map { $0.path },"direction":direction,"full_rows":true]
        CoreScheduling.apply(concurrency,to:&req)
        let value = try RustCore.engine(req,token:token,progress:{ progress($0.index,$0.total) },rows:rowsReady)
        return (value["rows"] as? [[String:Any]] ?? []).compactMap(RustCore.scanRow)
    }
    static func scanFile(_ file: URL, relative: String, bytes: [UInt8]? = nil, parsed: Result<NativeMotionPhoto,Error>? = nil) -> ScanRow {
        return RustCore.scanFile(file,relative:relative,direction:"to-apple")
    }
    static func hashFile(_ url: URL) throws -> String {
        // Streaming avoids retaining an additional copy of each original photo.
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        var hash = SHA256()
        while let data = try handle.read(upToCount: 1024 * 1024), !data.isEmpty { hash.update(data: data) }
        return hex(hash.finalize())
    }
    static func run(source: URL, output: URL, options: ConversionOptions, token: StopToken,
                    progress: @escaping (BatchProgress)->Void) throws -> BatchOutcome {
        try run(sources:[source],output:output,options:options,token:token,progress:progress)
    }
    static func run(sources: [URL], output: URL, options: ConversionOptions, token: StopToken,
                    scanRows: [ScanRow]? = nil, concurrency: Int? = nil,
                    existingOutput: ((URL,URL)->ExistingOutputDecision)? = nil,
                    outputTimes: OutputTimeProcessor? = nil, outcome: [String:Any]? = nil,
                    progress: @escaping (BatchProgress)->Void) throws -> BatchOutcome {
        return try RustCore.run(sources:sources,output:output,options:options,token:token,scanRows:scanRows,
            concurrency:concurrency,existing:existingOutput,outputTimes:outputTimes,outcome:outcome,progress:progress)
    }
}


/// Input selection and output validation decided by the shared Rust core
/// (core/src/engine/decisions/selection.rs: request modes `input-files`,
/// `input-selection`, `validate-output`). A URL travels as its path plus
/// `hasDirectoryPath`, which Swift URL equality depends on.
enum CoreInputSelection {
    static func json(_ url: URL) -> [String:Any] { ["path":url.path,"dir":url.hasDirectoryPath] }
    static func files(_ source: URL) throws -> [URL] {
        let v = try RustCore.engine(["mode":"input-files","input":json(source)])
        guard let files = v["files"] as? [String] else { throw Failure("Rust engine: invalid input files") }
        return files.map { URL(fileURLWithPath:$0,isDirectory:false) }
    }
    static func selection(_ sources: [URL], android: Bool = false) throws -> (base: URL, entries: [URL]) {
        let v = try RustCore.engine(["mode":"input-selection","inputs":sources.map { json($0) },"android":android])
        guard let base = v["base"] as? [String:Any], let path = base["path"] as? String,
              let entries = v["entries"] as? [String] else { throw Failure("Rust engine: invalid input selection") }
        return (URL(fileURLWithPath:path,isDirectory:base["dir"] as? Bool ?? true),
                entries.map { URL(fileURLWithPath:$0,isDirectory:false) })
    }
    static func validateOutput(sources: [URL], output: URL) throws {
        _ = try RustCore.engine(["mode":"validate-output","inputs":sources.map { json($0) },"output":json(output)])
    }
}

extension SourceVersion {
    var manualSignature: String {
        let modifiedNS = Int64(modified.tv_sec) * 1_000_000_000 + Int64(modified.tv_nsec)
        let changedNS = Int64(changed.tv_sec) * 1_000_000_000 + Int64(changed.tv_nsec)
        return "\(UInt32(bitPattern:device)):\(inode):\(size):\(modifiedNS):\(changedNS)"
    }
}

// MARK: - Shared error, hashing and native preview sample inspection (formerly MotionLive.swift)

struct Failure: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

func emit(_ value: [String: Any]) throws {
    let data = try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys])
    print(String(decoding: data, as: UTF8.self))
}

func hex(_ digest: SHA256.Digest) -> String {
    let digits = Array("0123456789abcdef".utf8)
    var chars = [UInt8](repeating: 0, count: SHA256.Digest.byteCount * 2)
    for (i, byte) in digest.enumerated() {
        chars[i * 2] = digits[Int(byte >> 4)]
        chars[i * 2 + 1] = digits[Int(byte & 0x0f)]
    }
    return String(decoding: chars, as: UTF8.self)
}

func sha(_ data: Data) -> String { hex(SHA256.hash(data: data)) }

func seconds(_ t: CMTime) -> Double { CMTimeGetSeconds(t) }

struct TrackInfo {
    let track: AVAssetTrack
    let pts: [CMTime]
    let durations: [CMTime]
    let sizes: [Int]
    let hash: String
}

func isMediaSample(_ sample: CMSampleBuffer) -> Bool {
    // AVAssetReader also emits zero-sample edit/discontinuity markers with invalid PTS.
    guard CMSampleBufferGetNumSamples(sample) > 0,
          let block = CMSampleBufferGetDataBuffer(sample) else { return false }
    return CMBlockBufferGetDataLength(block) > 0
}

func trackInfo(_ asset: AVAsset, _ track: AVAssetTrack) throws -> TrackInfo {
    let reader = try AVAssetReader(asset: asset)
    let output = AVAssetReaderTrackOutput(track: track, outputSettings: nil)
    reader.add(output)
    guard reader.startReading() else { throw Failure("Cannot read source samples") }
    var pts: [CMTime] = [], durations: [CMTime] = [], sizes: [Int] = []
    var hash = SHA256()
    while let sample = output.copyNextSampleBuffer() {
        guard isMediaSample(sample) else { continue }
        // Readers may regroup AAC packets when MP4 is remuxed into MOV. Buffer
        // boundaries are not media packet boundaries: compare each sample's
        // own timestamp, duration and size, independent of reader batching.
        for index in 0..<CMSampleBufferGetNumSamples(sample) {
            var timing = CMSampleTimingInfo()
            guard CMSampleBufferGetSampleTimingInfo(sample,at:index,timingInfoOut:&timing) == noErr,
                  timing.presentationTimeStamp.isNumeric else {
                throw Failure("Compressed packet has no numeric presentation timestamp")
            }
            pts.append(timing.presentationTimeStamp)
            durations.append(timing.duration)
            sizes.append(CMSampleBufferGetSampleSize(sample,at:index))
        }
        if let block = CMSampleBufferGetDataBuffer(sample) {
            let count = CMBlockBufferGetDataLength(block)
            var bytes = [UInt8](repeating: 0, count: count)
            guard CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: count, destination: &bytes) == noErr else {
                throw Failure("Cannot read compressed packet")
            }
            // Hash the copied bytes directly; wrapping them in Data would copy every sample again.
            bytes.withUnsafeBytes { hash.update(bufferPointer: $0) }
        }
    }
    guard reader.status == .completed else { throw Failure(reader.error?.localizedDescription ?? "Sample reading failed") }
    return TrackInfo(track: track, pts: pts, durations: durations, sizes: sizes,
                     hash: hex(hash.finalize()))
}

// MARK: - PhotoFormat (formerly PhotoFormat.swift)

struct NativeMotionPhoto {
    let still: [UInt8]
    let video: [UInt8]
    let timestamp: Int?
    let timestampTag: String?
    let ultra: Bool
    var coverFrame: Int? = nil
    var format: String = "google"
}

enum PhotoFormat {
    static let notMotion = "不是受支持的动态照片"
    static func parse(_ data: [UInt8]) throws -> NativeMotionPhoto { try RustCore.parse(data) }
    static func codingHash(_ data: [UInt8]) throws -> String { try RustCore.codingHash(data) }
    static func auxiliaryHashes(_ data: [UInt8]) throws -> [String] { try RustCore.auxiliaryHashes(data) }
}

// MARK: - AndroidExport & AndroidTransfer (formerly AndroidExport.swift / AndroidTransfer.swift)

struct AndroidOptions {
    var vendor = "google"
    var container = "jpeg"
    var hdr = "ultra"
    var imageQuality = 0.95
    var gainQuality = 0.95
    var preserveJPEG = true
    var json: [String:Any] { ["vendor":vendor,"container":container,"hdr":hdr,"image_quality":imageQuality,"gain_quality":gainQuality,"preserve_jpeg":preserveJPEG] }
}

enum AndroidExport {
    struct Pair { let still: URL; let movie: URL; let identifier: String; let cover: CMTime; let frame: Int }
    static func pair(_ still: URL, domain: String = "auto") throws -> Pair {
        let v = try RustCore.engine(["mode":"android-pair","input":still.path,"time_domain":domain])
        guard let movie = v["movie"] as? String, let id = v["identifier"] as? String,
              let cover = v["cover_seconds"] as? Double, let frame = v["frame"] as? Int else { throw Failure("Rust engine: invalid pair") }
        return Pair(still:still,movie:URL(fileURLWithPath:movie),identifier:id,cover:CMTime(seconds:cover,preferredTimescale:1_000_000_000),frame:frame)
    }

    /// The one sibling still whose Apple content identifier equals the movie's,
    /// decided by the shared Rust core (`live-selection`).
    static func liveStill(_ movie: URL) throws -> URL {
        let v = try RustCore.engine(["mode":"live-selection","input":movie.path])
        guard let still = v["still"] as? String else { throw Failure("Rust engine: invalid live selection") }
        return URL(fileURLWithPath:still)
    }

    static func scanFile(_ url:URL, relative:String) -> ScanRow {
        return RustCore.scanFile(url,relative:relative,direction:"to-android")
    }
}

// Direction projection only; admission and conversion are owned by Rust.
enum AndroidTransfer {
    static let revision = "google-to-honor-a-modern-1"
    static func scanFile(_ source:URL, relative:String, bytes:[UInt8]? = nil, parsed:Result<NativeMotionPhoto,Error>? = nil, direction:String = "android-to-android") -> ScanRow {
        return RustCore.scanFile(source,relative:relative,direction:direction)
    }
}

// MARK: - CoverCandidateSession (formerly CoverCandidates.swift)

struct CoverCandidate {
    let index: Int
    let timestampUs: Int
    let timeSource: String
    var json: [String:Any] { ["index":index,"timestamp_us":timestampUs,"time_source":timeSource] }
}

// Owns only a temporary decode copy. Google's image-substitution metadata can
// carry the real frame time even when every sample in the sparse track has PTS 0.
final class CoverCandidateSession {
    let candidates: [CoverCandidate]
    private let source: URL
    private let folder: URL
    private init(source: URL, folder: URL, value: [String:Any]) {
        self.source = source; self.folder = folder
        candidates = (value["candidates"] as? [[String:Any]] ?? []).compactMap { v in
            guard let i = v["index"] as? Int, let us = v["timestamp_us"] as? Int, let ts = v["time_source"] as? String else { return nil }
            return CoverCandidate(index:i,timestampUs:us,timeSource:ts)
        }
    }
    static func prepare(video: [UInt8], folder: URL) throws -> CoverCandidateSession? {
        let source = folder.appendingPathComponent("candidate-original.mp4")
        try Data(video).write(to:source,options:.atomic)
        let value = try RustCore.engine(["mode":"candidates-video","input":source.path,"output":folder.path])
        guard value["present"] as? Bool == true else { return nil }
        return CoverCandidateSession(source:source,folder:folder,value:value)
    }
    func candidate(_ index: Int) throws -> CoverCandidate {
        guard let value = candidates.first(where: { $0.index == index }) else { throw Failure("所选高清候选不存在；请重新选择封面") }
        return value
    }
    // The preview may request a candidate while another thumbnail is loading.
    private let lock = NSLock()
    func writeJPEG(_ index: Int, to url: URL) throws -> [String:Any] {
        lock.lock(); defer { lock.unlock() }
        _ = try candidate(index)
        let value = try RustCore.engine(["mode":"candidates-video","input":source.path,"output":folder.path,"index":index])
        let encoded = folder.appendingPathComponent("candidate.jpg")
        if encoded.standardizedFileURL != url.standardizedFileURL { try Data(contentsOf:encoded).write(to:url,options:.atomic) }
        guard let result = value["image"] as? [String:Any] else { throw Failure("Rust engine: candidate image missing") }
        return result
    }
    func image(_ index: Int, maximumSize: CGFloat = 0) throws -> CGImage {
        let output = folder.appendingPathComponent("candidate-preview-" + UUID().uuidString + ".jpg")
        defer { try? FileManager.default.removeItem(at:output) }
        _ = try writeJPEG(index,to:output)
        guard let source = CGImageSourceCreateWithURL(output as CFURL,nil) else { throw Failure("无法读取候选画面") }
        if maximumSize > 0, let image = CGImageSourceCreateThumbnailAtIndex(source,0,
            [kCGImageSourceCreateThumbnailFromImageAlways:true,kCGImageSourceThumbnailMaxPixelSize:maximumSize] as CFDictionary) { return image }
        guard let image = CGImageSourceCreateImageAtIndex(source,0,nil) else { throw Failure("无法读取候选画面") }
        return image
    }
}
