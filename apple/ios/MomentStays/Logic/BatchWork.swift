import SwiftUI
import Photos

/// Owns access to one user-selected folder until the browser and its work are finished.
final class BatchFolderAccess {
    let url: URL
    private let scoped: Bool

    init(url: URL) {
        self.url = url
        scoped = url.startAccessingSecurityScopedResource()
    }
    deinit { if scoped { url.stopAccessingSecurityScopedResource() } }

    /// The photos in the folder and its subfolders, as the core lists them for the Mac
    /// (`input-files`: hidden entries, symbolic links and package contents skipped).
    func files() throws -> [URL] { try CoreInputSelection.files(url) }
}

/// One row remains identifiable even if preparation or conversion fails.
struct BatchInput: Identifiable {
    enum Source {
        case folderFile(URL)
        case scannedPhoto(String, PhotoResourceIdentity)
        case livePhoto(String)
        case originalPhoto(String)
        case livePair(URL, URL)
    }
    let id: UUID
    let name: String
    let source: Source
    init(id: UUID = UUID(), name: String, source: Source) {
        self.id = id; self.name = name; self.source = source
    }
}

struct BatchRowResult: Identifiable {
    enum State {
        case pending
        case converting
        case failed(String)
        case converted(ConversionOutput)
        /// Not converted, as on the Mac: a still photo, or an output that already exists.
        case skipped
        case cancelled
    }
    let id: UUID
    let name: String
    var state: State
}

/// Owns staged inputs and outputs until explicitly discarded, and survives in-flight callbacks.
/// Every chosen item is staged first (platform I/O), the core scans and plans them once
/// (`CoreBatchPlan`), then they convert one at a time, each with one engine call.
@MainActor final class BatchWork: ObservableObject {
    @Published private(set) var rows: [BatchRowResult]
    @Published private(set) var completed = 0
    @Published private(set) var running = false
    private var prepared: [UUID: ([URL], Direction)] = [:]
    private let inputs: [BatchInput]
    private let engine: any ConversionEngine
    private let folder: BatchFolderAccess?
    private var directories: [URL] = []
    private var discardRequested = false
    private var stopRequested = false
    /// Called after each item is staged (tests stop or leave at that point).
    var onStaged: ((UUID) -> Void)?

    init(inputs: [BatchInput], engine: any ConversionEngine, folder: BatchFolderAccess? = nil) {
        self.inputs = inputs; self.engine = engine; self.folder = folder
        rows = inputs.map { BatchRowResult(id: $0.id, name: $0.name, state: .pending) }
    }

    /// Cancellation only prevents later conversion requests from starting.
    func stopAfterCurrent() { stopRequested = true }

    func start(brand: String, selected: Set<UUID>? = nil) async {
        guard !running else { return }
        let chosen = inputs.filter { selected?.contains($0.id) ?? true }
        rows = chosen.map { BatchRowResult(id: $0.id, name: $0.name, state: .pending) }
        running = true; completed = 0
        defer {
            stopRequested = false; running = false
            if discardRequested { discard() }
        }
        // Staging belongs to the current item: a stop while staging lets the first item
        // finish, and no later item is staged or started.
        var failures: [UUID: String] = [:]
        for item in chosen where prepared[item.id] == nil {
            if discardRequested { break }
            do { prepared[item.id] = try await prepare(item) }
            catch { failures[item.id] = error.localizedDescription }
            onStaged?(item.id)
            if stopRequested { break }
        }
        let staged = chosen.compactMap { item in
            prepared[item.id].map { CoreBatchPlan.Staged(id: item.id, files: $0.0, toApple: $0.1 == .androidToLive) }
        }
        let planned: [UUID: CoreBatchPlan.Planned]
        let output: URL
        do {
            output = try PhotoSession.directory(); directories.append(output)
            planned = try CoreBatchPlan.plan(staged, brand: brand, output: output)
        } catch {
            for index in rows.indices { rows[index].state = .failed(error.localizedDescription) }
            completed = chosen.count
            return
        }
        var attempted = 0
        for item in chosen {
            if discardRequested || (stopRequested && attempted > 0) { update(item.id, .cancelled); continue }
            attempted += 1
            if let message = failures[item.id] { update(item.id, .failed(message)); completed += 1; continue }
            guard let entry = prepared[item.id], let plan = planned[item.id] else {
                update(item.id, .cancelled); continue
            }
            let (files, direction) = entry
            switch plan.action {
            case .skip: update(item.id, .skipped); completed += 1; continue
            case .fail(let message): update(item.id, .failed(message)); completed += 1; continue
            case .run: break
            }
            let directory = output.appendingPathComponent(item.id.uuidString, isDirectory: true)
            do { try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true) }
            catch { update(item.id, .failed(error.localizedDescription)); completed += 1; continue }
            let request = ConversionRequest(inputs: files, outputDirectory: directory, direction: plan.direction,
                                            vendor: plan.vendor, scanRows: plan.scanRows)
            update(item.id, .converting)
            let result: Result<ConversionResult, ConversionError> = await withCheckedContinuation { continuation in
                engine.convert(request: request, progress: { _ in }, completion: { continuation.resume(returning: $0) })
            }
            switch result {
            case .failure(let error): update(item.id, .failed(error.localizedDescription))
            case .success(let value):
                switch CoreBatchPlan.outcome(value) {
                case .done(let files):
                    update(item.id, .converted(ConversionOutput(direction: direction, files: files, brand: brand,
                                                                image: UIImage(contentsOfFile: files[0].path))))
                case .skipped: update(item.id, .skipped)
                case .failed(let message): update(item.id, .failed(message))
                }
            }
            completed += 1
        }
    }

    func thumbnailURL(for id: UUID) -> URL? { prepared[id]?.0.first }

    func discardWhenIdle() {
        discardRequested = true
        if !running { discard() }
    }

    /// Call only after conversion has completed and result sharing/saving has finished.
    func discard() {
        guard !running else { return }
        directories.forEach { PhotoSession.remove(containing: $0) }
        directories.removeAll()
    }

    private func update(_ id: UUID, _ state: BatchRowResult.State) {
        if let index = rows.firstIndex(where: { $0.id == id }) { rows[index].state = state }
    }

    /// Stages one item's files in a session folder (platform I/O only).
    private func prepare(_ item: BatchInput) async throws -> ([URL], Direction) {
        switch item.source {
        case .folderFile(let source):
            if let folder {
                guard (try? NativeBatch.relative(source, root: folder.url)) != nil else { throw ConversionFailure.unreadable }
            }
            let scoped = folder == nil && source.startAccessingSecurityScopedResource()
            defer { if scoped { source.stopAccessingSecurityScopedResource() } }
            let directory = try PhotoSession.directory(); directories.append(directory)
            let destination = directory.appendingPathComponent(source.lastPathComponent)
            try await Task.detached(priority: .utility) {
                let values = try source.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
                guard values.isRegularFile == true, values.isSymbolicLink != true else { throw ConversionFailure.unreadable }
                var coordinationError: NSError?
                var copyError: Error?
                NSFileCoordinator().coordinate(readingItemAt: source, options: [], error: &coordinationError) { url in
                    do { try FileManager.default.copyItem(at: url, to: destination) } catch { copyError = error }
                }
                if let error = coordinationError ?? (copyError as NSError?) { throw error }
            }.value
            return ([destination], .androidToLive)
        case .scannedPhoto(let id, let identity):
            let resources = try await PhotosLibrarySource().originalResources(for: id)
            guard resources.indices.contains(identity.resourceIndex) else { throw ConversionFailure.unreadable }
            let resource = resources[identity.resourceIndex]
            guard resource.filename == identity.filename, resource.uniformTypeIdentifier == identity.uniformTypeIdentifier else { throw ConversionFailure.unreadable }
            let directory = try PhotoSession.directory(); directories.append(directory)
            let url = resource.temporaryFileURL(in: directory)
            try await Task.detached(priority: .utility) { try resource.data.write(to: url) }.value
            return ([url], .androidToLive)
        case .originalPhoto(let id):
            guard let asset = PHAsset.fetchAssets(withLocalIdentifiers: [id], options: nil).firstObject else { throw LiveInputError.access }
            let url = try await LivePhotoInput.extractOriginalPhoto(asset: asset)
            directories.append(url)
            return ([url], .androidToLive)
        case .livePair(let photo, let video):
            guard FileManager.default.fileExists(atPath: photo.path), FileManager.default.fileExists(atPath: video.path) else { throw ConversionFailure.unreadable }
            return ([photo, video], .liveToAndroid)
        case .livePhoto(let id):
            guard let asset = PHAsset.fetchAssets(withLocalIdentifiers: [id], options: nil).firstObject else { throw LiveInputError.access }
            guard asset.mediaSubtypes.contains(.photoLive) else { throw LiveInputError.notLive }
            let pair = try await LivePhotoInput.extract(asset: asset)
            directories.append(pair.photo)
            return ([pair.photo, pair.video], .liveToAndroid)
        }
    }
}
