import Foundation
import CryptoKit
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
