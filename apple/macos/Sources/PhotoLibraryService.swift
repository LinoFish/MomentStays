import Foundation
import Photos
import ImageIO
import CoreLocation

struct LibraryScope: Codable, Equatable {
    var albumID: String?
    var direction: ConversionDirection
    var version: LibraryVersion
    var networkAllowed: Bool
    var key: String { "v2|\(albumID ?? "system")|\(direction.rawValue)|\(version.rawValue)" }
}
struct LibraryReadResult {
    var root: URL
    var urls: [URL] = []
    var origins: [String: LibraryOrigin] = [:]
    var skipped = 0
    var deferred = 0
    var warnings: [String] = []
}

final class PhotoLibraryService {
    private(set) var deliveryFailures = 0
    private let lock = NSLock()
    private var requests: Set<PHAssetResourceDataRequestID> = []
    func cancel() {
        lock.lock(); let values = requests; lock.unlock()
        for id in values { PHAssetResourceManager.default().cancelDataRequest(id) }
    }
    static func authorize(_ completion: @escaping (Result<Void, Error>) -> Void) {
        func finish(_ status: PHAuthorizationStatus) {
            DispatchQueue.main.async {
                completion(status == .authorized || status == .limited ? .success(()) : .failure(Failure("需要照片图库读写权限；请在系统设置中授权，也可继续使用文件夹输出。")))
            }
        }
        let status = PHPhotoLibrary.authorizationStatus(for: .readWrite)
        if status == .notDetermined { PHPhotoLibrary.requestAuthorization(for: .readWrite, handler: finish) }
        else { finish(status) }
    }
    static func albums(writableOnly: Bool = true) -> [PHAssetCollection] {
        let values = PHAssetCollection.fetchAssetCollections(with: .album, subtype: .any, options: nil)
        var result: [PHAssetCollection] = []
        values.enumerateObjects { album, _, _ in if !writableOnly || album.canPerform(.addContent) { result.append(album) } }
        return result.sorted { ($0.localizedTitle ?? "") < ($1.localizedTitle ?? "") }
    }
    static func fetchOptions(_ scope: LibraryScope) -> PHFetchOptions {
        let options = PHFetchOptions()
        // fetchAssets(with:) otherwise defaults to user-library assets only.
        options.includeAssetSourceTypes = [.typeUserLibrary, .typeCloudShared, .typeiTunesSynced]
        if scope.direction == .toAndroid {
            options.predicate = NSPredicate(format: "mediaType == %d AND (mediaSubtypes & %d) != 0",
                PHAssetMediaType.image.rawValue, PHAssetMediaSubtype.photoLive.rawValue)
        } else {
            // A Photos subtype is not proof that the original lacks embedded Android video.
            // Inspect all images; export() parses the selected original and skips non-motion files.
            options.predicate = NSPredicate(format: "mediaType == %d", PHAssetMediaType.image.rawValue)
        }
        options.sortDescriptors = [NSSortDescriptor(key: "creationDate", ascending: false)]
        return options
    }
    static func fetch(_ scope: LibraryScope) -> PHFetchResult<PHAsset> {
        let options = fetchOptions(scope)
        if let id = scope.albumID, let album = PHAssetCollection.fetchAssetCollections(withLocalIdentifiers: [id], options: nil).firstObject {
            return PHAsset.fetchAssets(in: album, options: options)
        }
        // A deleted selected album must not silently expand scope to the whole library.
        if scope.albumID != nil { return PHAsset.fetchAssets(withLocalIdentifiers: [], options: nil) }
        return PHAsset.fetchAssets(with: options)
    }
    static func version(_ asset: PHAsset, edited: Bool) -> String {
        version(asset, edited: edited, resources: PHAssetResource.assetResources(for: asset))
    }
    private static func version(_ asset: PHAsset, edited: Bool, resources: [PHAssetResource]) -> String {
        let resources = resources.map { "\($0.type.rawValue):\($0.originalFilename)" }.sorted().joined(separator: "|")
        return "\(asset.modificationDate?.timeIntervalSince1970 ?? asset.creationDate?.timeIntervalSince1970 ?? 0)|\(edited)|\(resources)"
    }
    static func origin(_ asset: PHAsset, edited: Bool, filename: String) -> LibraryOrigin {
        LibraryOrigin(assetID: asset.localIdentifier, version: version(asset, edited: edited), edited: edited,
            filename: filename, created: asset.creationDate, latitude: asset.location?.coordinate.latitude, longitude: asset.location?.coordinate.longitude)
    }
    private func read(_ resource: PHAssetResource, to url: URL, network: Bool, token: StopToken) throws {
        guard !token.isCancelled else { throw Failure("已取消图库读取") }
        guard FileManager.default.createFile(atPath: url.path, contents: nil) else { throw Failure("无法创建原件缓存") }
        let handle = try FileHandle(forWritingTo: url); defer { try? handle.close() }
        let semaphore = DispatchSemaphore(value: 0), writeLock = NSLock()
        var failure: Error?
        let options = PHAssetResourceRequestOptions(); options.isNetworkAccessAllowed = network
        let request = PHAssetResourceManager.default().requestData(for: resource, options: options, dataReceivedHandler: { data in
            writeLock.lock(); defer { writeLock.unlock() }
            guard failure == nil else { return }
            do { try handle.write(contentsOf: data) } catch { failure = error }
        }, completionHandler: { error in
            writeLock.lock(); if let error = error { failure = error }; writeLock.unlock(); semaphore.signal()
        })
        lock.lock(); requests.insert(request); lock.unlock()
        while semaphore.wait(timeout: .now() + 0.1) == .timedOut {
            if token.isCancelled { PHAssetResourceManager.default().cancelDataRequest(request) }
        }
        lock.lock(); requests.remove(request); lock.unlock()
        if let error = failure { throw error }
        guard !token.isCancelled else { throw Failure("已取消图库读取") }
    }
    // Called on a worker. Only selected candidates are materialized; cloud reads are opt-in.
    func export(_ assets: [PHAsset], scope: LibraryScope, store: DeliveryStore, token: StopToken,
                progress: @escaping (Int, Int, String) -> Void) throws -> LibraryReadResult {
        let fm = FileManager.default
        var result = LibraryReadResult(root: NativeBatch.normalized(fm.temporaryDirectory.appendingPathComponent("motionlive-photos-" + UUID().uuidString)))
        try fm.createDirectory(at: result.root, withIntermediateDirectories: true)
        let excluded = store.generatedAssetIDs
        let inspectedBatchSize = 25
        var pendingInspected: [(id: String, version: String)] = []
        pendingInspected.reserveCapacity(inspectedBatchSize)
        func flushInspected() throws {
            guard !pendingInspected.isEmpty else { return }
            try store.inspectedBatch(pendingInspected, scope: scope.key)
            pendingInspected.removeAll(keepingCapacity: true)
        }
        func recordInspected(_ id: String, version: String) throws {
            pendingInspected.append((id: id, version: version))
            if pendingInspected.count >= inspectedBatchSize {
                try flushInspected()
            }
        }
        defer { try? flushInspected() }
        enum Read {
            case ready(URL, LibraryOrigin), skipped(String?), deferred(String), stopped
        }
        let root = result.root
        func materialize(_ index: Int) -> Read {
            guard !token.isCancelled else { return .stopped }
            let asset = assets[index]
            let resources = PHAssetResource.assetResources(for: asset)
            if excluded.contains(asset.localIdentifier) { return .skipped(nil) }
            let edited = scope.version == .edited
            let version = Self.version(asset, edited: edited, resources: resources)
            let photo = resources.first { $0.type == (edited ? .fullSizePhoto : .photo) }
            let movie = resources.first { $0.type == (edited ? .fullSizePairedVideo : .pairedVideo) }
            let folder = root.appendingPathComponent(String(index))
            do {
                guard let photo = photo, scope.direction != .toAndroid || movie != nil else {
                    throw Failure(edited ? "缺少完整编辑版配对；未混用原片" : "缺少完整原片资源")
                }
                let filename = URL(fileURLWithPath: photo.originalFilename).lastPathComponent
                guard ["jpg", "jpeg", "heic", "heif"].contains(URL(fileURLWithPath: filename).pathExtension.lowercased()) else {
                    return .skipped(version)
                }
                try fm.createDirectory(at: folder, withIntermediateDirectories: true)
                let image = folder.appendingPathComponent(filename)
                try read(photo, to: image, network: scope.networkAllowed, token: token)
                if scope.direction == .toAndroid, let movie = movie {
                    var clip = folder.appendingPathComponent(URL(fileURLWithPath: movie.originalFilename).lastPathComponent)
                    if clip == image { clip = folder.appendingPathComponent("paired.mov") }
                    try read(movie, to: clip, network: scope.networkAllowed, token: token)
                    _ = try AndroidExport.pair(image)
                } else {
                    let row = RustCore.scanFile(image, relative: filename, direction: "to-apple")
                    if !row.isMotion && (row.confirmedStatic || row.detail == PhotoFormat.notMotion) {
                        try? fm.removeItem(at: folder)
                        return .skipped(version)
                    }
                    // Keep valid motion photos and malformed motion candidates in the queue for an actionable scan reason.
                }
                if let date = asset.creationDate { try fm.setAttributes([.modificationDate: date], ofItemAtPath: image.path) }
                return .ready(image, LibraryOrigin(assetID: asset.localIdentifier, version: version, edited: edited,
                    filename: filename, created: asset.creationDate, latitude: asset.location?.coordinate.latitude,
                    longitude: asset.location?.coordinate.longitude))
            } catch {
                try? fm.removeItem(at: folder)
                if token.isCancelled { return .stopped }
                return .deferred("\(photo?.originalFilename ?? "照片")：\(scope.networkAllowed ? "" : "未允许下载 iCloud 原件；")\(error.localizedDescription)")
            }
        }
        // Keep only a small batch in flight. Publish in selection order and
        // serialize ledger writes even when PhotoKit completes out of order.
        let width = 3
        for start in stride(from: 0, to: assets.count, by: width) {
            if token.isCancelled { break }
            let count = min(width, assets.count - start)
            progress(start, assets.count, "读取原件 \(start + 1) / \(assets.count)")
            let resultsLock = NSLock()
            var batch = [Read](repeating: .stopped, count: count)
            DispatchQueue.concurrentPerform(iterations: count) { offset in
                let item = materialize(start + offset)
                resultsLock.lock(); batch[offset] = item; resultsLock.unlock()
            }
            for (offset, item) in batch.enumerated() {
                switch item {
                case let .ready(url, origin):
                    result.urls.append(url); result.origins[url.path] = origin
                case .skipped(let version):
                    result.skipped += 1
                    if let version = version {
                        do { try recordInspected(assets[start + offset].localIdentifier, version: version) }
                        catch { result.warnings.append(error.localizedDescription) }
                    }
                case .deferred(let message):
                    result.deferred += 1; result.warnings.append(message)
                case .stopped: break
                }
            }
            progress(start + count, assets.count, "已识别 \(result.urls.count) 张动态候选 · 静态跳过 \(result.skipped)")
        }
        do { try flushInspected() }
        catch { result.warnings.append(error.localizedDescription) }
        if result.urls.isEmpty { try? fm.removeItem(at: result.root) }
        return result
    }

    static func exifOffsetZone(_ text: String) -> TimeZone? {
        if text.uppercased() == "Z" { return TimeZone(secondsFromGMT: 0) }
        let digits = text.dropFirst().replacingOccurrences(of: ":", with: "")
        guard let sign = text.first, sign == "+" || sign == "-", digits.count == 4,
              let hours = Int(digits.prefix(2)), let minutes = Int(digits.suffix(2)),
              hours <= 14, minutes < 60 else { return nil }
        return TimeZone(secondsFromGMT: (sign == "-" ? -1 : 1) * (hours * 3600 + minutes * 60))
    }
    private static func fileMetadata(_ url: URL) -> (Date?, CLLocation?) {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [String: Any] else { return (nil, nil) }
        var date: Date?
        if let exif = props[kCGImagePropertyExifDictionary as String] as? [String: Any], let text = exif[kCGImagePropertyExifDateTimeOriginal as String] as? String {
            let formatter = DateFormatter(); formatter.locale = Locale(identifier: "en_US_POSIX")
            formatter.dateFormat = "yyyy:MM:dd HH:mm:ss"
            // DateTimeOriginal is wall-clock time; OffsetTimeOriginal (e.g. "+08:00")
            // says where. Without it the importing Mac's zone is the only fallback.
            let offset = (exif[kCGImagePropertyExifOffsetTimeOriginal as String] as? String)?.trimmingCharacters(in: .whitespaces)
            if let offset = offset, let zone = Self.exifOffsetZone(offset) { formatter.timeZone = zone }
            date = formatter.date(from: text.trimmingCharacters(in: .whitespaces))
        }
        var location: CLLocation?
        if let gps = props[kCGImagePropertyGPSDictionary as String] as? [String: Any],
           let lat = (gps[kCGImagePropertyGPSLatitude as String] as? NSNumber)?.doubleValue,
           let lon = (gps[kCGImagePropertyGPSLongitude as String] as? NSNumber)?.doubleValue {
            location = CLLocation(latitude: gps[kCGImagePropertyGPSLatitudeRef as String] as? String == "S" ? -lat : lat,
                longitude: gps[kCGImagePropertyGPSLongitudeRef as String] as? String == "W" ? -lon : lon)
        }
        return (date, location)
    }
    private func change(_ changes: @escaping () -> Void) throws {
        let semaphore = DispatchSemaphore(value: 0); var failure: Error?
        PHPhotoLibrary.shared().performChanges(changes) { success, error in
            if !success { failure = error ?? Failure("照片图库写入失败") }; semaphore.signal()
        }
        semaphore.wait(); if let failure = failure { throw failure }
    }
    private func album(_ settings: ConversionSettings) throws -> PHAssetCollection {
        if let id = settings.albumID {
            guard let value = PHAssetCollection.fetchAssetCollections(withLocalIdentifiers: [id], options: nil).firstObject,
                  value.canPerform(.addContent) else { throw Failure("目标相册已删除或不可写；请选择相册后重试导入") }
            return value
        }
        let options = PHFetchOptions(); options.predicate = NSPredicate(format: "title == %@", settings.albumTitle)
        let matches = PHAssetCollection.fetchAssetCollections(with: .album, subtype: .albumRegular, options: options)
        if let first = matches.firstObject { return first }
        var id: String?
        try change { id = PHAssetCollectionChangeRequest.creationRequestForAssetCollection(withTitle: settings.albumTitle).placeholderForCreatedAssetCollection.localIdentifier }
        guard let id = id, let created = PHAssetCollection.fetchAssetCollections(withLocalIdentifiers: [id], options: nil).firstObject else { throw Failure("相册创建后无法读取") }
        return created
    }
    // Public PhotoKit boundary, adapted from MomentPort cb927369 (upstream GPL-3.0-or-later).
    // Neither burstIdentifier nor representsBurst can be set through public APIs.
    private func importBurst(_ file: DeliveredFile, collection: PHAssetCollection, store: DeliveryStore, token: StopToken) throws {
        guard let burst = file.burst, !burst.members.isEmpty, file.files.count == burst.members.count else { throw Failure("连拍交付成员不完整") }
        try file.verify()
        _ = try RustCore.engine(["mode":"verify","input":file.folder])
        let fetchOptions = PHFetchOptions(); fetchOptions.includeAllBurstAssets = true
        var record = try store.record(file.key)
        if record?.assetIDs == nil {
            guard record == nil || (record?.state == "pending" && record?.assetID == nil) else { throw Failure("连拍上次入库状态待核对，未重复创建") }
            if token.isCancelled { throw Failure("入库已停止") }
            // One PhotoKit change transaction for all members. Persist every
            // placeholder before attaching resources, for safe interrupted retries.
            var ordered = burst.members
            if let index = ordered.firstIndex(where:{ $0.representative }), index != 0 { ordered.insert(ordered.remove(at:index),at:0) }
            let metadata = ordered.map { Self.fileMetadata(URL(fileURLWithPath:$0.source)) }
            var pending = LibraryImportRecord(key:file.key,state:"pending")
            var claimed = false
            var persistenceError: Error?
            do {
                try change {
                    let requests = ordered.map { _ in PHAssetCreationRequest.forAsset() }
                    let ids = requests.compactMap { $0.placeholderForCreatedAsset?.localIdentifier }
                    guard ids.count == ordered.count else { persistenceError = Failure("连拍资产标识不完整"); return }
                    pending.assetIDs = ids; pending.state = "submitting"
                    do { try store.claimImport(pending); claimed = true } catch { persistenceError = error; return }
                    for (index,request) in requests.enumerated() {
                        let url = URL(fileURLWithPath:file.folder).appendingPathComponent(ordered[index].file)
                        let options = PHAssetResourceCreationOptions(); options.shouldMoveFile = false; options.originalFilename = url.lastPathComponent
                        request.creationDate = metadata[index].0; request.location = metadata[index].1
                        request.addResource(with:.photo,fileURL:url,options:options)
                    }
                }
            } catch {
                if claimed {
                    pending.state = "pending"; pending.assetIDs = nil; pending.message = error.localizedDescription
                    try store.save(pending)
                }
                throw persistenceError ?? error
            }
            if let error = persistenceError { throw error }
            pending.state = "created"; try store.save(pending); record = pending
        }
        guard var completed = record, let ids = completed.assetIDs, ids.count == burst.members.count else { throw Failure("连拍入库记录缺少成员，需核对") }
        let fetched = PHAsset.fetchAssets(withLocalIdentifiers:ids,options:fetchOptions)
        var assets: [PHAsset] = []; fetched.enumerateObjects { a,_,_ in assets.append(a) }
        guard assets.count == ids.count, Set(assets.map(\.localIdentifier)) == Set(ids) else { throw Failure("连拍已提交，但部分资产已删除或不可读；未自动重复创建") }
        let filenames = Set(burst.members.map { $0.file.lowercased() })
        var observed: Set<String> = []
        for asset in assets {
            guard let photo = PHAssetResource.assetResources(for:asset).first(where:{ $0.type == .photo }), filenames.contains(photo.originalFilename.lowercased()) else { throw Failure("连拍入库资源文件名不匹配") }
            observed.insert(photo.originalFilename.lowercased())
            if let member = burst.members.first(where:{ $0.file.caseInsensitiveCompare(photo.originalFilename) == .orderedSame }) {
                let expected = Self.fileMetadata(URL(fileURLWithPath:member.source))
                if let date = expected.0, abs((asset.creationDate ?? .distantPast).timeIntervalSince(date)) > 1 { throw Failure("连拍成员拍摄时间不一致") }
                if let location = expected.1 {
                    guard let actual = asset.location, abs(actual.coordinate.latitude-location.coordinate.latitude) < 0.00001,
                        abs(actual.coordinate.longitude-location.coordinate.longitude) < 0.00001 else { throw Failure("连拍成员位置不一致") }
                }
            }
        }
        guard observed == filenames else { throw Failure("连拍入库资源数量不完整") }
        if burst.uuid != nil {
            let identifiers = assets.map(\.burstIdentifier)
            var groupMembers: Set<String> = []
            if let first = identifiers.compactMap({ $0 }).first, !first.isEmpty {
                PHAsset.fetchAssets(withBurstIdentifier:first,options:fetchOptions).enumerateObjects { a,_,_ in groupMembers.insert(a.localIdentifier) }
            }
            let facts = BurstLibraryFacts(expectedIDs:ids,actualIDs:assets.map(\.localIdentifier),identifiers:identifiers,
                representativeCount:assets.filter(\.representsBurst).count,groupMembers:groupMembers)
            guard facts.recognized else {
                completed.state = "created"; completed.message = "文件已入库；图库尚未确认全部成员成组，可重试回查，不重复导入"
                try store.save(completed); throw Failure(completed.message)
            }
            completed.burstIdentifier = identifiers.compactMap { $0 }.first
            let representative = assets.first(where:{ $0.representsBurst })
            completed.representativeAssetID = representative?.localIdentifier
            let actualName = representative.flatMap { PHAssetResource.assetResources(for:$0).first(where:{ $0.type == .photo })?.originalFilename } ?? "未知"
            let chosenName = burst.members.first(where:{ $0.representative })?.file
            completed.message = "图库已确认连拍：\(ids.count) 帧；Photos 代表图：" + actualName + (chosenName == actualName ? "" : "（与所选代表帧不同）")
        } else { completed.message = "已作为独立照片入库，未声明连拍成组" }
        if token.isCancelled { throw Failure("入库已完成；相册关联已停止，可重试") }
        var inAlbum: Set<String> = []
        PHAsset.fetchAssets(in:collection,options:fetchOptions).enumerateObjects { a,_,_ in inAlbum.insert(a.localIdentifier) }
        if !Set(ids).isSubset(of:inAlbum) { try change { PHAssetCollectionChangeRequest(for:collection)?.addAssets(assets as NSArray) } }
        var confirmed: Set<String> = []
        PHAsset.fetchAssets(in:collection,options:fetchOptions).enumerateObjects { a,_,_ in confirmed.insert(a.localIdentifier) }
        guard Set(ids).isSubset(of:confirmed) else { throw Failure("连拍已入库但相册关联未完整确认，可重试") }
        completed.albumID = collection.localIdentifier; completed.state = "completed"; try store.save(completed)
    }

    private func fetchAlbumMemberIDs(_ collection: PHAssetCollection, options: PHFetchOptions? = nil) -> Set<String> {
        var ids: Set<String> = []
        PHAsset.fetchAssets(in: collection, options: options).enumerateObjects { item, _, _ in
            ids.insert(item.localIdentifier)
        }
        return ids
    }

    // Each media pair is one Photos transaction. Album association is batched and retriable separately.
    func importResults(_ task: inout DeliveryTask, store: DeliveryStore, token: StopToken,
                       progress: @escaping (String) -> Void) throws -> String {
        try store.validate()
        guard PHPhotoLibrary.authorizationStatus(for: .readWrite) == .authorized || PHPhotoLibrary.authorizationStatus(for: .readWrite) == .limited else { throw Failure("图库权限已撤销，请重新授权后重试导入") }
        let files = try store.photosItems(task)
        if token.isCancelled || files.isEmpty {
            try store.deliver(&task,action:"photos-report",fields:["imported":[String](),"existing":[String](),"failures":[String:String]()],token:token)
            deliveryFailures = task.originalStaging?.counts["failed"] ?? 0
            return task.importSummary
        }
        let collection = try album(task.settings)
        var albumMemberIDs = fetchAlbumMemberIDs(collection)
        // Prefetch existing import records for this batch in one FFI call,
        // avoiding per-item synchronous round-trips while keeping per-asset
        // crash-safe claim/create checkpoints.
        var prefetchedRecords = try store.records(keys: files.map(\.key))
        defer { try? store.compactImports() }
        struct PendingAlbumEntry {
            let file: DeliveredFile
            let asset: PHAsset
            let record: LibraryImportRecord
            let created: Bool
        }
        let albumBatchSize = 50
        var pendingAlbumBatch: [PendingAlbumEntry] = []
        pendingAlbumBatch.reserveCapacity(albumBatchSize)
        var imported: Set<String> = [], existing: Set<String> = []
        var failures: [String:String] = [:]

        func flushAlbumBatch() {
            guard !pendingAlbumBatch.isEmpty else { return }
            let batch = pendingAlbumBatch
            pendingAlbumBatch.removeAll(keepingCapacity: true)
            var seenAddIDs: Set<String> = []
            var assetsToAdd: [PHAsset] = []
            for entry in batch {
                let id = entry.asset.localIdentifier
                if !albumMemberIDs.contains(id) && seenAddIDs.insert(id).inserted {
                    assetsToAdd.append(entry.asset)
                }
            }
            var addError: Error?
            if !assetsToAdd.isEmpty {
                do {
                    try change { PHAssetCollectionChangeRequest(for: collection)?.addAssets(assetsToAdd as NSArray) }
                    let updated = PHAsset.fetchAssets(in: collection, options: nil)
                    for asset in assetsToAdd where updated.index(of: asset) != NSNotFound {
                        albumMemberIDs.insert(asset.localIdentifier)
                    }
                } catch {
                    addError = error
                }
            }
            var completedRecords: [LibraryImportRecord] = []
            var confirmedEntries: [PendingAlbumEntry] = []
            completedRecords.reserveCapacity(batch.count)
            for entry in batch {
                if albumMemberIDs.contains(entry.asset.localIdentifier) {
                    var completed = entry.record
                    completed.albumID = collection.localIdentifier
                    completed.state = "completed"
                    completed.message = ""
                    completedRecords.append(completed)
                    confirmedEntries.append(entry)
                } else {
                    // Record stays in "created" state on disk so retry associates without recreating.
                    let reason = addError?.localizedDescription ?? "照片已入库但加入相册未确认，可重试关联"
                    failures[entry.file.key] = reason
                }
            }
            if !completedRecords.isEmpty {
                do {
                    try store.saveBatch(completedRecords)
                    for rec in completedRecords { prefetchedRecords[rec.key] = rec }
                    for entry in confirmedEntries {
                        if entry.created { imported.insert(entry.file.key) } else { existing.insert(entry.file.key) }
                    }
                } catch {
                    for entry in confirmedEntries {
                        failures[entry.file.key] = error.localizedDescription
                    }
                }
            }
        }

        for (index, file) in files.enumerated() {
            if token.isCancelled { break }
            progress("导入相册 \(index + 1) / \(files.count)")
            do {
                if file.burst != nil {
                    let existingBurstRecord = try prefetchedRecords[file.key] ?? store.record(file.key)
                    let hadAssets = existingBurstRecord?.assetIDs != nil
                    try importBurst(file,collection:collection,store:store,token:token)
                    if hadAssets { existing.insert(file.key) } else { imported.insert(file.key) }
                    continue
                }
                var record = prefetchedRecords[file.key]
                var asset: PHAsset?
                if let id = record?.assetID { asset = PHAsset.fetchAssets(withLocalIdentifiers: [id], options: nil).firstObject }
                let shouldCreate = try LibraryImportPolicy.shouldCreate(record, assetExists: asset != nil)
                let standalone = try DeliveryStore.photosStandalone(file,candidates:task.settings.exportMode == .withCandidates,
                                                                     create:shouldCreate,token:token)
                if shouldCreate {
                    if token.isCancelled { break }
                    let still = URL(fileURLWithPath:file.files[0])
                    let movie = standalone ? nil : URL(fileURLWithPath:file.files[1])
                    var pending = LibraryImportRecord(key:file.key,state:"pending")
                    var claimed = false
                    var persistenceError: Error?
                    let fallback = Self.fileMetadata(file.unchanged == true ? still : URL(fileURLWithPath:file.source))
                    do {
                        try change {
                            let request = PHAssetCreationRequest.forAsset()
                            let imageOptions = PHAssetResourceCreationOptions(); imageOptions.originalFilename = still.lastPathComponent; imageOptions.shouldMoveFile = false
                            request.creationDate = file.origin?.created ?? fallback.0
                            if let lat = file.origin?.latitude, let lon = file.origin?.longitude { request.location = CLLocation(latitude: lat, longitude: lon) }
                            else { request.location = fallback.1 }
                            // Persist the placeholder before the block can commit. If that fails,
                            // never attach resources: validation fails rather than creating an untracked pair.
                            guard let placeholder = request.placeholderForCreatedAsset?.localIdentifier else {
                                persistenceError = Failure("无法取得入库资产标识，未附加资源"); return
                            }
                            pending.assetID = placeholder
                            pending.state = "submitting"
                            do { try store.claimImport(pending); claimed = true }
                            catch { persistenceError = error; return }
                            request.addResource(with: .photo, fileURL: still, options: imageOptions)
                            if let movie = movie {
                                let movieOptions = PHAssetResourceCreationOptions(); movieOptions.originalFilename = movie.lastPathComponent; movieOptions.shouldMoveFile = false
                                request.addResource(with:.pairedVideo,fileURL:movie,options:movieOptions)
                            }
                        }
                    } catch {
                        if claimed {
                            pending.state = "pending"; pending.assetID = nil; pending.message = error.localizedDescription
                            try store.save(pending)
                            prefetchedRecords[file.key] = pending
                        }
                        throw persistenceError ?? error
                    }
                    if let error = persistenceError { throw error }
                    guard let id = pending.assetID, let created = PHAsset.fetchAssets(withLocalIdentifiers: [id], options: nil).firstObject else {
                        pending.state = "needs-review"; try store.save(pending); prefetchedRecords[file.key] = pending; throw Failure("入库完成但新资产不可读，需核对")
                    }
                    asset = created; pending.state = "created"; try store.save(pending); record = pending; prefetchedRecords[file.key] = pending
                }
                guard let asset = asset, standalone || asset.mediaSubtypes.contains(.photoLive) else { throw Failure("入库结果未识别为 Live Photo") }
                let resources = PHAssetResource.assetResources(for: asset)
                guard let photoResource = resources.first(where: { $0.type == .photo }),
                      photoResource.originalFilename.caseInsensitiveCompare(URL(fileURLWithPath:file.files[0]).lastPathComponent) == .orderedSame else { throw Failure("入库照片资源未通过校验") }
                if !standalone {
                    guard let videoResource = resources.first(where:{ $0.type == .pairedVideo }),
                          videoResource.originalFilename.caseInsensitiveCompare(URL(fileURLWithPath:file.files[1]).lastPathComponent) == .orderedSame else { throw Failure("入库配对视频资源未通过校验") }
                }
                if let expected = file.origin?.created, abs((asset.creationDate ?? .distantPast).timeIntervalSince(expected)) > 1 { throw Failure("入库拍摄时间不一致") }
                if let lat = file.origin?.latitude, let lon = file.origin?.longitude {
                    guard let loc = asset.location, abs(loc.coordinate.latitude - lat) < 0.00001, abs(loc.coordinate.longitude - lon) < 0.00001 else { throw Failure("入库位置不一致") }
                }
                let baseRecord = record ?? LibraryImportRecord(key: file.key, assetID: asset.localIdentifier, state: "created")
                if baseRecord.state == "completed", baseRecord.albumID == collection.localIdentifier, albumMemberIDs.contains(asset.localIdentifier) {
                    existing.insert(file.key)
                    continue
                }
                pendingAlbumBatch.append(PendingAlbumEntry(file:file,asset:asset,record:baseRecord,created:shouldCreate))
                if pendingAlbumBatch.count >= albumBatchSize {
                    flushAlbumBatch()
                }
            } catch {
                failures[file.key] = error.localizedDescription
            }
        }
        flushAlbumBatch()
        try store.deliver(&task,action:"photos-report",fields:["imported":Array(imported),"existing":Array(existing),"failures":failures],token:token)
        deliveryFailures = failures.count + (task.originalStaging?.counts["failed"] ?? 0)
        return task.importSummary
    }
}

final class PhotoLibraryMonitor: NSObject, PHPhotoLibraryChangeObserver {
    private let changesQueue = DispatchQueue(label: "MomentStays.library.changes", qos: .utility)
    private var fetched: PHFetchResult<PHAsset>
    let scope: LibraryScope
    var onChange: ([PHAsset]) -> Void = { _ in }
    init(scope: LibraryScope) {
        self.scope = scope; fetched = PhotoLibraryService.fetch(scope)
        super.init(); PHPhotoLibrary.shared().register(self)
    }
    deinit { PHPhotoLibrary.shared().unregisterChangeObserver(self) }
    func resumePending(from store: DeliveryStore, completion: @escaping (Result<[PHAsset], Error>) -> Void) {
        changesQueue.async {
            let result = Result { () -> [PHAsset] in
                let ids = try store.pendingInspections(scope: self.scope.key)
                guard !ids.isEmpty else { return [] }
                var assets: [PHAsset] = []
                self.fetched.enumerateObjects { asset, _, _ in
                    if ids.contains(asset.localIdentifier) { assets.append(asset) }
                }
                return assets
            }
            DispatchQueue.main.async { completion(result) }
        }
    }
    func photoLibraryDidChange(_ changeInstance: PHChange) {
        changesQueue.async {
            guard let changes = changeInstance.changeDetails(for: self.fetched) else { return }
            let before = self.fetched; self.fetched = changes.fetchResultAfterChanges
            let assets: [PHAsset]
            if changes.hasIncrementalChanges { assets = changes.insertedObjects + changes.changedObjects }
            else {
                var old: [String: String] = [:]; before.enumerateObjects { a, _, _ in old[a.localIdentifier] = PhotoLibraryService.version(a, edited: self.scope.version == .edited) }
                var changed: [PHAsset] = []; self.fetched.enumerateObjects { a, _, _ in if old[a.localIdentifier] != PhotoLibraryService.version(a, edited: self.scope.version == .edited) { changed.append(a) } }
                assets = changed
            }
            DispatchQueue.main.async { self.onChange(assets) }
        }
    }
}
