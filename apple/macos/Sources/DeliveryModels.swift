import Foundation
import Darwin

private func encodeDeliveryJSON<T: Encodable>(_ value: T) throws -> Any {
    try encodeJSONObject(value)
}

private func decodeDeliveryJSON<T: Decodable>(_ type: T.Type, from object: Any) throws -> T {
    try JSONDecoder().decode(type, from: JSONSerialization.data(withJSONObject: object))
}

struct LibraryOrigin: Codable, Equatable {
    var assetID: String
    var version: String
    var edited: Bool
    var filename: String
    var created: Date?
    var latitude: Double?
    var longitude: Double?
}

struct DeliveredBurstMember: Codable, Equatable {
    var source: String
    var file: String
    var index: Int
    var source_cover: Bool
    var representative: Bool
    var photo_identifier: String?
}

struct DeliveredBurst: Codable, Equatable {
    var group_id: String
    var uuid: String?
    var independent: Bool
    var members: [DeliveredBurstMember]
}

struct BurstLibraryFacts {
    var expectedIDs: [String]
    var actualIDs: [String]
    var identifiers: [String?]
    var representativeCount: Int
    var groupMembers: Set<String>
    // Asked of the shared core (`burst-library-recognized`, decisions/file_export.rs).
    var recognized: Bool {
        FileExportDecisions.ask(["mode":"burst-library-recognized","expected":expectedIDs,"actual":actualIDs,
            "identifiers":identifiers.map { id -> Any in id.map { $0 as Any } ?? NSNull() },"representatives":representativeCount,
            "group":Array(groupMembers)])["recognized"] as! Bool
    }
}

struct DeliveredFile: Codable, Equatable {
    var source: String
    var folder: String
    var files: [String]
    var key: String
    var origin: LibraryOrigin?
    var hashes: [String: String] = [:]
    var standaloneHDR: Bool? = nil
    var burst: DeliveredBurst? = nil
    var unchanged: Bool? = nil
    // Opaque engine verification, retained even when JSON output attachments are disabled.
    var verification: Data? = nil
    func verify() throws {
        _ = try RustCore.deliveryStore(["action":"verify-file","file":try encodeDeliveryJSON(self)])
    }
}

struct DeliveryTask: Codable, Identifiable {
    var id = UUID().uuidString
    var created = Date()
    var settings: ConversionSettings
    var output: String
    var results: [DeliveredFile] = []
    var shareFiles: [String] = []
    var shareState = "待共享"
    var importSummary = ""
    var cancelled = false
    var recordHistory: Bool? = nil
    var processingCounts: [String:Int]? = nil
    var originalExport: FileExportRecord? = nil
    var resultExport: FileExportRecord? = nil
    var originalStaging: FileExportRecord? = nil
    var originalResults: [DeliveredFile]? = nil
    var preparationError: String? = nil
    var libraryOriginalReport: Data? = nil
    var deliveryView: [String:Any] {
        guard let task = try? encodeDeliveryJSON(self) else { return [:] }
        return FileExportDecisions.ask(["mode":"delivery","action":"task-view","task":task])
    }
    private var view: [String:Any] {
        do { return try RustCore.deliveryStore(["action":"task-view","task":try encodeDeliveryJSON(self)]) }
        catch { fatalError("Rust delivery store task-view: \(error.localizedDescription)") }
    }
    var resultSummary: String { view["result_summary"] as! String }
    var processingSummary: String { view["processing_summary"] as! String }
    var canShare: Bool { view["can_share"] as! Bool }
    var hasRecord: Bool { view["has_record"] as! Bool }
}

struct DeliveryTaskSummary: Decodable, Identifiable {
    let id: String
    let created: Date
    let output: String
    let direction: String?
    let vendor: String?
    let hasResults: Bool
    let hasRecord: Bool
    let canShare: Bool
    let resultSummary: String

    enum CodingKeys: String, CodingKey {
        case id, created, output, direction, vendor
        case hasResults = "has_results", hasRecord = "has_record", canShare = "can_share"
        case resultSummary = "result_summary"
    }

    var target: MigrationTargetPreset {
        let direction = direction.flatMap(ConversionDirection.init(rawValue:)) ?? .toApple
        let vendor = vendor.flatMap(AndroidVendor.init(rawValue:)) ?? .google
        return CoreConversionSettings.tables.currentPreset(direction, vendor)
    }
}

// Plans and verification remain opaque. Swift stores them, Rust owns resource
// discovery, source validation, stable names and atomic publication, and the
// record's rules (decisions/file_export.rs): which originals remain, one item
// per result folder, counts, report and state transitions, summary and outputs.
struct FileExportRecord: Codable {
    var kind: String
    var output: String
    var request: Data
    var plans: Data?
    var report: Data?
    var counts: [String:Int] = [:]
    var state = "待处理"
    var detail: String?
    var summary: String { view["summary"] as! String }
    var outputs: [String] { view["outputs"] as! [String] }
    private var view: [String:Any] {
        let parsed: Any = report.flatMap { try? JSONSerialization.jsonObject(with:$0) } ?? NSNull()
        return FileExportDecisions.ask(["mode":"file-export-view","kind":kind,"counts":counts,"state":state,"report":parsed])
    }
}

/// The shared core's answers on export records (decisions/file_export.rs).
enum FileExportDecisions {
    static func ask(_ request: [String:Any]) -> [String:Any] {
        do { return try RustCore.engine(request) }
        catch { fatalError("Rust core \(request["mode"] as? String ?? ""): \(error.localizedDescription)") }
    }
}

enum FileExportRequest {
    static func remainingOriginals(_ record: FileExportRecord, outcome: BatchOutcome) throws -> FileExportRecord {
        var record = record
        let request = try JSONSerialization.jsonObject(with:record.request)
        let filtered = try RustCore.engine(["mode":"file-export-filter-originals",
            "request":request,"files":outcome.reportData["files"] ?? NSNull()])
        record.request = try JSONSerialization.data(withJSONObject:filtered,options:.sortedKeys)
        return record
    }
    static func originals(_ rows: [ScanRow], direction: ConversionDirection, photos: Set<String>, origins: [String: LibraryOrigin] = [:], folderExport: Bool = true, exportDataFiles: Bool = false) -> [String:Any] {
        ["mode":"export-plan","kind":"originals","folder_export":folderExport,"export_data_files":exportDataFiles,"direction":direction.rawValue,"items":rows.map { row in
            var item: [String:Any] = ["source":row.source.path,"source_kind":photos.contains(row.source.path) ? "photos" : "local","scan_row":RustCore.rowJSON(row)]
            if let origin = origins[row.source.path] { item["origin"] = try? encodeDeliveryJSON(origin) }
            return item
        }]
    }
    static func results(_ results: [DeliveredFile], exportDataFiles: Bool = false) throws -> [String:Any] {
        try RustCore.engine(["mode":"delivery","action":"results-request","results":try encodeDeliveryJSON(results),"export_data_files":exportDataFiles])
    }

}

struct LibraryImportRecord: Codable {
    var key: String
    var assetID: String?
    var albumID: String?
    var state: String
    var message: String = ""
    var assetIDs: [String]? = nil
    var burstIdentifier: String? = nil
    var representativeAssetID: String? = nil
}

// Shared by the PhotoKit adapter and isolated tests. Never recreate a missing
// committed/uncertain asset; only a definitely unsubmitted record may create.
enum LibraryImportPolicy {
    // Asked of the shared core (`library-import-decision`, decisions/file_export.rs).
    static func shouldCreate(_ record: LibraryImportRecord?, assetExists: Bool) throws -> Bool {
        let value: Any = record.map { r -> Any in ["state":r.state,"assetID":r.assetID.map { $0 as Any } ?? NSNull()] as [String:Any] } ?? NSNull()
        return try RustCore.engine(["mode":"library-import-decision","record":value,"asset_exists":assetExists])["create"] as! Bool
    }
}

// One temporary directory per running process. A stale directory is eligible
// only after the grace period and after its owner has released the OS lock.
private final class DeliveryScratch {
    static let shared = Result { try DeliveryScratch() }
    let root: URL
    private let lock: Int32

    private init() throws {
        let fm = FileManager.default
        let parent = fm.temporaryDirectory.appendingPathComponent("MomentStays-delivery", isDirectory: true)
        let attributes: [FileAttributeKey: Any] = [.posixPermissions: 0o700]
        try fm.createDirectory(at: parent, withIntermediateDirectories: true, attributes: attributes)
        let keys: Set<URLResourceKey> = [.isDirectoryKey, .isSymbolicLinkKey, .contentModificationDateKey]
        let cutoff = Date().addingTimeInterval(-24 * 60 * 60)
        for dir in (try? fm.contentsOfDirectory(at: parent, includingPropertiesForKeys: Array(keys))) ?? [] {
            guard UUID(uuidString: dir.lastPathComponent) != nil,
                  let facts = try? dir.resourceValues(forKeys: keys), facts.isDirectory == true,
                  facts.isSymbolicLink != true, let modified = facts.contentModificationDate, modified < cutoff else { continue }
            let fd = open(dir.appendingPathComponent(".lease").path, O_RDWR | O_CREAT | O_NOFOLLOW, 0o600)
            guard fd >= 0 else { continue }
            if flock(fd, LOCK_EX | LOCK_NB) == 0 { try? fm.removeItem(at: dir) }
            Darwin.close(fd)
        }
        root = parent.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try fm.createDirectory(at: root, withIntermediateDirectories: false, attributes: attributes)
        let fd = open(root.appendingPathComponent(".lease").path, O_CREAT | O_EXCL | O_RDWR | O_NOFOLLOW, 0o600)
        guard fd >= 0 else {
            try? fm.removeItem(at: root)
            throw Failure("无法创建临时交付目录")
        }
        guard flock(fd, LOCK_EX | LOCK_NB) == 0 else {
            Darwin.close(fd)
            try? fm.removeItem(at: root)
            throw Failure("无法创建临时交付目录")
        }
        lock = fd
    }

    deinit { Darwin.close(lock) }
}

// Thin Swift bridge over the shared Rust `delivery_store` (`ms_delivery_store_call`).
// Persistence, atomic writes, legacy JSON compatibility, dedup hashing, collection,
// share staging and safe cache cleanup all live in `core/src/engine/delivery_store.rs`.
final class DeliveryStore {
    static let historyPreferenceKey = "SaveConversionHistory"
    static var recordsNewTasks: Bool { UserDefaults.standard.bool(forKey: historyPreferenceKey) }

    let root: URL
    init(root: URL = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
        .appendingPathComponent("Motion-Live", isDirectory: true)) { self.root = root }
    var tasksURL: URL { root.appendingPathComponent("Tasks", isDirectory: true) }
    func taskFolder(_ id: String) -> URL { tasksURL.appendingPathComponent(id, isDirectory: true) }

    func save(_ task: DeliveryTask) throws {
        _ = try RustCore.deliveryStore(["action":"save-task","root":root.path,"task":try encodeDeliveryJSON(task)])
    }
    func tasks() -> [DeliveryTask] {
        guard let reply = try? RustCore.deliveryStore(["action":"tasks","root":root.path]),
              let raw = reply["tasks"] else { return [] }
        return (try? decodeDeliveryJSON([DeliveryTask].self, from: raw)) ?? []
    }
    func summaries() -> [DeliveryTaskSummary] {
        guard let reply = try? RustCore.deliveryStore(["action":"task-summaries","root":root.path]),
              let raw = reply["tasks"] else { return [] }
        return (try? decodeDeliveryJSON([DeliveryTaskSummary].self, from: raw)) ?? []
    }

    func task(_ id: String) -> DeliveryTask? {
        guard let reply = try? RustCore.deliveryStore(["action":"task","root":root.path,"task_id":id]),
              let raw = reply["task"] as? [String:Any] else { return nil }
        return try? decodeDeliveryJSON(DeliveryTask.self, from: raw)
    }

    static func summary(for task: DeliveryTask) -> DeliveryTaskSummary? {
        guard let payload = try? encodeDeliveryJSON(task),
              let reply = try? RustCore.deliveryStore(["action":"task-summary","task":payload]),
              let raw = reply["summary"] else { return nil }
        return try? decodeDeliveryJSON(DeliveryTaskSummary.self, from: raw)
    }

    @discardableResult
    func deliver(_ task: inout DeliveryTask, action: String, fields: [String:Any] = [:], token: StopToken? = nil,
                 progress: ((BatchProgress) -> Void)? = nil, existing: ((URL, URL) -> ExistingOutputDecision)? = nil) throws -> [String:Any] {
        var request = fields
        request["mode"] = "delivery"; request["action"] = action
        request["root"] = root.path; request["task"] = try encodeDeliveryJSON(task)
        if action == "initialize" && request["record_history"] as? Bool != true {
            if task.settings.destination.usesCache || request["choice"] as? String == "sameLocation" {
                request["scratch_root"] = try DeliveryScratch.shared.get().root.path
            }
        } else if action == "photos-report", task.recordHistory == false {
            request["scratch_root"] = try? DeliveryScratch.shared.get().root.path
        }
        let reply = try RustCore.engine(request,token:token,progress:progress,existing:existing)
        if let updated = reply["task"] { task = try decodeDeliveryJSON(DeliveryTask.self, from:updated) }
        return reply
    }
    func photosItems(_ task: DeliveryTask) throws -> [DeliveredFile] {
        let reply = try RustCore.engine(["mode":"delivery","action":"photos-items","task":try encodeDeliveryJSON(task)])
        return try decodeDeliveryJSON([DeliveredFile].self, from:reply["files"] ?? [])
    }
    static func photosStandalone(_ file: DeliveredFile, candidates: Bool, create: Bool, token: StopToken) throws -> Bool {
        let reply = try RustCore.engine(["mode":"delivery","action":"photos-resources","file":try encodeDeliveryJSON(file),
                                         "candidates":candidates,"create":create], token:token)
        return reply["standalone"] as? Bool == true
    }
    func claimImport(_ record: LibraryImportRecord) throws {
        _ = try RustCore.deliveryStore(["action":"claim-import","root":root.path,"record":try encodeDeliveryJSON(record)])
    }
    func validate() throws {
        _ = try RustCore.deliveryStore(["action":"validate-imports","root":root.path])
    }
    func records() -> [String: LibraryImportRecord] {
        guard let reply = try? RustCore.deliveryStore(["action":"records","root":root.path]),
              let raw = reply["records"] else { return [:] }
        return (try? decodeDeliveryJSON([String: LibraryImportRecord].self, from: raw)) ?? [:]
    }
    func record(_ key: String) throws -> LibraryImportRecord? {
        let reply = try RustCore.deliveryStore(["action":"record","root":root.path,"key":key])
        guard let raw = reply["record"] else { throw Failure("无法读取图库去重记录") }
        if raw is NSNull { return nil }
        return try decodeDeliveryJSON(LibraryImportRecord.self, from: raw)
    }
    func records(keys: [String]) throws -> [String: LibraryImportRecord] {
        guard !keys.isEmpty else { return [:] }
        let reply = try RustCore.deliveryStore(["action":"records-for-keys","root":root.path,"keys":keys])
        guard let raw = reply["records"] else { throw Failure("无法读取图库去重记录") }
        return try decodeDeliveryJSON([String: LibraryImportRecord].self, from: raw)
    }
    func compactImports() throws {
        _ = try RustCore.deliveryStore(["action":"compact-imports","root":root.path])
    }
    func save(_ record: LibraryImportRecord) throws {
        _ = try RustCore.deliveryStore(["action":"save-record","root":root.path,"record":try encodeDeliveryJSON(record)])
    }
    func saveBatch(_ records: [LibraryImportRecord]) throws {
        guard !records.isEmpty else { return }
        _ = try RustCore.deliveryStore(["action":"save-records-batch","root":root.path,"records":try encodeDeliveryJSON(records)])
    }
    var generatedAssetIDs: Set<String> {
        guard let reply = try? RustCore.deliveryStore(["action":"generated-asset-ids","root":root.path]),
              let ids = reply["ids"] as? [String] else { return [] }
        return Set(ids)
    }
    func inspectionVersions(_ ids: [String], scope: String) throws -> [String: String] {
        let reply = try RustCore.deliveryStore(["action":"inspection-versions", "root":root.path, "ids":ids, "scope":scope])
        guard let versions = reply["versions"] as? [String: String] else { throw Failure("无法读取图库检查记录") }
        return versions
    }
    func queueInspections(_ versions: [String: String], scope: String) throws {
        _ = try RustCore.deliveryStore(["action":"queue-inspections","root":root.path,"scope":scope,"versions":versions])
    }
    func pendingInspections(scope: String) throws -> Set<String> {
        let reply = try RustCore.deliveryStore(["action":"pending-inspections","root":root.path,"scope":scope])
        guard let ids = reply["ids"] as? [String] else { throw Failure("无法恢复图库待处理记录") }
        return Set(ids)
    }
    func inspectionVersion(_ id: String, scope: String) -> String? {
        guard let reply = try? RustCore.deliveryStore(["action":"inspection-version","root":root.path,"id":id,"scope":scope]) else { return nil }
        return reply["version"] as? String
    }
    func inspected(_ id: String, version: String, scope: String) throws {
        _ = try RustCore.deliveryStore(["action":"inspected","root":root.path,"id":id,"version":version,"scope":scope])
    }
    func inspectedBatch(_ entries: [(id: String, version: String)], scope: String) throws {
        guard !entries.isEmpty else { return }
        let payload = entries.map { ["id": $0.id, "version": $0.version] }
        _ = try RustCore.deliveryStore(["action":"inspected-batch","root":root.path,"scope":scope,"entries":payload])
    }
    func removeTask(_ task: DeliveryTask, active: Set<String>) throws {
        _ = try RustCore.deliveryStore(["action":"remove-task","root":root.path,"task_id":task.id,"active":Array(active)])
    }
    static func keys(_ sources: [(source: URL, origin: LibraryOrigin?)], settings: ConversionSettings) throws -> [String] {
        guard !sources.isEmpty else { return [] }
        let items: [[String:Any]] = sources.map { item in
            var options = settings.options; options.coverIndex = settings.coverIndex(for:item.source)
            options.manualCover = settings.manualCovers?[NativeBatch.normalized(item.source).path]
            var value: [String:Any] = ["direction":settings.direction.rawValue,"options":options.json]
            if let origin = item.origin {
                value["origin"] = ["asset_id":origin.assetID,"version":origin.version,"edited":origin.edited] as [String:Any]
            } else {
                value["source_path"] = item.source.path
            }
            return value
        }
        guard let keys = try RustCore.deliveryStore(["action":"keys","items":items])["keys"] as? [String],
              keys.count == items.count else { throw Failure("交付记录标识无效") }
        return keys
    }
    static func collect(_ outcome: BatchOutcome, settings: ConversionSettings, origins: [String: LibraryOrigin]) throws -> [DeliveredFile] {
        let reply = try RustCore.deliveryStore(["action":"collect"].merging(try outcomeFields(outcome,settings:settings,origins:origins)) { _,new in new })
        guard let raw = reply["results"] else { throw Failure("Rust delivery store: missing collect results") }
        return try decodeDeliveryJSON([DeliveredFile].self, from:raw)
    }
    static func outcomeFields(_ outcome: BatchOutcome, settings: ConversionSettings, origins: [String: LibraryOrigin]) throws -> [String:Any] {
        var settingsPayload: [String:Any] = [
            "direction": settings.direction.rawValue,
            "container": settings.container.rawValue,
            "export_mode": settings.exportMode.rawValue,
            "output_mode": settings.options.outputMode,
            "options": settings.options.json,
        ]
        if let covers = settings.coverSelections { settingsPayload["cover_selections"] = covers }
        if let manual = settings.manualCovers { settingsPayload["manual_covers"] = manual.mapValues { $0.json } }
        return [
            "report_data": outcome.reportData,
            "counts": outcome.counts,
            "cancelled": outcome.cancelled,
            "settings": settingsPayload,
            "origins": try encodeDeliveryJSON(origins),
        ]
    }
    func newShareDirectory() throws -> URL {
        try DeliveryScratch.shared.get().root.appendingPathComponent(UUID().uuidString, isDirectory: true)
    }

    func reclaimExpiredScratch() { _ = DeliveryScratch.shared }

    func removeTransientTask(_ task: DeliveryTask) {
        guard task.recordHistory == false, let scratch = try? DeliveryScratch.shared.get().root else { return }
        try? DeliveryStore(root: scratch).removeTask(task, active: [])
    }

    func stageShare(_ task: inout DeliveryTask, token: StopToken? = nil, scratch: URL? = nil) throws -> [URL] {
        var request: [String:Any] = [
            "action": "stage-share",
            "root": root.path,
            "task": try encodeDeliveryJSON(task),
        ]
        if let scratch = scratch { request["scratch_root"] = scratch.path }
        let reply = try RustCore.deliveryStore(request, token: token)
        guard let files = reply["files"] as? [String] else { throw Failure("Rust delivery store: missing staged share files") }
        if let updated = reply["task"], let decoded = try? decodeDeliveryJSON(DeliveryTask.self, from: updated) {
            task = decoded
        } else {
            task.shareFiles = files
        }
        return files.map { URL(fileURLWithPath: $0) }
    }
}
