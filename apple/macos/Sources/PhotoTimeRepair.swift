// Adapted from the sibling PhotoTime project's PhotoEngine.swift.
// Second-stage support only: no UI, automatic pipeline invocation or manifest mutation.
import Foundation
import ImageIO
import CryptoKit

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
    /// The rules (order, existing dates never replaced, filename times in `zone`, synthetic
    /// order times, EXIF year range) are the shared Rust core's (`photo-time-plan`,
    /// core/src/engine/decisions/photo_time.rs); this reads the facts they rest on.
    static func planSecondStep(inputs: [Input], now: Date = Date(), zone: TimeZone = .current) -> PlanningResult {
        var result = PlanningResult()
        guard !inputs.isEmpty else { return result }
        var keys: [URL: Int] = [:]
        var facts: [PhotoFacts] = []
        var request: [[String: Any]] = []
        for input in inputs {
            // Each distinct photo (standardizedFileURL equality) is read once.
            let url = input.photo.standardizedFileURL
            let key: Int
            if let known = keys[url] { key = known } else { key = facts.count; keys[url] = key; facts.append(photoFacts(url)) }
            request.append(["name": input.originalFilename, "stem": stem(input.originalFilename), "path": input.photo.path,
                            "key": key, "facts": facts[key].json])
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
            let input = inputs[index], fact = facts[request[index]["key"] as! Int]
            switch outcome["kind"] as? String {
            case "plan":
                guard let text = outcome["date"] as? String, let interval = Double(text),
                      let source = (outcome["source"] as? String).flatMap(TimeSource.init(rawValue:)), let digest = fact.digest else { continue }
                result.plans.append(Plan(input: input, date: Date(timeIntervalSinceReferenceDate: interval), source: source,
                                         zone: zone, sourceDigest: digest))
            case "preserved": result.preserved.append(input)
            default:
                let reason = outcome["facts_error"] as? Bool == true ? fact.error ?? "" : outcome["reason"] as? String ?? ""
                result.rejected.append(Rejection(input: input, reason: reason))
            }
        }
        return result
    }

    /// What `planSecondStep` reads of one photo, in the order it reads it.
    struct PhotoFacts {
        var json: [String: Any]
        var error: String? = nil
        var digest: Data? = nil
    }
    static func photoFacts(_ url: URL) -> PhotoFacts {
        do {
            let info = try url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
            guard info.isRegularFile == true, info.isSymbolicLink != true else { return PhotoFacts(json: ["plain": false]) }
            let data = try Data(contentsOf: url)
            guard let image = CGImageSourceCreateWithData(data as CFData, nil),
                  CGImageSourceGetCount(image) == 1,
                  let properties = CGImageSourceCopyPropertiesAtIndex(image, 0, nil) as? [String: Any],
                  (properties[kCGImagePropertyPixelWidth as String] as? Int ?? 0) > 0,
                  (properties[kCGImagePropertyPixelHeight as String] as? Int ?? 0) > 0,
                  let type = CGImageSourceGetType(image),
                  ["public.jpeg", "public.heic", "public.heif", "public.png", "public.tiff"].contains(type as String)
            else { return PhotoFacts(json: ["image": false]) }
            let exif = properties[kCGImagePropertyExifDictionary as String] as? [String: Any] ?? [:]
            let tiff = properties[kCGImagePropertyTIFFDictionary as String] as? [String: Any] ?? [:]
            let iptc = properties[kCGImagePropertyIPTCDictionary as String] as? [String:Any] ?? [:]
            let times = [iptc["DateCreated"] as? String,iptc["DigitalCreationDate"] as? String,
                         exif[kCGImagePropertyExifDateTimeOriginal as String] as? String,
                         exif[kCGImagePropertyExifDateTimeDigitized as String] as? String,
                         tiff[kCGImagePropertyTIFFDateTime as String] as? String, xmpDate(image)]
            return PhotoFacts(json: ["dates": times.compactMap { $0 }], digest: Data(SHA256.hash(data: data)))
        } catch { return PhotoFacts(json: ["error": true], error: error.localizedDescription) }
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

    static func write(_ photo: Plan, to destination: URL,
                      verifyFeatures: (URL, URL) throws -> Void) throws {
        let zone = photo.zone
        guard !FileManager.default.fileExists(atPath: destination.path) else {
            throw TimeRepairError("输出文件已存在，未覆盖。")
        }
        guard let source = CGImageSourceCreateWithURL(photo.input.photo as CFURL, nil),
              CGImageSourceGetCount(source) == 1,
              let type = CGImageSourceGetType(source) else { throw TimeRepairError("无法读取单张静态照片。") }
        if Data(SHA256.hash(data: try Data(contentsOf: photo.input.photo))) != photo.sourceDigest {
            throw TimeRepairError("照片在计划后发生变化，请重新生成计划。")
        }
        let stamp = formatter(zone: zone).string(from: photo.date)
        // Image I/O's property-to-XMP bridge requires ISO 8601, not EXIF's colon format.
        let xmpStamp = formatter(zone: zone, format: "yyyy-MM-dd'T'HH:mm:ssXXXXX").string(from: photo.date)
        let metadata = CGImageMetadataCreateMutable()
        let fields: [(CFString, CFString, String)] = [
            (kCGImagePropertyExifDictionary, kCGImagePropertyExifDateTimeOriginal, xmpStamp),
            (kCGImagePropertyExifDictionary, kCGImagePropertyExifDateTimeDigitized, xmpStamp),
            (kCGImagePropertyTIFFDictionary, kCGImagePropertyTIFFDateTime, xmpStamp),
            (kCGImagePropertyExifDictionary, kCGImagePropertyExifOffsetTimeOriginal, offset(for: photo.date, zone: zone)),
            (kCGImagePropertyExifDictionary, kCGImagePropertyExifOffsetTimeDigitized, offset(for: photo.date, zone: zone)),
            (kCGImagePropertyExifDictionary, kCGImagePropertyExifOffsetTime, offset(for: photo.date, zone: zone))
        ]
        for (dictionary, property, value) in fields {
            guard CGImageMetadataSetValueMatchingImageProperty(metadata, dictionary, property, value as CFString)
            else { throw TimeRepairError("无法设置拍摄时间元数据。") }
        }

        let temporary = destination.deletingLastPathComponent()
            .appendingPathComponent(".writing-\(UUID().uuidString).\(destination.pathExtension)")
        defer { try? FileManager.default.removeItem(at: temporary) }
        guard let writer = CGImageDestinationCreateWithURL(temporary as CFURL, type, 1, nil)
        else { throw TimeRepairError("系统不支持写入此图片格式。") }
        if ["public.png", "public.tiff"].contains(type as String) {
            // On Monterey the copy API leaves existing PNG EXIF dates unchanged.
            // PNG/TIFF instead use lossless encoding with explicit EXIF properties.
            var properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [String: Any] ?? [:]
            var exif = properties[kCGImagePropertyExifDictionary as String] as? [String: Any] ?? [:]
            exif[kCGImagePropertyExifDateTimeOriginal as String] = stamp
            exif[kCGImagePropertyExifDateTimeDigitized as String] = stamp
            for key in [kCGImagePropertyExifOffsetTime, kCGImagePropertyExifOffsetTimeOriginal, kCGImagePropertyExifOffsetTimeDigitized] {
                exif[key as String] = offset(for: photo.date, zone: zone)
            }
            properties[kCGImagePropertyExifDictionary as String] = exif
            var tiff = properties[kCGImagePropertyTIFFDictionary as String] as? [String: Any] ?? [:]
            tiff[kCGImagePropertyTIFFDateTime as String] = stamp
            if type as String == "public.tiff" { tiff[kCGImagePropertyTIFFCompression as String] = 5 }
            properties[kCGImagePropertyTIFFDictionary as String] = tiff
            CGImageDestinationAddImageFromSource(writer, source, 0, properties as CFDictionary)
            guard CGImageDestinationFinalize(writer) else { throw TimeRepairError("无损格式导出失败。") }
        } else {
            var error: Unmanaged<CFError>?
            let options: [CFString: Any] = [kCGImageDestinationMetadata: metadata,
                                          kCGImageDestinationMergeMetadata: true]
            guard CGImageDestinationCopyImageSource(writer, source, options as CFDictionary, &error) else {
                let detail = error?.takeRetainedValue().localizedDescription ?? "系统不支持此格式的无损元数据写入。"
                throw TimeRepairError(detail)
            }
        }
        // Read the actual output back before publishing it. Never silently produce an untagged copy.
        guard let check = CGImageSourceCreateWithURL(temporary as CFURL, nil),
              let properties = CGImageSourceCopyPropertiesAtIndex(check, 0, nil) as? [String: Any],
              let exif = properties[kCGImagePropertyExifDictionary as String] as? [String: Any],
              exif[kCGImagePropertyExifDateTimeOriginal as String] as? String == stamp,
              exif[kCGImagePropertyExifDateTimeDigitized as String] as? String == stamp else {
            throw TimeRepairError("写入后校验失败，未导出此照片。")
        }
        // Monterey's HEIC writer stores the offset in the XMP date, without exposing
        // EXIF OffsetTimeOriginal. Accept that representation only after reading it back.
        let exifOffset = exif[kCGImagePropertyExifOffsetTimeOriginal as String] as? String
        guard exifOffset == offset(for: photo.date, zone: zone) || xmpDate(check) == xmpStamp
        else { throw TimeRepairError("时区写入校验失败，未导出此照片。") }
        try verifyFeatures(photo.input.photo, temporary)
        guard Data(SHA256.hash(data: try Data(contentsOf: photo.input.photo))) == photo.sourceDigest else {
            throw TimeRepairError("写入期间来源发生变化，请重新生成计划。")
        }
        try FileManager.default.moveItem(at: temporary, to: destination)
    }

    static func xmpDate(_ source: CGImageSource) -> String? {
        guard let metadata = CGImageSourceCopyMetadataAtIndex(source, 0, nil),
              let tag = CGImageMetadataCopyTagMatchingImageProperty(metadata,
                kCGImagePropertyExifDictionary, kCGImagePropertyExifDateTimeOriginal)
        else { return nil }
        return CGImageMetadataTagCopyValue(tag) as? String
    }

    static func offset(for date: Date, zone: TimeZone) -> String {
        let seconds = zone.secondsFromGMT(for: date)
        return String(format: "%@%02d:%02d", seconds < 0 ? "-" : "+", abs(seconds) / 3600, abs(seconds) % 3600 / 60)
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
