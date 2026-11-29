import Foundation

/// The decisions of an iOS batch, made by the shared Rust core: one `scan` of the staged
/// Motion Photo candidates (rows reused by their conversion), one `batch-plan`
/// (`layout: per-item`, the target `preset`) per direction, and per finished conversion
/// the `batch-outcome` the conversion call answered itself (`result_files`). Swift only
/// stages files and maps the core's answers to rows; it does not classify, pick a vendor,
/// judge success or look for result files (core/src/engine/batch_plan.rs,
/// core/src/engine/decisions/batch_outcome.rs).
enum CoreBatchPlan {
    /// One staged item: the files its conversion reads (the photo first) and whether it
    /// becomes a Live Photo (`apple`) or an Android Motion Photo (the chosen brand).
    struct Staged {
        let id: UUID
        let files: [URL]
        let toApple: Bool
    }

    struct Planned {
        enum Action: Equatable {
            case run
            case skip
            case fail(String)
        }
        let action: Action
        let direction: String
        let vendor: String
        /// The item's own scan row, when the plan used it (reused by the conversion).
        let scanRows: [[String: Any]]?
    }

    enum Outcome: Equatable {
        case done([URL])
        case skipped
        case failed(String)
    }

    struct PlanError: LocalizedError {
        let code: String
        let message: String
        var errorDescription: String? {
            code == "duplicate-id" ? String(localized: "Batch item IDs must be unique") : CoreText.display(message)
        }
    }

    static var notDetermined: String {
        String(localized: "Could not determine whether this is a Motion Photo. Try the original file.")
    }

    /// Plans every staged item; items convert into `<output>/<id>`.
    static func plan(_ items: [Staged], brand: String, output: URL) throws -> [UUID: Planned] {
        var planned: [UUID: Planned] = [:]
        for toApple in [true, false] {
            let group = items.filter { $0.toApple == toApple }
            guard !group.isEmpty else { continue }
            let rows = toApple ? try scan(group.map { $0.files[0] }) : []
            var request: [String: Any] = ["mode": "batch-plan", "output": output.path, "layout": "per-item",
                                          "listing": "recursive", "stop": "after-current",
                                          "preset": toApple ? "apple" : brand]
            var byID: [String: (Staged, [String: Any]?)] = [:]
            request["items"] = group.map { item -> [String: Any] in
                let row = Self.row(for: item.files[0], in: rows)
                byID[item.id.uuidString] = (item, row)
                guard let row, let source = row["source"] as? String else { return ["id": item.id.uuidString, "path": item.files[0].path] }
                return ["id": item.id.uuidString, "path": source, "row": row, "version": row["version"] ?? NSNull()]
            }
            let reply = try RustCore.engine(request)
            if let error = reply["error"] as? [String: Any] {
                throw PlanError(code: error["code"] as? String ?? "", message: error["message"] as? String ?? "")
            }
            let direction = reply["direction"] as? String ?? "to-apple"
            let vendor = (reply["effective_options"] as? [String: Any]).flatMap { $0["android"] as? [String: Any] }?["vendor"] as? String ?? "google"
            for entry in reply["items"] as? [[String: Any]] ?? [] {
                guard let id = entry["id"] as? String, let staged = byID[id] else { continue }
                let (item, row) = staged
                let action: Planned.Action
                switch (entry["action"] as? String, entry["classification"] as? String, entry["reason"] as? String) {
                // Not converted, as on the Mac: still photos (bursts frames too) and files that are
                // not JPEG/HEIC photos (the Mac never lists them).
                case ("skip-static", _, _), (_, "burst-leader", _), (_, "burst-follower", _), ("reject", _, "not-photo"): action = .skip
                case (_, _, "unconfirmed"), ("reject", _, _), ("follow", _, _), (nil, _, _): action = .fail(notDetermined)
                default: action = .run
                }
                let reused = row != nil && entry["reason"] as? String != "stale-scan"
                planned[item.id] = Planned(action: action, direction: direction, vendor: vendor, scanRows: reused ? row.map { [$0] } : nil)
            }
        }
        return planned
    }

    /// One scan for every candidate, one file at a time (as the conversions run).
    static func scan(_ files: [URL]) throws -> [[String: Any]] {
        let reply = try RustCore.engine(["mode": "scan", "inputs": files.map(\.path), "direction": "to-apple",
                                         "full_rows": true, "skip_unsupported": true, "concurrency": 1])
        return reply["rows"] as? [[String: Any]] ?? []
    }

    /// The row whose `relative` (to the scan's common folder) is the longest tail of `file`.
    private static func row(for file: URL, in rows: [[String: Any]]) -> [String: Any]? {
        rows.filter { row in
            guard let relative = row["relative"] as? String, !relative.isEmpty else { return false }
            return file.path == relative || file.path.hasSuffix("/" + relative)
        }.max { ($0["relative"] as? String ?? "").count < ($1["relative"] as? String ?? "").count }
    }

    /// What one conversion call's own outcome means for its row.
    static func outcome(_ result: ConversionResult) -> Outcome {
        let rows = result.outcome?["items"] as? [[String: Any]] ?? []
        guard rows.count == 1, let row = rows.first else {
            return .failed(result.items.first?.detail ?? String(localized: "Couldn't convert this photo"))
        }
        switch row["category"] as? String {
        case "converted", "resumed", "copied":
            let files = (row["result_files"] as? [String] ?? []).map { URL(fileURLWithPath: $0) }
            guard !files.isEmpty, files.allSatisfy({ FileManager.default.fileExists(atPath: $0.path) }) else {
                return .failed(String(localized: "Couldn't find converted files."))
            }
            return .done(files)
        case "skipped", "static": return .skipped
        default: return .failed(CoreText.display(row["detail"] as? String ?? ""))
        }
    }
}
