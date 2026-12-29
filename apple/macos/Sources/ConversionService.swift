import Foundation
import ImageIO

struct ConversionJob {
    let sources: [URL]
    let output: URL
    let options: ConversionOptions
    var scanRows: [ScanRow]? = nil
}

typealias ExistingOutputPresenter = (URL, URL, @escaping (ExistingOutputDecision) -> Void) -> Void

// Completion/progress/presentation callbacks are delivered on the main queue.
// Implementations own execution, never the lifetime of a SwiftUI View.
protocol ConversionServing {
    func scan(sources: [URL], direction: ConversionDirection, token: StopToken, rowsReady: @escaping ([ScanRow]) -> Void,
              progress: @escaping (Int, Int) -> Void, completion: @escaping (Result<[ScanRow], Error>) -> Void)
    func project(sources: [URL], direction: ConversionDirection, token: StopToken, rowsReady: @escaping ([ScanRow]) -> Void, progress: @escaping (Int,Int) -> Void, completion: @escaping (Result<[ScanRow],Error>) -> Void)
    func clearInspections()
    // Synchronous best-effort removal of private temporary copies, for app termination.
    func purgeInspections()
    func run(job: ConversionJob, token: StopToken, existingOutput: @escaping ExistingOutputPresenter,
             progress: @escaping (BatchProgress) -> Void, completion: @escaping (Result<BatchOutcome, Error>) -> Void)
}

extension ConversionServing {
    func project(sources:[URL], direction:ConversionDirection, token:StopToken, rowsReady:@escaping ([ScanRow])->Void, progress:@escaping (Int,Int)->Void, completion:@escaping (Result<[ScanRow],Error>)->Void) {
        scan(sources:sources,direction:direction,token:token,rowsReady:rowsReady,progress:progress,completion:completion)
    }
    func clearInspections() {}
    func purgeInspections() {}
}

// Safe even if the user cancels while the platform sheet is still being presented.
// Cancellation can release the worker without depending on a sheet's callback.
final class OutputDecisionLatch {
    private let lock = NSLock()
    private let semaphore = DispatchSemaphore(value: 0)
    private var decision: ExistingOutputDecision?

    func resolve(_ value: ExistingOutputDecision) {
        lock.lock()
        guard decision == nil else { lock.unlock(); return }
        decision = value
        lock.unlock()
        semaphore.signal()
    }

    func wait(token: StopToken) -> ExistingOutputDecision {
        while semaphore.wait(timeout: .now() + 0.1) == .timedOut {
            if token.isCancelled { resolve(.cancel) }
        }
        lock.lock(); defer { lock.unlock() }
        return token.isCancelled ? .cancel : decision ?? .cancel
    }
}

final class ConversionService: ConversionServing {
    private let worker = DispatchQueue(label: "app.motionlive.conversion", qos: .userInitiated)
    let inspections = SourceInspectionCache()

    private func inspectSources(sources: [URL], direction: ConversionDirection, token: StopToken, rowsReady: @escaping ([ScanRow]) -> Void,
              progress: @escaping (Int, Int) -> Void, completion: @escaping (Result<[ScanRow], Error>) -> Void) {
        worker.async {
            var lastUpdate = Date.distantPast
            let result = Result {
                try self.inspections.rows(sources:sources,direction:direction,token:token,rowsReady: { rows in
                    DispatchQueue.main.async { rowsReady(rows) }
                }) { index, total in
                    let now = Date()
                    if index == total || now.timeIntervalSince(lastUpdate) >= 0.1 {
                        lastUpdate = now
                        DispatchQueue.main.async { progress(index, total) }
                    }
                }
            }
            DispatchQueue.main.async { completion(result) }
        }
    }

    func scan(sources:[URL], direction:ConversionDirection, token:StopToken, rowsReady:@escaping ([ScanRow])->Void, progress:@escaping (Int,Int)->Void, completion:@escaping (Result<[ScanRow],Error>)->Void) {
        inspectSources(sources:sources,direction:direction,token:token,rowsReady:rowsReady,progress:progress,completion:completion)
    }
    func project(sources:[URL], direction:ConversionDirection, token:StopToken, rowsReady:@escaping ([ScanRow])->Void, progress:@escaping (Int,Int)->Void, completion:@escaping (Result<[ScanRow],Error>)->Void) {
        inspectSources(sources:sources,direction:direction,token:token,rowsReady:rowsReady,progress:progress,completion:completion)
    }
    func clearInspections() { worker.async { self.inspections.clear() } }
    func purgeInspections() {
        let done = DispatchSemaphore(value:0)
        worker.async { self.inspections.clear(); done.signal() }
        // A cancelled scan stops between files; never hold termination for long.
        if done.wait(timeout:.now() + 2) == .timedOut { inspections.removeFolder() }
    }

    func run(job: ConversionJob, token: StopToken, existingOutput: @escaping ExistingOutputPresenter,
             progress: @escaping (BatchProgress) -> Void, completion: @escaping (Result<BatchOutcome, Error>) -> Void) {
        worker.async {
            // Coalesce high-frequency per-item progress callbacks onto the main
            // queue (~100 ms frames) without dropping any terminal/per-file row.
            let bufferLock = NSLock()
            var pendingUpdates: [BatchProgress] = []
            var flushScheduled = false
            func drainToMain() {
                bufferLock.lock()
                let batch = pendingUpdates
                pendingUpdates.removeAll(keepingCapacity: true)
                flushScheduled = false
                bufferLock.unlock()
                guard !batch.isEmpty else { return }
                DispatchQueue.main.async {
                    for item in batch { progress(item) }
                }
            }
            let result = Result {
                let outputTimes = try PhotoTimeOutputProcessor.make(options:job.options,sources:job.sources,token:token)
                return try NativeBatch.run(sources: job.sources, output: job.output, options: job.options, token: token, scanRows: job.scanRows,
                    existingOutput: { source, target in
                        drainToMain()
                        let latch = OutputDecisionLatch()
                        DispatchQueue.main.async {
                            guard !token.isCancelled else { latch.resolve(.cancel); return }
                            existingOutput(source, target) { latch.resolve($0) }
                        }
                        return latch.wait(token: token)
                    },outputTimes:outputTimes) { update in
                        let isTerminal = update.total > 0 && update.index >= update.total
                        bufferLock.lock()
                        pendingUpdates.append(update)
                        let shouldSchedule = !flushScheduled
                        if !isTerminal && shouldSchedule { flushScheduled = true }
                        bufferLock.unlock()
                        if isTerminal {
                            drainToMain()
                        } else if shouldSchedule {
                            self.worker.asyncAfter(deadline: .now() + .milliseconds(100)) {
                                drainToMain()
                            }
                        }
                    }
            }
            drainToMain()
            DispatchQueue.main.async { completion(result) }
        }
    }
}

// Thin Swift wrapper over the shared Rust incremental source-inspection cache
// (`core/src/engine/inspection_cache.rs`, C ABI `ms_inspection_cache_*`).
// Rust owns folder inventories, directory listings, sibling stamps, file-version
// validation, compact temporary snapshots, direction projections, and host facts.
final class SourceInspectionCache {
    private let core = RustCore.InspectionCache()
    var folder: URL { core.folder }
    var enumerationCount: Int { Int(core.stats().enumeration_count) }
    var parseCount: Int { Int(core.stats().parse_count) }
    var pairValidationCount: Int { Int(core.stats().pair_validation_count) }
    var transferValidationCount: Int { Int(core.stats().transfer_validation_count) }
    var sourceReadCount: Int { Int(core.stats().source_read_count) }
    var projectionHitCount: Int { Int(core.stats().projection_hit_count) }

    // Touches only the immutable folder path in Rust, so it is safe from any thread.
    func removeFolder() { core.removeFolder() }
    func clear() { core.clear() }
    func rows(sources:[URL], direction:ConversionDirection, token:StopToken, rowsReady:([ScanRow])->Void,
              progress:(Int,Int)->Void) throws -> [ScanRow] {
        try core.rows(sources:sources,direction:direction.rawValue,token:token,rowsReady:rowsReady,progress:progress)
    }
}

// Source facts only. Never infer a date or write the input while scanning.
enum SourcePhotoTimeFacts {
    static func missing(at url: URL) -> Bool? {
        guard let image = CGImageSourceCreateWithURL(url as CFURL,nil),
              CGImageSourceGetCount(image) == 1,
              let properties = CGImageSourceCopyPropertiesAtIndex(image,0,nil) as? [String:Any],
              (properties[kCGImagePropertyPixelWidth as String] as? Int ?? 0) > 0,
              (properties[kCGImagePropertyPixelHeight as String] as? Int ?? 0) > 0 else { return nil }
        let exif = properties[kCGImagePropertyExifDictionary as String] as? [String:Any] ?? [:]
        let tiff = properties[kCGImagePropertyTIFFDictionary as String] as? [String:Any] ?? [:]
        let iptc = properties[kCGImagePropertyIPTCDictionary as String] as? [String:Any] ?? [:]
        var dates = [iptc["DateCreated"] as? String,iptc["DigitalCreationDate"] as? String,
                     exif[kCGImagePropertyExifDateTimeOriginal as String] as? String,
                     exif[kCGImagePropertyExifDateTimeDigitized as String] as? String,
                     tiff[kCGImagePropertyTIFFDateTime as String] as? String]
        if let metadata = CGImageSourceCopyMetadataAtIndex(image,0,nil),
           let tag = CGImageMetadataCopyTagMatchingImageProperty(metadata,kCGImagePropertyExifDictionary,kCGImagePropertyExifDateTimeOriginal) {
            dates.append(CGImageMetadataTagCopyValue(tag) as? String)
        }
        return !dates.compactMap { $0 }.contains { !$0.trimmingCharacters(in:.whitespacesAndNewlines).isEmpty }
    }
}

// Runs synchronously on Rust workers, exclusively inside an unpublished resource group.
enum PhotoTimeOutputProcessor {
    static func make(options: ConversionOptions, sources: [URL], token: StopToken) throws -> OutputTimeProcessor? {
        guard let settings = options.photoTime,
              let zoneID = settings["zone"] as? String, let zone = TimeZone(identifier:zoneID),
              let reference = settings["epoch"] as? Double, reference > 0 else { return nil }
        let synthetic = settings["synthetic"] as? Bool ?? false
        let base = Date(timeIntervalSince1970:reference)
        let originalNames = options.photoTimeOriginalNames
        let originalName: (URL) -> String = { originalNames[$0.standardizedFileURL.path] ?? $0.lastPathComponent }
        let files = try CoreInputSelection.selection(sources).entries
        var sourceMissing: [String:Bool] = [:]
        for file in files {
            if let missing = SourcePhotoTimeFacts.missing(at:file) { sourceMissing[file.standardizedFileURL.path] = missing }
        }
        let frozenSourceMissing = sourceMissing
        // Order and synthetic times are the shared Rust core's (photo-time-fallbacks).
        let frozenFallback = try PhotoTimeRepair.fallbackTimes(files:files,originalName:originalName,
            missing:{ frozenSourceMissing[$0.standardizedFileURL.path] },zone:zone,base:base)
        return { stage,source,manifest in
            guard !token.isCancelled else { throw Failure("已停止，时间补全未发布") }
            guard let names = manifest["output_files"] as? [String:String] else { throw Failure("时间补全缺少完整输出资源") }
            let members = (manifest["burst"] as? [String:Any])?["members"] as? [[String:Any]] ?? []
            var records: [[String:Any]] = []
            var dates: [String:Date] = [:]
            for (role,name) in names.sorted(by:{$0.key < $1.key}) {
                guard !name.contains("/"), !name.contains("\\"), name != ".", name != ".." else { throw Failure("时间补全输出路径无效") }
                let output = stage.appendingPathComponent(name)
                guard ["jpg","jpeg","heic","heif"].contains(output.pathExtension.lowercased()) else { continue }
                let origin = members.first(where:{$0["file"] as? String == name}).flatMap { $0["source"] as? String }.map { URL(fileURLWithPath:$0) } ?? source
                let input = PhotoTimeRepair.Input(photo:output,originalFilename:originalName(origin))
                let planned = PhotoTimeRepair.planSecondStep(inputs:[input],now:frozenFallback[origin.standardizedFileURL.path] ?? base,zone:zone)
                // Never over a date the source had (shared Rust core, photo-time-output).
                switch try PhotoTimeRepair.outputAction(planned,sourceMissing:frozenSourceMissing[origin.standardizedFileURL.path],
                                                         synthetic:synthetic,role:role) {
                case .rejected: throw Failure(planned.rejected.first?.reason ?? "无法生成照片时间计划")
                case .preserved:
                    records.append(["file":name,"status":"preserved","source":"existing-metadata"])
                    if let date = captureDate(output,zone:zone) { dates[name] = date }
                    continue
                case .unrecognized:
                    records.append(["file":name,"status":"unrecognized","detail":"没有可靠时间；未启用合成排序时间，未写元数据"])
                    continue
                case .fail(let reason): throw Failure(reason)
                case .write: break
                }
                guard let plan = planned.plans.first else { throw Failure("无法生成照片时间计划") }
                let candidate = stage.appendingPathComponent(".time-" + UUID().uuidString + "." + output.pathExtension)
                defer { try? FileManager.default.removeItem(at:candidate) }
                let originalAttributes = try FileManager.default.attributesOfItem(atPath:output.path)
                try PhotoTimeRepair.write(plan,to:candidate,verifyFeatures:verifyFeatures)
                var retainedTimes: [FileAttributeKey:Any] = [:]
                for key in [FileAttributeKey.creationDate,.modificationDate] { retainedTimes[key] = originalAttributes[key] }
                try FileManager.default.setAttributes(retainedTimes,ofItemAtPath:candidate.path)
                guard !token.isCancelled else { throw Failure("已停止，时间补全未发布") }
                // Only this private staging member is replaced; originals and published results stay read-only.
                _ = try FileManager.default.replaceItemAt(output,withItemAt:candidate)
                dates[name] = captureDate(output,zone:zone) ?? plan.date
                records.append(["file":name,"status":"written","source":plan.source.rawValue,"original_filename":originalName(origin),
                                "date":ISO8601DateFormatter().string(from:plan.date),"zone":plan.zone.identifier,
                                "synthetic":plan.source == .filenameOrder])
            }
            var fileTimeRecords: [[String:Any]] = []
            if options.exifFileTimes {
                let sharedDate = (manifest["burst"] == nil) ? names["still"].flatMap { dates[$0] } ?? (dates.count == 1 ? dates.values.first : nil) : nil
                for name in names.values {
                    let file = stage.appendingPathComponent(name)
                    let date = dates[name] ?? sharedDate
                    if let date = date {
                        try FileManager.default.setAttributes([.creationDate:date,.modificationDate:date],ofItemAtPath:file.path)
                        let actual = try FileManager.default.attributesOfItem(atPath:file.path)
                        guard let modified = actual[.modificationDate] as? Date, let created = actual[.creationDate] as? Date,
                              abs(modified.timeIntervalSince(date)) < 1, abs(created.timeIntervalSince(date)) < 1 else {
                            throw Failure("输出文件创建或修改时间未正确写入，未发布")
                        }
                        fileTimeRecords.append(["file":name,"status":"written","date":ISO8601DateFormatter().string(from:date)])
                    } else {
                        fileTimeRecords.append(["file":name,"status":"source-file-time-fallback","detail":"没有可用 EXIF 时间，沿用来源文件时间"])
                    }
                }
            }
            return ["settings":settings,"records":records,"file_times":options.exifFileTimes,"file_time_records":fileTimeRecords]
        }
    }
    private static func captureDate(_ url: URL, zone: TimeZone) -> Date? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL,nil),
              let props = CGImageSourceCopyPropertiesAtIndex(source,0,nil) as? [String:Any] else { return nil }
        let exif = props[kCGImagePropertyExifDictionary as String] as? [String:Any] ?? [:]
        guard let text = exif[kCGImagePropertyExifDateTimeOriginal as String] as? String else { return nil }
        var fixed = zone
        if let offset = exif[kCGImagePropertyExifOffsetTimeOriginal as String] as? String,
           let z = PhotoLibraryService.exifOffsetZone(offset.trimmingCharacters(in: .whitespaces)) {
            fixed = z
        }
        return PhotoTimeRepair.formatter(zone:fixed).date(from:text)
    }
    private static func verifyFeatures(_ before: URL, _ after: URL) throws {
        let original = Array(try Data(contentsOf:before)), candidate = Array(try Data(contentsOf:after))
        guard try RustCore.codingHash(original) == RustCore.codingHash(candidate),
              try RustCore.auxiliaryHashes(original) == RustCore.auxiliaryHashes(candidate),
              try RustCore.hdrFeatureFacts(original) == RustCore.hdrFeatureFacts(candidate),
              let a = CGImageSourceCreateWithURL(before as CFURL,nil),
              let b = CGImageSourceCreateWithURL(after as CFURL,nil),
              var pa = CGImageSourceCopyPropertiesAtIndex(a,0,nil) as? [String:Any],
              var pb = CGImageSourceCopyPropertiesAtIndex(b,0,nil) as? [String:Any] else {
            throw Failure("时间补全改变了图像编码或 HDR 资源，未发布")
        }
        let beforeGain = CGImageSourceCopyAuxiliaryDataInfoAtIndex(a,0,kCGImageAuxiliaryDataTypeHDRGainMap) as? [String:Any]
        let afterGain = CGImageSourceCopyAuxiliaryDataInfoAtIndex(b,0,kCGImageAuxiliaryDataTypeHDRGainMap) as? [String:Any]
        if let beforeGain = beforeGain, let afterGain = afterGain {
            guard beforeGain[kCGImageAuxiliaryDataInfoData as String] as? Data == afterGain[kCGImageAuxiliaryDataInfoData as String] as? Data,
                  NSDictionary(dictionary:beforeGain[kCGImageAuxiliaryDataInfoDataDescription as String] as? [String:Any] ?? [:]).isEqual(to:afterGain[kCGImageAuxiliaryDataInfoDataDescription as String] as? [String:Any] ?? [:]) else {
                throw Failure("时间补全改变了 HDR 增益图，未发布")
            }
            let beforeMetadata = beforeGain[kCGImageAuxiliaryDataInfoMetadata as String]
            let afterMetadata = afterGain[kCGImageAuxiliaryDataInfoMetadata as String]
            if let beforeMetadata = beforeMetadata, let afterMetadata = afterMetadata {
                guard CFGetTypeID(beforeMetadata as CFTypeRef) == CGImageMetadataGetTypeID(),
                      CFGetTypeID(afterMetadata as CFTypeRef) == CGImageMetadataGetTypeID() else { throw Failure("HDR 元数据类型无法验证") }
                let x = CGImageMetadataCreateXMPData(beforeMetadata as! CGImageMetadata,nil) as Data?
                let y = CGImageMetadataCreateXMPData(afterMetadata as! CGImageMetadata,nil) as Data?
                guard x == y else { throw Failure("时间补全改变了 HDR 增益图元数据，未发布") }
            } else if (beforeMetadata != nil) != (afterMetadata != nil) { throw Failure("HDR 增益图元数据未完整保留") }
        } else {
            guard (beforeGain != nil) == (afterGain != nil) else { throw Failure("HDR 辅助资源未完整保留") }
            if !(try RustCore.auxiliaryHashes(original)).isEmpty || (pa[kCGImagePropertyDepth as String] as? Int ?? 8) > 8 {
                throw Failure("系统不能验证此 HDR/辅助资源的时间写入保留，未发布；请关闭补缺或更改处理范围")
            }
        }
        // Compare every property except the explicitly requested date fields and file size.
        for key in [kCGImagePropertyExifDictionary as String,kCGImagePropertyTIFFDictionary as String,kCGImagePropertyIPTCDictionary as String] {
            if var value = pa[key] as? [String:Any] {
                for dateKey in ["DateTimeOriginal","DateTimeDigitized","DateTime","OffsetTime","OffsetTimeOriginal","OffsetTimeDigitized","DateCreated","DigitalCreationDate","DigitalCreationTime","TimeCreated"] { value[dateKey] = nil }
                pa[key] = value
            }
            if var value = pb[key] as? [String:Any] {
                for dateKey in ["DateTimeOriginal","DateTimeDigitized","DateTime","OffsetTime","OffsetTimeOriginal","OffsetTimeDigitized","DateCreated","DigitalCreationDate","DigitalCreationTime","TimeCreated"] { value[dateKey] = nil }
                pb[key] = value
            }
        }
        pa[kCGImagePropertyFileSize as String] = nil; pb[kCGImagePropertyFileSize as String] = nil
        if let value = pa[kCGImagePropertyExifDictionary as String] as? [String:Any], value.isEmpty { pa[kCGImagePropertyExifDictionary as String] = nil }
        if let value = pb[kCGImagePropertyExifDictionary as String] as? [String:Any], value.isEmpty { pb[kCGImagePropertyExifDictionary as String] = nil }
        if let value = pa[kCGImagePropertyTIFFDictionary as String] as? [String:Any], value.isEmpty { pa[kCGImagePropertyTIFFDictionary as String] = nil }
        if let value = pb[kCGImagePropertyTIFFDictionary as String] as? [String:Any], value.isEmpty { pb[kCGImagePropertyTIFFDictionary as String] = nil }
        if let value = pa[kCGImagePropertyIPTCDictionary as String] as? [String:Any], value.isEmpty { pa[kCGImagePropertyIPTCDictionary as String] = nil }
        if let value = pb[kCGImagePropertyIPTCDictionary as String] as? [String:Any], value.isEmpty { pb[kCGImagePropertyIPTCDictionary as String] = nil }
        guard NSDictionary(dictionary:pa).isEqual(to:pb) else { throw Failure("时间补全未能完整保留其他元数据或照片特性，未发布") }
    }
}
