import Foundation
import CryptoKit

// iOS batch planning (item 9 step 3): the core (`CoreBatchPlan` → `batch-plan`, one `scan`,
// the `batch-outcome` each conversion call answers) against the Swift it replaced
// (`Legacy`, copied from apple/ios at 7a3fe4e: BatchFolderAccess.files, BatchWork.confirmMotion,
// the vendor rule, NativeConversionAdapter's vendor mapping, BatchWork.output). Everything
// that should not change must be equal: listing order, vendor and direction, which items
// convert, their failure texts, naming and the result files. The intended changes are
// counted apart and asserted on their own: (1) a still photo is skipped, not failed;
// (2) a still HDR photo is an unchanged copy that succeeds (as on the Mac); (3) a still
// burst frame is skipped; (4) folders are listed recursively (core hidden/symlink rules);
// (5) a file that is not a JPEG/HEIC photo by name is skipped (the Mac never lists one).
// macOS only (the iOS logic is Foundation-only); built by check_batch_plan_parity.py.

struct Rng {
    var state: UInt64
    mutating func next() -> UInt64 { state = state &* 6364136223846793005 &+ 1442695040888963407; return state >> 33 }
    mutating func int(_ n: Int) -> Int { Int(next() % UInt64(n)) }
    mutating func pick<T>(_ values: [T]) -> T { values[int(values.count)] }
}

final class Digest {
    var hash = SHA256(), count = 0
    /// Temp folders and session UUIDs are stripped, so the digest is the same on every run.
    static var root = ""
    func add(_ text: String) {
        var text = text.replacingOccurrences(of: "/private" + Digest.root, with: "<T>").replacingOccurrences(of: Digest.root, with: "<T>")
        text = text.replacingOccurrences(of: "[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}", with: "<U>", options: .regularExpression)
        hash.update(data: Data((text + "\n").utf8)); count += 1
    }
    var value: String { hex(hash.finalize()) }
}

// MARK: - The removed Swift (legacy)

enum Legacy {
    enum Vendor: String { case apple, google, samsung, xiaomi, huawei, honor, oppo, vivo }

    /// BatchFolderAccess.files
    static func files(_ url: URL) throws -> [URL] {
        let keys: Set<URLResourceKey> = [.isRegularFileKey, .isSymbolicLinkKey]
        return try FileManager.default.contentsOfDirectory(at: url, includingPropertiesForKeys: Array(keys), options: [.skipsHiddenFiles])
            .filter { item in
                guard let values = try? item.resourceValues(forKeys: keys), values.isRegularFile == true, values.isSymbolicLink != true else { return false }
                return ["jpg", "jpeg", "heic", "heif"].contains(item.pathExtension.lowercased())
            }.sorted { $0.lastPathComponent.localizedStandardCompare($1.lastPathComponent) == .orderedAscending }
    }

    /// BatchWork.start vendor rule + NativeConversionAdapter.convert mapping.
    static func route(toApple: Bool, brand: String) -> (direction: String, vendor: String) {
        let vendor: Vendor = toApple ? .apple : (Vendor(rawValue: brand.lowercased()) ?? .google)
        return vendor != .apple ? ("to-android", vendor.rawValue) : ("to-apple", "google")
    }

    /// BatchWork.confirmMotion over NativeConversionAdapter.inspect: nil = convert.
    static func confirm(_ url: URL) async -> String? {
        let result: Result<InspectionResult, ConversionError> = await withCheckedContinuation { c in
            NativeConversionAdapter().inspect(input: url, cancellation: InspectionCancellation()) { c.resume(returning: $0) }
        }
        switch result {
        case .failure(let error): return error.localizedDescription
        case .success(let value):
            switch value.classification {
            case .motion: return nil
            case .staticImage: return String(localized: "This file isn't a Motion Photo, so it can't be converted.")
            case .unknown: return String(localized: "Could not determine whether this is a Motion Photo. Try the original file.")
            }
        }
    }

    /// NativeConversionAdapter.convert (direction/vendor as mapped) + BatchWork.output.
    static func convert(_ inputs: [URL], output: URL, toApple: Bool, brand: String) -> CoreBatchPlan.Outcome {
        var options = ConversionOptions()
        let route = route(toApple: toApple, brand: brand)
        if route.direction == "to-android" { options.direction = "to-android"; options.android.vendor = route.vendor }
        do {
            let outcome = try NativeBatch.run(sources: inputs, output: output, options: options, token: StopToken()) { _ in }
            guard !outcome.cancelled, let rows = outcome.reportData["files"] as? [[String: Any]] else { throw Failure("Native batch did not return a complete result") }
            let details = rows.map { CoreText.display($0["detail"] as? String ?? $0["error"] as? String ?? "") }
            guard rows.count == 1, let row = rows.first, ["converted", "resumed"].contains(row["status"] as? String ?? ""),
                  let dir = (row["output"] as? String).map({ URL(fileURLWithPath: $0) }) else {
                return .failed(details.first ?? String(localized: "Couldn't convert this photo"))
            }
            let all = (try? FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil)) ?? [dir]
            let photos = all.filter { ["jpg", "jpeg", "heic", "heif"].contains($0.pathExtension.lowercased()) }
            let videos = all.filter { ["mov", "mp4"].contains($0.pathExtension.lowercased()) }
            let files = toApple ? Array(photos.prefix(1)) + Array(videos.prefix(1)) : Array(photos.prefix(1))
            guard files.count == (toApple ? 2 : 1) else { return .failed(String(localized: "Couldn't find converted files.")) }
            return .done(files)
        } catch {
            return .failed(CoreText.display(error.localizedDescription))
        }
    }
}

// MARK: - Harness

@main
struct BatchPlanParity {
    static var mismatches: [String] = []
    static var intended: [String: Int] = [:]
    static var kindsSeen: [String: Int] = [:]
    static func mismatch(_ text: String) { if mismatches.count < 40 { print("MISMATCH " + text) }; mismatches.append(text) }

    static func describe(_ o: CoreBatchPlan.Outcome) -> String {
        switch o {
        case .done(let files): return "done " + files.map(\.lastPathComponent).joined(separator: ",")
        case .skipped: return "skipped"
        case .failed(let message): return "failed " + message
        }
    }

    static func main() async {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("ios-batch-parity-\(UUID().uuidString)", isDirectory: true)
        try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        Digest.root = root.path
        let repo = URL(fileURLWithPath: CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : ".")
        let digest = Digest()
        var cases = 0
        do {
            cases += try listing(root.appendingPathComponent("listing"), digest)
            cases += try routes(root.appendingPathComponent("routes"), digest)
            cases += try await items(root.appendingPathComponent("items"), repo: repo, digest)
        } catch {
            mismatch("harness error: \(error)")
        }
        for (kind, n) in kindsSeen.sorted(by: { $0.key < $1.key }) { print("  core \(kind) ×\(n)") }
        print("ios batch-plan parity: \(cases) cases, \(mismatches.count) mismatches, intended " +
              intended.sorted { $0.key < $1.key }.map { "\($0.key)=\($0.value)" }.joined(separator: " ") + ", digest \(digest.value)")
        exit(mismatches.isEmpty ? 0 : 1)
    }

    // (A) folder listing: top level identical (order too); subfolders added (intended 4).
    static func listing(_ base: URL, _ digest: Digest) throws -> Int {
        var rng = Rng(state: 0x10_5f01de5)
        let stems = ["IMG_", "img_", "PXL_", "Photo ", "照片", "a", "B", "z", "MVIMG_", "DSC", "x-", "y_", "10", "2", "IMG_00", "é", "e"]
        let exts = ["jpg", "JPG", "jpeg", "heic", "HEIC", "heif", "png", "mov", "txt", "Jpg"]
        var count = 0
        for n in 0..<300 {
            let dir = base.appendingPathComponent("f\(n)", isDirectory: true)
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            var expectedNested: Set<String> = []
            var used: Set<String> = []   // APFS is case-insensitive: one spelling per name
            func name() -> String { rng.pick(stems) + String(rng.int(120)) + (rng.int(6) == 0 ? " (\(rng.int(3)))" : "") + "." + rng.pick(exts) }
            func isPhoto(_ n: String) -> Bool { ["jpg", "jpeg", "heic", "heif"].contains((n as NSString).pathExtension.lowercased()) }
            for _ in 0..<(1 + rng.int(10)) {
                let file = (rng.int(8) == 0 ? "." : "") + name()
                guard used.insert(file.lowercased()).inserted else { continue }
                try Data().write(to: dir.appendingPathComponent(file))
            }
            for s in 0..<rng.int(3) {
                let hidden = rng.int(4) == 0
                let sub = (hidden ? ".sub" : "sub") + "\(s)" + (rng.int(5) == 0 ? "/deeper" : "")
                try FileManager.default.createDirectory(at: dir.appendingPathComponent(sub), withIntermediateDirectories: true)
                for _ in 0..<(1 + rng.int(4)) {
                    let file = (rng.int(8) == 0 ? "." : "") + name()
                    guard used.insert((sub + "/" + file).lowercased()).inserted else { continue }
                    try Data().write(to: dir.appendingPathComponent(sub).appendingPathComponent(file))
                    if !hidden && !file.hasPrefix(".") && isPhoto(file) { expectedNested.insert(sub + "/" + file) }
                }
            }
            if rng.int(3) == 0, let target = try FileManager.default.contentsOfDirectory(atPath: dir.path).first {
                try? FileManager.default.createSymbolicLink(at: dir.appendingPathComponent("link\(n).jpg"), withDestinationURL: dir.appendingPathComponent(target))
                try? FileManager.default.createSymbolicLink(at: dir.appendingPathComponent("linkdir"), withDestinationURL: dir.appendingPathComponent("sub0"))
            }
            let legacy = try Legacy.files(dir).map(\.lastPathComponent)
            let core = try CoreInputSelection.files(dir).map { try NativeBatch.relative($0, root: dir) }
            let top = core.filter { !$0.contains("/") }, nested = core.filter { $0.contains("/") }
            if legacy != top { mismatch("listing f\(n): swift \(legacy) core \(top)") }
            if Set(nested) != expectedNested { mismatch("listing f\(n) nested: core \(nested.sorted()) expected \(expectedNested.sorted())") }
            if Set(nested).count != nested.count { mismatch("listing f\(n): duplicate nested entries") }
            if !nested.isEmpty { intended["recursive-listing", default: 0] += nested.count }
            digest.add("listing|f\(n)|" + core.joined(separator: "|"))
            count += 1
        }
        return count
    }

    // (B) direction and vendor: the user's brand, any case, unknown ones, both routes.
    static func routes(_ base: URL, _ digest: Digest) throws -> Int {
        try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        let photo = base.appendingPathComponent("IMG_1.HEIC"), video = base.appendingPathComponent("IMG_1.MOV"), motion = base.appendingPathComponent("m.jpg")
        for url in [photo, video, motion] { try Data().write(to: url) }
        var brands = ["google", "Google", "GOOGLE", "samsung", "Samsung", "xiaomi", "huawei", "honor", "oppo", "vivo", "Vivo", "OPPO",
                      "apple", "Apple", "nokia", "", " google", "google ", "googleToHonor", "honorToGoogle", "小米", "pixel", "HONOR"]
        brands += ["samsung", "xiaomi", "huawei", "honor", "oppo", "vivo"].map { $0.uppercased() }
        var count = 0
        for brand in brands {
            for toApple in [true, false] {
                let id = UUID()
                let staged = CoreBatchPlan.Staged(id: id, files: toApple ? [motion] : [photo, video], toApple: toApple)
                let planned = try CoreBatchPlan.plan([staged], brand: brand, output: base.appendingPathComponent("out"))
                let legacy = Legacy.route(toApple: toApple, brand: brand)
                let core = planned[id].map { ($0.direction, $0.direction == "to-android" ? $0.vendor : "google") }
                if core?.0 != legacy.direction || core?.1 != legacy.vendor {
                    mismatch("route \(toApple ? "apple" : "android") \(brand.debugDescription): swift \(legacy) core \(String(describing: core))")
                }
                digest.add("route|\(toApple)|\(brand)|\(core?.0 ?? "-")|\(core?.1 ?? "-")")
                count += 1
            }
        }
        return count
    }

    // (C) items: staged like iOS (one session folder each), planned in batches (one scan),
    // converted one by one; then their Live Photos back to Android with every brand.
    static func items(_ base: URL, repo: URL, _ digest: Digest) async throws -> Int {
        let media = base.appendingPathComponent("media", isDirectory: true)
        _ = try fixture(["folder": media.path])
        let still = Array(try Data(contentsOf: media.appendingPathComponent("still.jpg")))
        let video = Array(try Data(contentsOf: media.appendingPathComponent("clip.mp4")))
        func b64(_ path: String) -> Data? {
            (try? String(contentsOf: repo.appendingPathComponent(path), encoding: .utf8)).flatMap { Data(base64Encoded: $0.filter { !$0.isWhitespace }) }
        }
        var kinds: [(String, Data, String)] = []   // kind, bytes, extension
        for (i, vendor) in ["google", "samsung", "xiaomi", "huawei", "honor", "oppo", "vivo"].enumerated() {
            let bytes = try fixtureMotion(still: still, video: video, options: AndroidOptions(vendor: vendor), time: 100_000 * (i + 1), frame: i + 2)
            kinds.append(("motion-\(vendor)", Data(bytes), "jpg"))
        }
        kinds.append(("static", Data(still), "jpg"))
        kinds.append(("garbage", Data([0xff, 0xd8, 0xff, 0xe0] + Array("not really a jpeg".utf8)), "jpg"))
        kinds.append(("empty", Data(), "heic"))
        kinds.append(("png", Data(still), "png"))
        if let ultra = b64("core/tests/fixtures-pycli/ultra.jpg.b64") { kinds.append(("ultra", ultra, "jpg")) }
        if let pycli = b64("core/tests/fixtures-pycli/motion.jpg.b64") { kinds.append(("pycli-motion", pycli, "jpg")) }
        kinds.append(("burst", Data(still), "JPG"))
        var rng = Rng(state: 0x17e_b47c4)
        let names = ["IMG_20240101_120000", "PXL_20240229_123456789.MP", "Photo 1", "照片 2", "MVIMG_0001", "a", "Z", "x (1)", "IMG_0007"]
        struct Item { let id: UUID; let kind: String; let file: URL }
        var batch: [Item] = []
        var count = 0
        var livePairs: [(String, URL, URL)] = []
        for round in 0..<6 {
            batch = []
            for k in kinds {
                let dir = base.appendingPathComponent("s\(round)-\(batch.count)", isDirectory: true)
                try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
                let stem = k.0 == "burst" ? "IMG_20230108_205201_BURST00\(1 + rng.int(3))" + (rng.int(2) == 0 ? "_COVER" : "") : rng.pick(names)
                let file = dir.appendingPathComponent(stem + "." + (rng.int(4) == 0 ? k.2.uppercased() : k.2))
                try k.1.write(to: file)
                batch.append(Item(id: UUID(), kind: k.0, file: file))
            }
            let out = base.appendingPathComponent("out\(round)", isDirectory: true)
            let planned = try CoreBatchPlan.plan(batch.map { CoreBatchPlan.Staged(id: $0.id, files: [$0.file], toApple: true) }, brand: "google", output: out)
            for item in batch {
                let label = "\(item.kind) \(item.file.lastPathComponent)"
                let legacyGate = await Legacy.confirm(item.file)
                let legacy: CoreBatchPlan.Outcome = legacyGate.map { .failed($0) }
                    ?? Legacy.convert([item.file], output: base.appendingPathComponent("legacy-\(item.id.uuidString)"), toApple: true, brand: "google")
                guard let plan = planned[item.id] else { mismatch("item \(label): not planned"); continue }
                let core: CoreBatchPlan.Outcome
                switch plan.action {
                case .skip: core = .skipped
                case .fail(let message): core = .failed(message)
                case .run:
                    let dir = out.appendingPathComponent(item.id.uuidString, isDirectory: true)
                    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
                    let request = ConversionRequest(inputs: [item.file], outputDirectory: dir, direction: plan.direction, vendor: plan.vendor, scanRows: plan.scanRows)
                    let result: Result<ConversionResult, ConversionError> = await withCheckedContinuation { c in
                        NativeConversionAdapter().convert(request: request, progress: { _ in }) { c.resume(returning: $0) }
                    }
                    switch result {
                    case .success(let value): core = CoreBatchPlan.outcome(value)
                    case .failure(let error): core = .failed(error.localizedDescription)
                    }
                    if plan.scanRows == nil && ["motion", "static"].contains(where: item.kind.hasPrefix) {
                        mismatch("item \(label): scan row not reused")
                    }
                }
                let staticText = String(localized: "This file isn't a Motion Photo, so it can't be converted.")
                switch (legacy, core) {
                case let (a, b) where describe(a) == describe(b): break
                case (.failed, .skipped) where item.kind == "png": intended["non-photo-skipped", default: 0] += 1
                case (.failed(staticText), .skipped) where item.kind == "burst": intended["burst-frame-skipped", default: 0] += 1
                case (.failed(staticText), .skipped): intended["still-skipped", default: 0] += 1
                case (.failed(staticText), .done(let files)) where files.count == 1: intended["still-hdr-copied", default: 0] += 1
                default: mismatch("item \(label): swift \(describe(legacy)) core \(describe(core))")
                }
                if case .done(let files) = core, files.count == 2, item.kind.hasPrefix("motion") { livePairs.append((item.kind, files[0], files[1])) }
                digest.add("item|\(round)|\(item.kind)|\(item.file.lastPathComponent)|\(describe(core))")
                let shown = describe(core).split(separator: " ").first.map(String.init) ?? ""
                kindsSeen[item.kind + " → " + shown, default: 0] += 1
                count += 1
            }
        }
        // Live Photo pairs back to Android, every brand (and odd spellings).
        let brands = ["google", "Samsung", "xiaomi", "HUAWEI", "honor", "oppo", "vivo", "nokia"]
        for (index, pair) in livePairs.enumerated() {
            let brand = brands[index % brands.count]
            let id = UUID()
            let planned = try CoreBatchPlan.plan([CoreBatchPlan.Staged(id: id, files: [pair.1, pair.2], toApple: false)], brand: brand,
                                                 output: base.appendingPathComponent("android-out"))
            let legacy = Legacy.convert([pair.1, pair.2], output: base.appendingPathComponent("legacy-android-\(id.uuidString)"), toApple: false, brand: brand)
            guard let plan = planned[id], plan.action == .run else { mismatch("pair \(index): not run"); continue }
            let dir = base.appendingPathComponent("android-out").appendingPathComponent(id.uuidString, isDirectory: true)
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            let request = ConversionRequest(inputs: [pair.1, pair.2], outputDirectory: dir, direction: plan.direction, vendor: plan.vendor, scanRows: plan.scanRows)
            let result: Result<ConversionResult, ConversionError> = await withCheckedContinuation { c in
                NativeConversionAdapter().convert(request: request, progress: { _ in }) { c.resume(returning: $0) }
            }
            let core: CoreBatchPlan.Outcome
            switch result {
            case .success(let value): core = CoreBatchPlan.outcome(value)
            case .failure(let error): core = .failed(error.localizedDescription)
            }
            if describe(legacy) != describe(core) { mismatch("pair \(pair.0) \(brand): swift \(describe(legacy)) core \(describe(core))") }
            digest.add("pair|\(pair.0)|\(brand)|\(describe(core))")
            count += 1
        }
        if livePairs.isEmpty { mismatch("no Live Photo pairs were produced") }
        return count
    }
}
