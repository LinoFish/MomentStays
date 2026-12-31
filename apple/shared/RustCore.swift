import Foundation

enum RustCore {
    private struct Reply: Decodable {
        var error: String?
        var video_start: Int?
        var video_end: Int?
        var timestamp: Int?
        var timestamp_tag: String?
        var ultra: Bool?
        var cover_frame: Int?
        var format: String?
        var hash: String?
        var hashes: [String]?
    }

    private static func call<T>(_ operation: UInt32, _ input: [UInt8],
                                _ consume: (Reply, UnsafeMutableRawPointer) throws -> T) throws -> T {
        guard let response = input.withUnsafeBufferPointer({ ms_core_call(operation, $0.baseAddress, $0.count) }) else {
            throw Failure("Rust bridge: missing response")
        }
        defer { ms_core_free(response) }
        let payload = try Data(bytes(response, 0))
        let reply = try JSONDecoder().decode(Reply.self, from: payload)
        if let error = reply.error {
            if let value = try? JSONSerialization.jsonObject(with: payload) { _ = CoreText.take(value) }
            throw Failure(error)
        }
        return try consume(reply, response)
    }

    private static func bytes(_ response: UnsafeMutableRawPointer, _ slot: UInt32) throws -> [UInt8] {
        var length = 0
        guard let pointer = ms_core_bytes(response, slot, &length), length >= 0 else {
            throw Failure("Rust bridge: invalid response buffer")
        }
        return Array(UnsafeBufferPointer(start: pointer, count: length))
    }

    static func parse(_ input: [UInt8]) throws -> NativeMotionPhoto {
        try call(0, input) { reply, response in
            guard let start = reply.video_start, let end = reply.video_end,
                  start >= 0, end >= start, end <= input.count,
                  let ultra = reply.ultra, let format = reply.format else {
                throw Failure("Rust bridge: invalid parse response")
            }
            return NativeMotionPhoto(still: try bytes(response, 1), video: Array(input[start..<end]),
                timestamp: reply.timestamp, timestampTag: reply.timestamp_tag, ultra: ultra,
                coverFrame: reply.cover_frame, format: format)
        }
    }

    static func codingHash(_ input: [UInt8]) throws -> String {
        try call(1, input) { reply, _ in
            guard let hash = reply.hash else { throw Failure("Rust bridge: missing coding hash") }
            return hash
        }
    }

    static func hdrFeatureFacts(_ input: [UInt8]) throws -> Data {
        try call(3,input) { _,response in
            let metadata = try JSONSerialization.jsonObject(with:Data(bytes(response,0)))
            return try JSONSerialization.data(withJSONObject:metadata,options:.sortedKeys) + Data(bytes(response,1))
        }
    }

    static func auxiliaryHashes(_ input: [UInt8]) throws -> [String] {
        try call(2, input) { reply, _ in
            guard let hashes = reply.hashes else { throw Failure("Rust bridge: missing auxiliary hashes") }
            return hashes
        }
    }

    struct ProjectLinks: Decodable {
        let website: URL
        let repository: URL
        let latest_release_api: URL
    }

    struct ReleaseResponse: Encodable {
        let installed_version: String
        let http_status: Int
        let rate_limit_remaining: String?
        let retry_after: String?
        let body: String
    }

    struct ReleaseCheck: Decodable {
        enum Status: String, Decodable {
            case invalidResponse = "invalid_response"
            case noStableRelease = "no_stable_release"
            case rateLimited = "rate_limited"
            case serviceUnavailable = "service_unavailable"
            case current
            case localNewer = "local_newer"
            case updateAvailable = "update_available"
        }

        struct Release: Decodable {
            let version: String
            let url: URL
        }

        let status: Status
        let release: Release?
    }

    static func projectLinks() throws -> ProjectLinks {
        try call(4, []) { _, response in
            try JSONDecoder().decode(ProjectLinks.self, from: Data(bytes(response, 0)))
        }
    }

    static func checkLatestRelease(_ input: ReleaseResponse) throws -> ReleaseCheck {
        let payload = try JSONEncoder().encode(input)
        return try call(5, Array(payload)) { _, response in
            try JSONDecoder().decode(ReleaseCheck.self, from: Data(bytes(response, 0)))
        }
    }
}

import AVFoundation
import ImageIO

// Owns callback closures only for the synchronous Rust call. Rust serializes
// event callbacks; codecs have no shared mutable state.
private final class RustEngineContext {
    var progress: ((BatchProgress)->Void)?
    var existing: ((URL,URL)->ExistingOutputDecision)?
    var rows: (([ScanRow])->Void)?
    var outputTimes: OutputTimeProcessor?
}
private func rustContext(_ pointer: UnsafeMutableRawPointer?) -> RustEngineContext {
    Unmanaged<RustEngineContext>.fromOpaque(pointer!).takeUnretainedValue()
}
private func rustJSON(_ pointer: UnsafePointer<UInt8>?, _ count: Int) -> Any? {
    guard let pointer = pointer else { return nil }
    return try? JSONSerialization.jsonObject(with:Data(bytes:pointer,count:count))
}

extension RustCore {
    private static func decodeJSONResponse(_ reply: UnsafeMutableRawPointer, label: String) throws -> [String:Any] {
        defer { ms_core_free(reply) }
        let payload = try bytes(reply, 0)
        let data = Data(payload), parsed = try JSONSerialization.jsonObject(with: data)
        guard let value = (CoreText.carries(data) ? CoreText.take(parsed) : parsed) as? [String:Any] else {
            throw Failure("\(label): invalid response")
        }
        if let error = value["error"] as? String { throw Failure(error) }
        return value
    }
    private static let progressCallback: @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<UInt8>?, Int) -> Void = { ctx, p, n in
        guard let v = rustJSON(p, n).map(CoreText.take) as? [String:Any] else { return }
        rustContext(ctx).progress?(BatchProgress(
            index: v["index"] as? Int ?? 0, total: v["total"] as? Int ?? 0,
            relative: v["relative"] as? String ?? "", status: v["status"] as? String ?? "",
            detail: v["detail"] as? String ?? ""))
    }
    private static let rowsReadyCallback: @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<UInt8>?, Int) -> Void = { ctx, p, n in
        guard let a = rustJSON(p, n).map(CoreText.take) as? [[String:Any]] else { return }
        rustContext(ctx).rows?(a.compactMap(RustCore.scanRow))
    }
    static func engine(_ request: [String:Any], token: StopToken? = nil,
                       progress: ((BatchProgress)->Void)? = nil,
                       existing: ((URL,URL)->ExistingOutputDecision)? = nil,
                       rows: (([ScanRow])->Void)? = nil, outputTimes: OutputTimeProcessor? = nil) throws -> [String:Any] {
        // Ask for the message codes of the reply's texts; CoreText keeps them and
        // removes them, so callers see the reply exactly as before.
        var request = request
        request["messages"] = true
        let context = RustEngineContext()
        context.progress = progress; context.existing = existing; context.rows = rows; context.outputTimes = outputTimes
        var host = MsNative()
        host.context = Unmanaged.passUnretained(context).toOpaque()
        host.progress = progressCallback
        host.existing_output = { ctx,s,t in
            guard let s = s, let t = t, let decide = rustContext(ctx).existing else { return -1 }
            switch decide(URL(fileURLWithPath:String(cString:s)),URL(fileURLWithPath:String(cString:t))) {
            case .resume: return 3
            case .skip: return 0
            case .overwrite: return 1
            case .cancel: return 2
            }
        }
        host.rows_ready = rowsReadyCallback
        if outputTimes != nil {
            host.prepare_output_times = { ctx,stage,source,p,n,out,err in
                guard let stage = stage, let source = source,
                      let manifest = rustJSON(p,n) as? [String:Any],
                      let prepare = rustContext(ctx).outputTimes else { return 1 }
                do {
                    let report = try prepare(URL(fileURLWithPath:String(cString:stage)),URL(fileURLWithPath:String(cString:source)),manifest)
                    let bytes = try JSONSerialization.data(withJSONObject:report,options:.sortedKeys)
                    bytes.withUnsafeBytes { raw in ms_buffer_append(out,raw.bindMemory(to:UInt8.self).baseAddress,raw.count) }
                    return 0
                } catch {
                    let bytes = Data(error.localizedDescription.utf8)
                    bytes.withUnsafeBytes { raw in ms_buffer_append(err,raw.bindMemory(to:UInt8.self).baseAddress,raw.count) }
                    return -1
                }
            }
        }
        let input = try JSONSerialization.data(withJSONObject:request,options:[.sortedKeys])
        return try withExtendedLifetime((context,token)) {
            guard let reply = input.withUnsafeBytes({ raw in
                ms_core_engine(&host,raw.bindMemory(to:UInt8.self).baseAddress,raw.count,token?.rustToken)
            }) else { throw Failure("Rust engine: missing response") }
            return try decodeJSONResponse(reply, label: "Rust engine")
        }
    }
    static func deliveryStore(_ request: [String:Any], token: StopToken? = nil) throws -> [String:Any] {
        var request = request
        request["messages"] = true
        let input = try JSONSerialization.data(withJSONObject:request,options:[.sortedKeys])
        return try withExtendedLifetime(token) {
            guard let reply = input.withUnsafeBytes({ raw in
                ms_delivery_store_call(raw.bindMemory(to:UInt8.self).baseAddress,raw.count,token?.rustToken)
            }) else { throw Failure("Rust delivery store: missing response") }
            return try decodeJSONResponse(reply, label: "Rust delivery store")
        }
    }
    static func workspace(_ request: [String:Any]) throws -> [String:Any] {
        var request = request
        request["messages"] = true
        let input = try JSONSerialization.data(withJSONObject:request,options:[.sortedKeys])
        guard let reply = input.withUnsafeBytes({ raw in
            ms_workspace_call(raw.bindMemory(to:UInt8.self).baseAddress,raw.count)
        }) else { throw Failure("Rust workspace: missing response") }
        return try decodeJSONResponse(reply, label: "Rust workspace")
    }

    /// Stateful Rust-owned workspace session (`ms_workspace_session_*`).
    final class WorkspaceSession {
        private let handle: UnsafeMutableRawPointer

        init() {
            guard let ptr = ms_workspace_session_new() else {
                fatalError("Rust bridge: failed to create workspace session")
            }
            handle = ptr
        }

        deinit { ms_workspace_session_free(handle) }

        func call(_ request: [String:Any], annotateMessages: Bool = true) throws -> [String:Any] {
            var request = request
            if annotateMessages { request["messages"] = true }
            let input = try JSONSerialization.data(withJSONObject:request,options:[])
            guard let reply = input.withUnsafeBytes({ raw in
                ms_workspace_session_call(handle, raw.bindMemory(to:UInt8.self).baseAddress, raw.count)
            }) else { throw Failure("Rust workspace session: missing response") }
            return try RustCore.decodeJSONResponse(reply, label: "Rust workspace session")
        }
    }
    static func scanRow(_ v: [String:Any]) -> ScanRow? {
        guard let source = v["source"] as? String else { return nil }
        var row = ScanRow(source:URL(fileURLWithPath:source),relative:v["relative"] as? String ?? "",isMotion:v["motion"] as? Bool ?? false,
            hdr:v["hdr"] as? String ?? "—",cover:v["cover"] as? String ?? "—",detail:v["detail"] as? String ?? "",
            manufacturer:v["manufacturer"] as? String ?? "未知",manufacturerDetail:v["manufacturer_detail"] as? String ?? "",confirmedStatic:v["static"] as? Bool ?? false)
        row.hdrKind = v["hdr_kind"] as? String
        row.captureTimeMissing = v["capture_time_missing"] as? Bool
        row.privateHDRSupported = v["private_hdr_supported"] as? Bool
        row.privateHDRReason = v["private_hdr_reason"] as? String
        row.hasCoverCandidates = v["has_cover_candidates"] as? Bool
        if let burst = v["burst"] as? [String:Any], let data = try? JSONSerialization.data(withJSONObject:burst) { row.burst = try? JSONDecoder().decode(BurstFrame.self,from:data) }
        if let ver = v["version"] as? [String:Any], let modified = (ver["modified_ns"] as? String).flatMap(Int64.init),
           let changed = (ver["changed_ns"] as? String).flatMap(Int64.init), let dev = ver["device"] as? NSNumber,
           let ino = ver["inode"] as? NSNumber, let size = ver["size"] as? NSNumber {
            row.version = SourceVersion(device:dev.int32Value,inode:ino.uint64Value,size:size.int64Value,
                modified:timespec(tv_sec:Int(modified / 1_000_000_000),tv_nsec:Int(modified % 1_000_000_000)),
                changed:timespec(tv_sec:Int(changed / 1_000_000_000),tv_nsec:Int(changed % 1_000_000_000)))
        }
        return row
    }
    static func rowJSON(_ r: ScanRow) -> [String:Any] {
        var v: [String:Any] = ["source":r.source.path,"relative":r.relative,"motion":r.isMotion,"hdr":r.hdr,"cover":r.cover,"detail":r.detail,
            "manufacturer":r.manufacturer,"manufacturer_detail":r.manufacturerDetail,"static":r.confirmedStatic]
        if let kind = r.hdrKind { v["hdr_kind"] = kind }
        if let missing = r.captureTimeMissing { v["capture_time_missing"] = missing }
        if let supported = r.privateHDRSupported { v["private_hdr_supported"] = supported }
        if let reason = r.privateHDRReason { v["private_hdr_reason"] = reason }
        if let hasCover = r.hasCoverCandidates { v["has_cover_candidates"] = hasCover }
        if let burst = r.burst { v["burst"] = transportJSON(burst) }
        if let ver = r.version {
            v["version"] = ["device":UInt32(bitPattern:ver.device),"inode":ver.inode,"size":ver.size,
                "modified_ns":String(Int64(ver.modified.tv_sec) * 1_000_000_000 + Int64(ver.modified.tv_nsec)),
                "changed_ns":String(Int64(ver.changed.tv_sec) * 1_000_000_000 + Int64(ver.changed.tv_nsec))] as [String:Any]
        }
        return v
    }
    static func scanFile(_ file: URL, relative: String, direction: String) -> ScanRow {
        do {
            let v = try engine(["mode":"scan-file","input":file.path,"relative":relative,"direction":direction])
            guard let row = scanRow(v) else { throw Failure("Rust engine: invalid scan row") }
            return row
        } catch { return ScanRow(source:file,relative:relative,isMotion:false,hdr:"—",cover:"—",detail:error.localizedDescription) }
    }
    static func batchRequest(_ options: ConversionOptions) -> [String:Any] {
        var req: [String:Any] = [:]
        req["mode"] = "batch"
        req["burst_plans"] = transportJSON(options.burstPlans)
        req["burst_choices"] = transportJSON(options.burstChoices)
        req["direction"] = options.direction
        req["legacy_hdr"] = options.legacyHDR
        req["honor_ehdr"] = options.honorEHDR
        req["missing_time"] = options.missingTime
        req["time_domain"] = options.timeDomain
        req["video_track"] = options.videoTrack
        req["output_mode"] = options.outputMode
        req["repair_auxiliary_duration"] = options.repairAuxiliaryDuration
        req["export_data_files"] = options.exportDataFiles
        req["folder_export"] = options.folderExport
        req["exif_file_times"] = options.exifFileTimes
        if let time = options.photoTime { req["photo_time"] = time }
        if let index = options.coverIndex { req["cover_candidate_index"] = index }
        req["cover_selections"] = options.coverSelections
        req["manual_covers"] = options.manualCovers.mapValues { $0.json }
        if let choice = options.manualCover { req["manual_cover"] = choice.json }
        req["candidate_delivery"] = options.candidateDelivery
        req["vendor"] = options.android.vendor
        req["container"] = options.android.container
        req["image_quality"] = options.android.imageQuality
        req["gain_quality"] = options.android.gainQuality
        req["preserve_jpeg"] = options.android.preserveJPEG
        return req
    }
    static func run(sources: [URL], output: URL, options: ConversionOptions, token: StopToken, scanRows: [ScanRow]?,
                    concurrency: Int?, existing: ((URL,URL)->ExistingOutputDecision)?, outputTimes: OutputTimeProcessor? = nil,
                    progress: @escaping (BatchProgress)->Void) throws -> BatchOutcome {
        var req = batchRequest(options)
        req["inputs"] = sources.map { $0.path }; req["output"] = output.path; req["include_report_data"] = true
        CoreScheduling.apply(concurrency,to:&req)
        req["ask_existing_output"] = existing != nil
        if let rows = scanRows { req["scan_rows"] = rows.map(rowJSON) }
        let v = try engine(req,token:token,progress:progress,existing:existing,outputTimes:outputTimes)
        return BatchOutcome(counts:v["counts"] as? [String:Int] ?? [:],report:(v["report"] as? String).map { URL(fileURLWithPath:$0) },
            reportData:v["report_data"] as? [String:Any] ?? [:],cancelled:v["cancelled"] as? Bool ?? false)
    }

    /// Per-track sample facts read from MP4/MOV sample tables by the shared
    /// Rust core (`track-info`, core/src/engine/decisions/track_info.rs).
    struct TrackInfo {
        let handler: String
        let timescale: Int32
        let presentedTimescale: Int32
        let mediaPTS: [Int64]
        let presentedPTS: [Int64?]
        let durations: [Int64]
        let sizes: [Int]
        let hash: String
    }

    static func trackInfo(_ url: URL, token: StopToken? = nil) throws -> [TrackInfo] {
        let v = try engine(["mode": "track-info", "input": url.path], token: token)
        guard let tracks = v["tracks"] as? [[String: Any]] else {
            throw Failure("Rust engine: invalid track info")
        }
        return try tracks.map { t in
            guard let handler = t["handler"] as? String,
                  let timescale = (t["timescale"] as? NSNumber)?.int32Value,
                  let presentedTimescale = (t["presented_timescale"] as? NSNumber)?.int32Value ?? (t["timescale"] as? NSNumber)?.int32Value,
                  let media = t["media_pts"] as? [NSNumber],
                  let presented = t["presented_pts"] as? [Any],
                  let durations = t["durations"] as? [NSNumber],
                  let sizes = t["sizes"] as? [NSNumber],
                  let hash = t["sha256"] as? String else {
                throw Failure("Rust engine: invalid track info")
            }
            return TrackInfo(
                handler: handler,
                timescale: timescale,
                presentedTimescale: presentedTimescale,
                mediaPTS: media.map(\.int64Value),
                presentedPTS: presented.map { ($0 as? NSNumber)?.int64Value },
                durations: durations.map(\.int64Value),
                sizes: sizes.map(\.intValue),
                hash: hash
            )
        }
    }

    /// Stateful Rust-owned incremental source-inspection cache (`ms_inspection_cache_*`).
    final class InspectionCache {
        private let handle: UnsafeMutableRawPointer
        let folder: URL

        init() {
            guard let ptr = ms_inspection_cache_new() else {
                fatalError("Rust bridge: failed to create inspection cache")
            }
            handle = ptr
            if let reply = ms_inspection_cache_folder(ptr) {
                defer { ms_core_free(reply) }
                if let payload = try? RustCore.bytes(reply, 0),
                   let parsed = try? JSONSerialization.jsonObject(with: Data(payload)) as? [String:Any],
                   let path = parsed["folder"] as? String {
                    folder = URL(fileURLWithPath: path, isDirectory: true)
                    return
                }
            }
            folder = FileManager.default.temporaryDirectory.appendingPathComponent("MomentStays-inspections-" + UUID().uuidString, isDirectory: true)
        }

        deinit { ms_inspection_cache_free(handle) }

        func removeFolder() { ms_inspection_cache_remove_folder(handle) }
        func clear() { ms_inspection_cache_clear(handle) }

        func stats() -> MsInspectionCacheStats {
            var out = MsInspectionCacheStats()
            _ = ms_inspection_cache_stats(handle, &out)
            return out
        }

        func rows(sources: [URL], direction: String, token: StopToken,
                  rowsReady: ([ScanRow]) -> Void, progress: (Int, Int) -> Void) throws -> [ScanRow] {
            let request: [String:Any] = [
                "sources": sources.map { CoreInputSelection.json($0) },
                "direction": direction,
                "stream_only": true,
                "messages": true,
            ]
            let input = try JSONSerialization.data(withJSONObject: request, options: [.sortedKeys])
            var collected: [ScanRow] = []
            try withoutActuallyEscaping(rowsReady) { escapingRows in
                try withoutActuallyEscaping(progress) { escapingProgress in
                    let context = RustEngineContext()
                    context.rows = { batch in
                        collected.append(contentsOf: batch)
                        escapingRows(batch)
                    }
                    context.progress = { update in
                        escapingProgress(update.index, update.total)
                    }
                    var host = MsNative()
                    host.context = Unmanaged.passUnretained(context).toOpaque()
                    host.rows_ready = RustCore.rowsReadyCallback
                    host.progress = RustCore.progressCallback
                    try withExtendedLifetime((context, token)) {
                        guard let reply = input.withUnsafeBytes({ raw in
                            ms_inspection_cache_rows(handle, &host, raw.bindMemory(to: UInt8.self).baseAddress, raw.count, token.rustToken)
                        }) else { throw Failure("Rust inspection cache: missing response") }
                        _ = try RustCore.decodeJSONResponse(reply, label: "Rust inspection cache")
                    }
                }
            }
            return collected
        }
    }
}

/// The message codes of the texts the core returns (core/src/messages.rs). The core's
/// texts stay Chinese (zh-Hans) in every reply, record and report; each reply also
/// carries the code and parameters of each text (`<key>_message`), which RustCore
/// registers here and removes. The UI shows a text in its language from its code
/// (CoreMessages, generated from core/messages/catalog.json).
enum CoreText {
    private static let lock = NSLock()
    private static var known: [String: [String: Any]] = [:]

    static func register(_ text: String, _ message: Any?) {
        guard let message = message as? [String: Any], message["code"] is String else { return }
        lock.lock(); defer { lock.unlock() }
        if known.count >= 20_000 { known.removeAll(keepingCapacity: true) }
        known[text] = message
    }
    static func message(for text: String) -> [String: Any]? {
        lock.lock(); defer { lock.unlock() }
        return known[text]
    }
    private static let marker = Data("_message".utf8)
    /// Whether a reply's JSON has any message codes (most replies have none).
    static func carries(_ json: Data) -> Bool { json.range(of: marker) != nil }
    /// The value without its `<key>_message` / `<key>_messages` entries, each registered
    /// with the text beside it.
    static func take(_ value: Any) -> Any {
        if var map = value as? [String: Any] {
            for key in Array(map.keys) {
                if key.hasSuffix("_messages"), let messages = map[key] as? [Any] {
                    if let texts = map[String(key.dropLast(9))] as? [String], texts.count == messages.count {
                        for (text, message) in zip(texts, messages) { register(text, message) }
                    }
                    map[key] = nil
                } else if key.hasSuffix("_message"), map[key] is [String: Any] {
                    if let text = map[String(key.dropLast(8))] as? String { register(text, map[key]) }
                    map[key] = nil
                }
            }
            for (key, inner) in map where inner is [String: Any] || inner is [Any] { map[key] = take(inner) }
            return map
        }
        if let list = value as? [Any] { return list.map(take) }
        return value
    }
    /// A message in zh-Hans (the core's own text) or English. `plain` maps a plain-text
    /// parameter or a `verbatim` text (English only).
    static func render(_ message: [String: Any], chinese: Bool, plain: (String) -> String = { $0 }) -> String? {
        guard let code = message["code"] as? String else { return nil }
        let params = message["params"] as? [String: Any] ?? [:]
        if code == "verbatim" { return (params["text"] as? String).map { chinese ? $0 : plain($0) } }
        guard let entry = CoreMessages.table[code] else { return nil }
        let template = Array((chinese ? entry.zh : entry.en).unicodeScalars)
        var out = String.UnicodeScalarView(), i = 0
        while i < template.count {
            let c = template[i]
            if (c == "{" || c == "}") && i + 1 < template.count && template[i + 1] == c { out.append(c); i += 2; continue }
            if c == "{", let close = template[i...].firstIndex(of: "}") {
                let name = String(String.UnicodeScalarView(template[(i + 1)..<close]))
                switch params[name] {
                case let text as String: out.append(contentsOf: (chinese ? text : plain(text)).unicodeScalars)
                case let inner as [String: Any]:
                    guard let rendered = render(inner, chinese: chinese, plain: plain) else { return nil }
                    out.append(contentsOf: rendered.unicodeScalars)
                default: return nil
                }
                i = close + 1; continue
            }
            out.append(c); i += 1
        }
        return String(out)
    }
    /// A core text in English, or nil when its code is not known.
    static func english(_ text: String, plain: (String) -> String = { $0 }) -> String? {
        message(for: text).flatMap { render($0, chinese: false, plain: plain) }
    }
}
