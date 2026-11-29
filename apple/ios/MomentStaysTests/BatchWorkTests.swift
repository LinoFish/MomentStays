import Foundation
import CoreGraphics
import ImageIO
import Testing
@testable import MomentStays

/// Real media for the core's scan: a Google Motion Photo assembled by the core from the
/// repository's sample still and movie, a still photo, and a file that is not a photo.
enum TestMedia {
    static let repo = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().deletingLastPathComponent()
    static func b64(_ path: String) throws -> Data {
        let text = try String(contentsOf: repo.appendingPathComponent(path), encoding: .utf8)
        return try #require(Data(base64Encoded: text.filter { !$0.isWhitespace }))
    }
    /// A 64×48 JPEG written by ImageIO (the system decoder must read the stills).
    static func still() throws -> Data {
        let context = try #require(CGContext(data: nil, width: 64, height: 48, bitsPerComponent: 8, bytesPerRow: 0,
                                             space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue))
        context.setFillColor(red: 0.2, green: 0.5, blue: 0.8, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 64, height: 48))
        let image = try #require(context.makeImage())
        let data = NSMutableData()
        let destination = try #require(CGImageDestinationCreateWithData(data, "public.jpeg" as CFString, 1, nil))
        CGImageDestinationAddImage(destination, image, nil)
        #expect(CGImageDestinationFinalize(destination))
        return data as Data
    }
    static func motion(vendor: String = "google") throws -> Data {
        let reply = try RustCore.engine(["mode": "android-assemble", "still_base64": try still().base64EncodedString(),
                                         "video_base64": try b64("core/tests/fixtures-samples/real.mp4.b64").base64EncodedString(),
                                         "vendor": vendor, "time_us": 0, "frame": 0])
        return try #require((reply["data_base64"] as? String).flatMap { Data(base64Encoded: $0) })
    }
    static let garbage = Data([0xff, 0xd8, 0xff, 0xe0] + Array("not really a jpeg".utf8))
    static func folder() throws -> URL {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        return root
    }
}

/// Writes a Live Photo pair and answers with the outcome the native adapter's core call gives.
private final class RecordingEngine: ConversionEngine {
    var requests: [ConversionRequest] = []
    var onConvert: (() -> Void)?
    func inspect(input: URL, cancellation: InspectionCancellation, completion: @escaping (Result<InspectionResult, ConversionError>) -> Void) {
        Issue.record("Batches do not inspect item by item")
    }
    func convert(request: ConversionRequest, progress: @escaping (ConversionProgress) -> Void, completion: @escaping (Result<ConversionResult, ConversionError>) -> Void) {
        requests.append(request); onConvert?()
        DispatchQueue.main.async {
            do {
                let name = request.inputs[0].deletingPathExtension().lastPathComponent
                let output = request.outputDirectory.appendingPathComponent(request.inputs[0].lastPathComponent + ".livephoto", isDirectory: true)
                try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
                let files = [output.appendingPathComponent(request.inputs[0].lastPathComponent), output.appendingPathComponent(name + ".mov")]
                for file in files { try Data().write(to: file) }
                let outcome: [String: Any] = ["items": [["category": "converted", "detail": "", "result_files": files.map(\.path)]]]
                completion(.success(ConversionResult(items: [ConversionItem(source: request.inputs[0], output: output, status: .converted, detail: "")],
                                                     report: nil, outcome: outcome)))
            } catch { completion(.failure(ConversionError(code: .failed, message: error.localizedDescription))) }
        }
    }
}

struct BatchWorkTests {
    @Test @MainActor func folderIsRecursiveLikeTheMac() throws {
        let root = try TestMedia.folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let nested = root.appendingPathComponent("nested", isDirectory: true)
        try FileManager.default.createDirectory(at: nested, withIntermediateDirectories: true)
        for name in ["bad.jpg", "good.HEIC", "ignore.png", ".hidden.jpg", "nested/nested.jpg"] { try Data().write(to: root.appendingPathComponent(name)) }
        try FileManager.default.createSymbolicLink(at: root.appendingPathComponent("link.jpg"), withDestinationURL: root.appendingPathComponent("bad.jpg"))
        let folder = BatchFolderAccess(url: root)
        let names = try folder.files().map { try NativeBatch.relative($0, root: root) }
        #expect(names == ["bad.jpg", "good.HEIC", "nested/nested.jpg"])
    }

    @Test @MainActor func itemsConvertInTheirOwnOrderAndStillPhotosAreSkipped() async throws {
        let root = try TestMedia.folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let files = ["b.jpg": try TestMedia.motion(), "a.jpg": try TestMedia.motion(vendor: "samsung"),
                     "still.jpg": try TestMedia.still(), "bad.jpg": TestMedia.garbage]
        for (name, data) in files { try data.write(to: root.appendingPathComponent(name)) }
        let order = ["b.jpg", "still.jpg", "bad.jpg", "a.jpg"]
        let engine = RecordingEngine()
        let work = BatchWork(inputs: order.map { BatchInput(name: $0, source: .folderFile(root.appendingPathComponent($0))) }, engine: engine)
        await work.start(brand: "Google")
        #expect(work.rows.map(\.name) == order)
        #expect(engine.requests.map { $0.inputs[0].lastPathComponent } == ["b.jpg", "a.jpg"])
        #expect(engine.requests.allSatisfy { $0.direction == "to-apple" && $0.scanRows?.count == 1 })
        if case .converted(let result) = work.rows[0].state { #expect(result.files.count == 2) } else { Issue.record("Motion photo should convert") }
        if case .skipped = work.rows[1].state {} else { Issue.record("A still photo is skipped, as on the Mac: \(work.rows[1].state)") }
        if case .failed(let message) = work.rows[2].state { #expect(message == CoreBatchPlan.notDetermined) } else { Issue.record("Unknown file should fail") }
        if case .converted = work.rows[3].state {} else { Issue.record("Later valid original should convert") }
        #expect(work.completed == 4)
        work.discard()
    }

    @Test @MainActor func livePairsTakeTheBrandAsTheCoreReadsIt() async throws {
        let root = try TestMedia.folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let photo = root.appendingPathComponent("IMG_1.HEIC"), video = root.appendingPathComponent("IMG_1.MOV")
        try Data().write(to: photo); try Data().write(to: video)
        for (brand, vendor) in [("Samsung", "samsung"), ("vivo", "vivo"), ("nokia", "google")] {
            let engine = RecordingEngine()
            let work = BatchWork(inputs: [BatchInput(name: "IMG_1.HEIC", source: .livePair(photo, video))], engine: engine)
            await work.start(brand: brand)
            #expect(engine.requests.map(\.direction) == ["to-android"])
            #expect(engine.requests.map(\.vendor) == [vendor])
            #expect(engine.requests.first?.inputs == [photo, video])
            #expect(engine.requests.first?.scanRows == nil)
            work.discard()
        }
    }
}

extension BatchWorkTests {
    @Test @MainActor func leavingDuringStagingCleansStagedFiles() async throws {
        let root = try TestMedia.folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let source = root.appendingPathComponent("photo.jpg")
        try TestMedia.motion().write(to: source)
        let engine = RecordingEngine()
        engine.onConvert = { Issue.record("Conversion should not start") }
        let work = BatchWork(inputs: [BatchInput(name: "photo.jpg", source: .folderFile(source))], engine: engine)
        var staged: URL?
        work.onStaged = { id in
            staged = work.thumbnailURL(for: id)
            #expect(staged.map { FileManager.default.fileExists(atPath: $0.path) } == true)
            work.discardWhenIdle()
        }
        await work.start(brand: "Google")
        let file = try #require(staged)
        #expect(!FileManager.default.fileExists(atPath: file.path))
        if case .cancelled = work.rows[0].state {} else { Issue.record("Left batch should not convert") }
    }

    @Test @MainActor func stopDuringStagingCompletesCurrentAndSkipsRest() async throws {
        let root = try TestMedia.folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let urls = ["first.jpg", "second.jpg"].map { root.appendingPathComponent($0) }
        for url in urls { try TestMedia.motion().write(to: url) }
        let engine = RecordingEngine()
        let work = BatchWork(inputs: urls.map { BatchInput(name: $0.lastPathComponent, source: .folderFile($0)) }, engine: engine)
        work.onStaged = { _ in work.stopAfterCurrent() }
        await work.start(brand: "Google")
        #expect(engine.requests.count == 1)
        if case .converted = work.rows[0].state {} else { Issue.record("Current item should finish") }
        if case .cancelled = work.rows[1].state {} else { Issue.record("Later item should be skipped") }
        work.discard()
    }

    @Test @MainActor func stopDuringConversionFinishesThatItemOnly() async throws {
        let root = try TestMedia.folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let urls = ["1.jpg", "2.jpg", "3.jpg"].map { root.appendingPathComponent($0) }
        for url in urls { try TestMedia.motion().write(to: url) }
        let engine = RecordingEngine()
        let work = BatchWork(inputs: urls.map { BatchInput(name: $0.lastPathComponent, source: .folderFile($0)) }, engine: engine)
        engine.onConvert = { if engine.requests.count == 2 { work.stopAfterCurrent() } }
        await work.start(brand: "Google")
        #expect(engine.requests.count == 2)
        if case .converted = work.rows[1].state {} else { Issue.record("Current item should finish") }
        if case .cancelled = work.rows[2].state {} else { Issue.record("Later item should be skipped") }
        work.discard()
    }
}
