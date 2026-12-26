import Foundation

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
    var processingCounts: [String:Int]? = nil
    var originalExport: FileExportRecord? = nil
    var resultExport: FileExportRecord? = nil
    private var view: [String:Any] {
        do { return try RustCore.deliveryStore(["action":"task-view","task":try encodeDeliveryJSON(self)]) }
        catch { fatalError("Rust delivery store task-view: \(error.localizedDescription)") }
    }
    var resultSummary: String { view["result_summary"] as! String }
    var processingSummary: String { view["processing_summary"] as! String }
    var canShare: Bool { view["can_share"] as! Bool }
    var hasRecord: Bool { view["has_record"] as! Bool }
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
    static func originals(_ rows: [ScanRow], direction: ConversionDirection, photos: Set<String>, folderExport: Bool = true, exportDataFiles: Bool = false) -> [String:Any] {
        ["mode":"export-plan","kind":"originals","folder_export":folderExport,"export_data_files":exportDataFiles,"direction":direction.rawValue,"items":rows.map { row in
            ["source":row.source.path,"source_kind":photos.contains(row.source.path) ? "photos" : "local","scan_row":RustCore.rowJSON(row)] as [String:Any]
        }]
    }
    static func results(_ results: [DeliveredFile], exportDataFiles: Bool = false) throws -> [String:Any] {
        var scopes = Set<[String]>()
        let items = try results.compactMap { result -> [String:Any]? in
            var item: [String:Any] = ["source":result.folder]
            var namespace = ""
            if let data = result.verification {
                let verification = try JSONSerialization.jsonObject(with:data)
                item["verification"] = verification
                namespace = (verification as? [String:Any])?["flat_namespace"] as? String ?? ""
            }
            guard scopes.insert([result.folder, namespace]).inserted else { return nil }
            return item
        }
        return ["mode":"export-plan","kind":"results","export_data_files":exportDataFiles,"items":items]
    }
    /// The record once its plan is known: the plan's rejected files are its report so far.
    static func planned(_ record: inout FileExportRecord, rejected: [[String:Any]]) throws {
        let next = try RustCore.engine(["mode":"file-export-record","stage":"planned","kind":record.kind,"files":rejected])
        record.counts = next["counts"] as? [String:Int] ?? [:]
        record.state = next["state"] as! String
        record.report = try JSONSerialization.data(withJSONObject:next["report"] as! [String:Any],options:.sortedKeys)
    }
    /// Whether the planned export runs; when it does not, the record's final state is set.
    static func gate(_ record: inout FileExportRecord, cancelled: Bool, plannedCancelled: Bool, planCount: Int,
                     rejected: [[String:Any]]) throws -> [String:Any]? {
        let gate = try RustCore.engine(["mode":"file-export-record","stage":"gate","token_cancelled":cancelled,
            "planned_cancelled":plannedCancelled,"plan_count":planCount,"files":rejected])
        guard gate["export"] as? Bool == true else { record.state = gate["state"] as! String; return nil }
        return gate
    }
    /// The record after the export ran: its counts with the plan's failures, the full report and the state.
    static func finished(_ record: inout FileExportRecord, rejected: [[String:Any]], result: [String:Any], cancelled: Bool) throws {
        let next = try RustCore.engine(["mode":"file-export-record","stage":"finished","counts":record.counts,
            "rejected":rejected,"result":result,"token_cancelled":cancelled])
        record.counts = next["counts"] as? [String:Int] ?? [:]
        record.report = try JSONSerialization.data(withJSONObject:next["report"] as! [String:Any],options:.sortedKeys)
        record.state = next["state"] as! String
    }
    /// The state of a record whose export did not run to its end.
    static func interruptedState(deferred: Bool, cancelled: Bool) -> String {
        FileExportDecisions.ask(["mode":"file-export-record","stage":"interrupted","deferred":deferred,"cancelled":cancelled])["state"] as! String
    }
    static func run(_ record: inout FileExportRecord, token: StopToken,
                    progress: @escaping (BatchProgress) -> Void,
                    existing: @escaping (URL,URL) -> ExistingOutputDecision,
                    checkpoint: (FileExportRecord) throws -> Void) throws {
        let request = try JSONSerialization.jsonObject(with:record.request) as? [String:Any] ?? [:]
        let planned = try RustCore.engine(request,token:token)
        let plans = planned["plans"] as? [Any] ?? []
        record.plans = try JSONSerialization.data(withJSONObject:plans,options:.sortedKeys)
        let rejected = planned["files"] as? [[String:Any]] ?? []
        try FileExportRequest.planned(&record,rejected:rejected)
        try checkpoint(record)
        guard let next = try FileExportRequest.gate(&record,cancelled:token.isCancelled,plannedCancelled:planned["cancelled"] as? Bool == true,
                                  planCount:plans.count,rejected:rejected) else { return }
        let result = try RustCore.engine(["mode":"export","kind":record.kind,"output":record.output,"plans":plans,
            "existing_output":next["existing_output"] as! String,"ask_existing_output":next["ask_existing_output"] as! Bool],
            token:token,progress:progress,existing:existing)
        try FileExportRequest.finished(&record,rejected:rejected,result:result,cancelled:token.isCancelled)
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

// Thin Swift bridge over the shared Rust `delivery_store` (`ms_delivery_store_call`).
// Persistence, atomic writes, legacy JSON compatibility, dedup hashing, collection,
// share staging and safe cache cleanup all live in `core/src/engine/delivery_store.rs`.
final class DeliveryStore {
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
        var settingsPayload: [String:Any] = [
            "direction": settings.direction.rawValue,
            "container": settings.container.rawValue,
            "export_mode": settings.exportMode.rawValue,
            "output_mode": settings.options.outputMode,
            "options": settings.options.json,
        ]
        if let covers = settings.coverSelections { settingsPayload["cover_selections"] = covers }
        if let manual = settings.manualCovers { settingsPayload["manual_covers"] = manual.mapValues { $0.json } }
        let reply = try RustCore.deliveryStore([
            "action": "collect",
            "report_data": outcome.reportData,
            "counts": outcome.counts,
            "cancelled": outcome.cancelled,
            "settings": settingsPayload,
            "origins": try encodeDeliveryJSON(origins),
        ])
        guard let raw = reply["results"] else { throw Failure("Rust delivery store: missing collect results") }
        return try decodeDeliveryJSON([DeliveredFile].self, from: raw)
    }
    func stageShare(_ task: inout DeliveryTask, token: StopToken? = nil) throws -> [URL] {
        let reply = try RustCore.deliveryStore([
            "action": "stage-share",
            "root": root.path,
            "task": try encodeDeliveryJSON(task),
        ], token: token)
        guard let files = reply["files"] as? [String] else { throw Failure("Rust delivery store: missing staged share files") }
        if let updated = reply["task"], let decoded = try? decodeDeliveryJSON(DeliveryTask.self, from: updated) {
            task = decoded
        } else {
            task.shareFiles = files
        }
        return files.map { URL(fileURLWithPath: $0) }
    }
}
