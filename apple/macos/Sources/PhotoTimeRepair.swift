// Adapted from the sibling PhotoTime project's PhotoEngine.swift.
// Second-stage support only: no UI, automatic pipeline invocation or manifest mutation.
// Thin bridge to the shared Rust core (`photo-time-plan`, `photo-time-fallbacks`,
// `photo-time-output`, `photo-time-write`, `photo-time-publish`, `filename-time`).
import Foundation

struct TimeRepairError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
    init(_ message: String) { self.message = message }
}

enum PhotoTimeRepair {
    struct Input {
        // The first stage's still output, never the original Motion Photo container.
        let photo: URL
        // Original source basename, independent of conversion/temporary output names.
        let originalFilename: String
    }
    enum TimeSource: String { case filenameDateTime, unixTimestamp, filenameOrder }
    struct Plan {
        let input: Input
        let date: Date
        let source: TimeSource
        let zone: TimeZone
        let sourceDigest: Data
    }
    struct Rejection {
        let input: Input
        let reason: String
    }
    struct PlanningResult {
        var plans: [Plan] = []
        var preserved: [Input] = []
        var rejected: [Rejection] = []
    }

    /// Run after conversion, before hashing outputs, sealing manifests and Photos import.
    /// The caller publishes the new copy only after its format-specific verification succeeds.
    /// Single-photo facts reading (IPTC/EXIF/TIFF/XMP, SHA-256) and planning rules live in
    /// the shared Rust core (`photo-time-plan`).
    static func planSecondStep(inputs: [Input], now: Date = Date(), zone: TimeZone = .current) -> PlanningResult {
        var result = PlanningResult()
        guard !inputs.isEmpty else { return result }
        var keys: [URL: Int] = [:]
        var nextKey = 0
        var request: [[String: Any]] = []
        for input in inputs {
            // Each distinct photo (standardizedFileURL equality) is read once in core.
            let url = input.photo.standardizedFileURL
            let key: Int
            if let known = keys[url] { key = known } else { key = nextKey; nextKey += 1; keys[url] = key }
            request.append(["name": input.originalFilename, "stem": stem(input.originalFilename),
                            "path": input.photo.path, "file": url.path, "key": key])
        }
        let outcomes: [[String: Any]]
        do {
            let reply = try RustCore.engine(["mode": "photo-time-plan", "zone": zone.identifier,
                                             "now": now.timeIntervalSinceReferenceDate.description, "inputs": request])
            guard let list = reply["outcomes"] as? [[String: Any]] else { throw TimeRepairError("Rust engine: invalid photo-time plan") }
            outcomes = list
        } catch {
            var seen = Set<Int>()
            for (input, item) in zip(inputs, request) where seen.insert(item["key"] as! Int).inserted {
                result.rejected.append(Rejection(input: input, reason: error.localizedDescription))
            }
            return result
        }
        for outcome in outcomes {
            guard let index = outcome["input"] as? Int, inputs.indices.contains(index) else { continue }
            let input = inputs[index]
            switch outcome["kind"] as? String {
            case "plan":
                guard let text = outcome["date"] as? String, let interval = Double(text),
                      let source = (outcome["source"] as? String).flatMap(TimeSource.init(rawValue:)),
                      let hex = outcome["digest"] as? String, let digest = hexData(hex) else { continue }
                result.plans.append(Plan(input: input, date: Date(timeIntervalSinceReferenceDate: interval), source: source,
                                         zone: zone, sourceDigest: digest))
            case "preserved": result.preserved.append(input)
            default:
                result.rejected.append(Rejection(input: input, reason: outcome["reason"] as? String ?? ""))
            }
        }
        return result
    }

    /// Foundation's stem of an original filename (macOS keeps a dot whose "extension" has a space).
    static func stem(_ filename: String) -> String {
        ((filename as NSString).lastPathComponent as NSString).deletingPathExtension
    }

    /// `PhotoTimeOutputProcessor`'s synthetic order times, keyed by `standardizedFileURL.path`:
    /// source photos known to lack every capture date (`missing`) and without a filename
    /// time get `base`, `base + 1`, ... in planning order (core `photo-time-fallbacks`).
    static func fallbackTimes(files: [URL], originalName: (URL) -> String, missing: (URL) -> Bool?,
                              zone: TimeZone, base: Date) throws -> [String: Date] {
        guard !files.isEmpty else { return [:] }
        let request: [[String: Any]] = files.map { file in
            ["name": originalName(file), "stem": stem(originalName(file)), "path": file.path,
             "key": file.standardizedFileURL.path, "missing": missing(file).map { $0 as Any } ?? NSNull()]
        }
        let reply = try RustCore.engine(["mode": "photo-time-fallbacks", "zone": zone.identifier,
                                         "base": base.timeIntervalSinceReferenceDate.description, "files": request])
        guard let list = reply["fallbacks"] as? [Any], list.count == files.count else { throw TimeRepairError("Rust engine: invalid photo-time fallbacks") }
        var result: [String: Date] = [:]
        for (file, value) in zip(files, list) {
            if let text = value as? String, let interval = Double(text) {
                result[file.standardizedFileURL.path] = Date(timeIntervalSinceReferenceDate: interval)
            }
        }
        return result
    }

    enum OutputAction: Equatable { case rejected, preserved, unrecognized, write, fail(String) }
    /// What happens to one converted still (core `photo-time-output`): never written over a
    /// date its source had; order times only when synthetic times are on.
    static func outputAction(kind: String?, source: TimeSource?, sourceMissing: Bool?, synthetic: Bool, role: String) throws -> OutputAction {
        let reply = try RustCore.engine(["mode": "photo-time-output", "kind": kind.map { $0 as Any } ?? NSNull(),
            "source": source.map { $0.rawValue as Any } ?? NSNull(), "source_missing": sourceMissing.map { $0 as Any } ?? NSNull(),
            "synthetic": synthetic, "role": role])
        switch reply["action"] as? String {
        case "rejected": return .rejected
        case "preserved": return .preserved
        case "unrecognized": return .unrecognized
        case "write": return .write
        case "fail": return .fail(reply["reason"] as? String ?? "")
        default: throw TimeRepairError("Rust engine: invalid photo-time output action")
        }
    }
    static func outputAction(_ planned: PlanningResult, sourceMissing: Bool?, synthetic: Bool, role: String) throws -> OutputAction {
        let kind = !planned.rejected.isEmpty ? "rejected" : !planned.preserved.isEmpty ? "preserved" : planned.plans.isEmpty ? nil : "plan"
        return try outputAction(kind: kind, source: planned.plans.first?.source, sourceMissing: sourceMissing, synthetic: synthetic, role: role)
    }

    static func formatter(zone: TimeZone, format: String = "yyyy:MM:dd HH:mm:ss") -> DateFormatter {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.calendar = Calendar(identifier: .gregorian)
        formatter.timeZone = zone
        formatter.dateFormat = format
        return formatter
    }

    /// Writes EXIF capture time to a staged copy via Rust core (`photo-time-write`),
    /// runs `verifyFeatures` on `(source, staged)`, and atomically publishes via
    /// Rust core (`photo-time-publish`).
    static func write(_ photo: Plan, to destination: URL,
                      verifyFeatures: (URL, URL) throws -> Void) throws {
        let digestHex = photo.sourceDigest.map { String(format: "%02x", $0) }.joined()
        let reply = try RustCore.engine([
            "mode": "photo-time-write",
            "source": photo.input.photo.path,
            "destination": destination.path,
            "date": photo.date.timeIntervalSinceReferenceDate.description,
            "zone": photo.zone.identifier,
            "source_digest": digestHex,
            "publish": false
        ])
        guard let stagedPath = reply["staged"] as? String else {
            throw TimeRepairError("Rust engine: invalid photo-time write response")
        }
        let staged = URL(fileURLWithPath: stagedPath)
        defer { try? FileManager.default.removeItem(at: staged) }
        try verifyFeatures(photo.input.photo, staged)
        _ = try RustCore.engine([
            "mode": "photo-time-publish",
            "source": photo.input.photo.path,
            "staged": staged.path,
            "destination": destination.path,
            "source_digest": digestHex
        ])
    }

    private static func hexData(_ hex: String) -> Data? {
        let bytes = Array(hex.utf8)
        guard bytes.count % 2 == 0 else { return nil }
        var out = Data(capacity: bytes.count / 2)
        for i in stride(from: 0, to: bytes.count, by: 2) {
            guard let hi = hexNibble(bytes[i]), let lo = hexNibble(bytes[i + 1]) else { return nil }
            out.append((hi << 4) | lo)
        }
        return out
    }

    private static func hexNibble(_ byte: UInt8) -> UInt8? {
        switch byte {
        case 48...57: return byte - 48
        case 65...70: return byte - 55
        case 97...102: return byte - 87
        default: return nil
        }
    }
}

extension PhotoTimeRepair {
    struct InferredTime {
        let date: Date
        let source: TimeSource
    }

    /// Filename capture times found, validated and resolved in `zone` by the shared Rust core
    /// (`filename-time` with a zone, core/src/engine/decisions/filename_time.rs and
    /// photo_time.rs): wall-clock tokens in `zone` (a time the zone skips is rejected; a
    /// repeated one is its first occurrence), explicit offsets and Unix tokens as given.
    static func inferredTimes(filenames: [String], zone: TimeZone) -> [InferredTime?] {
        guard !filenames.isEmpty else { return [] }
        guard let reply = try? RustCore.engine(["mode":"filename-time","filenames":filenames.map(stem),"stems":true,"zone":zone.identifier]),
              let list = reply["resolved"] as? [Any], list.count == filenames.count else {
            return filenames.map { _ in nil }
        }
        return list.map { value in
            guard let value = value as? [String:Any], let source = (value["source"] as? String).flatMap(TimeSource.init(rawValue:)),
                  let text = value["date"] as? String, let interval = Double(text) else { return nil }
            return InferredTime(date: Date(timeIntervalSinceReferenceDate: interval), source: source)
        }
    }
    /// Complete date+time or Unix tokens only. Invalid or ambiguous names use the
    /// caller's filename-order fallback, never file modification/creation dates.
    static func inferredTime(filename: String, zone: TimeZone) -> InferredTime? {
        inferredTimes(filenames: [filename], zone: zone)[0]
    }
}
