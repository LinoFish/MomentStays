import Foundation
import AVFoundation
import CryptoKit
import ImageIO
import CoreGraphics

// Live parity of the shared Rust core (core/src/engine/decisions) against Apple
// system APIs on macOS:
//   - input-selection: Foundation path normalization (`NativeBatch.normalized`)
//     and Finder ordering (`String.localizedStandardCompare`) vs Rust
//     `normalized-paths`, `standard-order`, and `standard-compare`.
//   - photo-time: real ImageIO-encoded photo fixtures planned via
//     `PhotoTimeRepair.planSecondStep` with live `CryptoKit.SHA256` verification
//     of every `plan.sourceDigest`.
//   - core-messages: Rust `messages-catalog` vs Swift `CoreMessages.table` vs
//     Apple String Catalog (`CoreMessages.xcstrings`), plus live FFI scan/error
//     code registration and `_message` stripping.
//   - track-info: live `AVURLAsset` / `AVAssetReader` + `track.segments` vs
//     Rust `track-info` on generated MP4 / Live MOV / Motion Photo clips and
//     `real.mp4.b64`.
//
// Pure Rust decision logic (filename-time, action-blocking-reason, queue-state,
// live-selection, conversion-settings, file-export, inspection-cache,
// batch-scheduling, batch-outcome, delivery-key) is covered directly in
// `core/src/engine/decisions/` and `core/tests/integration/`.
@main
struct CoreDecisionParityTests {
    static var mismatches: [String: Int] = [:]
    static var examples: [String] = []
    static func mismatch(_ area: String, _ text: String) {
        mismatches[area, default: 0] += 1
        if mismatches[area]! <= 25 { examples.append(area + ": " + text) }
    }

    // MARK: input-selection (Foundation path normalization & Finder ordering)

    struct SelectionCorpus {
        var root: URL
        var inputs: [URL] = []
        var movies: [URL] = []
        var outputs: [URL] = []
        var names: [String] = []
        var locked: [URL] = []
    }

    static func selectionCorpus(root: URL) throws -> SelectionCorpus {
        let fm = FileManager.default
        let sel = root.appendingPathComponent("sel", isDirectory: true)
        var corpus = SelectionCorpus(root: sel)
        func url(_ rel: String) -> URL { URL(fileURLWithPath: sel.path + "/" + rel) }
        func folder(_ rel: String) throws { try fm.createDirectory(atPath: sel.path + "/" + rel, withIntermediateDirectories: true) }
        func touch(_ rel: String) throws {
            let path = sel.path + "/" + rel
            try fm.createDirectory(atPath: (path as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
            if !fm.createFile(atPath: path, contents: Data("x".utf8)) { throw Failure("cannot create \(rel)") }
        }
        func hide(_ rel: String) throws {
            var values = URLResourceValues(); values.isHidden = true
            var target = url(rel); try target.setResourceValues(values)
        }
        let names = ["IMG_1.jpg", "IMG_2.JPG", "IMG_10.jpeg", "IMG_010.JPEG", "img_3.heic", "IMG_4.HEIC", "IMG_5.heif", "IMG_6.HeIf",
                     "IMG 7.jpg", "IMG-8.jpg", "IMG_9.jpg.png", "IMG_11.png", "IMG_12.mov", "IMG_13.mp4", "notes.txt", "noext", "a.",
                     "..jpg", "...jpg", "a..jpg", "a.jpg.", "a. jpg", "a.jp g", "a.jpg ", "a.tar.jpg", "\u{E9}.jpg", "e\u{301}2.jpg",
                     "照片1.jpg", "照片10.jpg", "照片2.jpg", "ＩＭＧ１.jpg", "ＩＭＧ２.JPG", "📷.jpg", "\u{301}lead.jpg", "x\u{200F}.jpg",
                     "a.jpg\u{200E}", "\u{C4}.jpg", "a\u{308}2.jpg", "Zebra.jpg", "apple.jpg", "_under.jpg", "-dash.jpg", "1.jpg", "01.jpg",
                     "001.jpg", "2.jpg", "10.jpg", "a1b2.jpg", "a1b10.jpg", "A1B3.jpg", "\u{DF}.jpg", "ss.jpg", "\u{130}.jpg", "i.jpg",
                     "\u{1C5}.jpg", "\u{FB01}.jpg", "fi.jpg", "x.jpg.jpg", "x.JPG.heic", "x.jpg~", "~x.jpg", "#x.jpg", "x%20y.jpg", "x:y.jpg"]
        for name in names { try touch("A/" + name) }
        try touch("A/sub/IMG_1.jpg"); try touch("A/sub/deep/x.jpg"); try touch("A/sub/deep/Y.HEIC")
        try touch("A/.hidden/h.jpg"); try touch("A/.h.jpg"); try touch("A/flagged.jpg"); try hide("A/flagged.jpg")
        try touch("A/flaggeddir/f.jpg"); try hide("A/flaggeddir")
        for package in ["P.app", "Q.APP", "P.bundle", "P.photoslibrary", "P.rtfd", "P.lproj", "P.xcodeproj", "P.key", "P.pages",
                        "P.framework", "P.plugin", "P.kext", "P.xcassets", "P.playground", "folder.jpg"] {
            try touch("A/" + package + "/p.jpg")
        }
        try touch("A/bundlebit/b.jpg")
        var info = [UInt8](repeating: 0, count: 32); info[8] = 0x20 // kHasBundle
        _ = setxattr(url("A/bundlebit").path, "com.apple.FinderInfo", info, info.count, 0, 0)
        try touch("A/\u{301}sub/m.jpg"); try touch("A/sub\u{301}/n.jpg")
        try touch("B/b1.jpg"); try touch("B/b2.heic"); try touch("B/sub/b3.jpg")
        try fm.createSymbolicLink(atPath: url("A/link.jpg").path, withDestinationPath: "IMG_1.jpg")
        try fm.createSymbolicLink(atPath: url("A/abslink.jpg").path, withDestinationPath: url("B/b1.jpg").path)
        try fm.createSymbolicLink(atPath: url("A/dirlink").path, withDestinationPath: url("B").path)
        try fm.createSymbolicLink(atPath: url("A/dead.jpg").path, withDestinationPath: "nowhere.jpg")
        try fm.createSymbolicLink(atPath: url("A/loop1.jpg").path, withDestinationPath: "loop2.jpg")
        try fm.createSymbolicLink(atPath: url("A/loop2.jpg").path, withDestinationPath: "loop1.jpg")
        try fm.linkItem(atPath: url("A/IMG_1.jpg").path, toPath: url("A/hard.jpg").path)
        try fm.linkItem(atPath: url("A/IMG_2.JPG").path, toPath: url("B/hardB.jpg").path)
        _ = mkfifo(url("A/pipe.jpg").path, 0o644)
        try touch("NF/\u{E9}.jpg"); try touch("NF/e\u{301}.jpg")            // one file on APFS
        try touch("NF/e\u{301}x.jpg"); try touch("CASE/Case.jpg"); try touch("CASE/case.JPG")
        try touch("U/ok.jpg"); try touch("U/locked/x.jpg"); try touch("U/noread.jpg")
        try touch("D/1/2/3/4/5/6/d.jpg"); try folder("E"); try touch("N/n.txt"); try touch("Ax/ax.jpg")
        try fm.setAttributes([.posixPermissions: 0], ofItemAtPath: url("U/noread.jpg").path)
        try fm.setAttributes([.posixPermissions: 0], ofItemAtPath: url("U/locked").path)
        corpus.locked = [url("U/locked"), url("U/noread.jpg")]

        let p = sel.path
        func dirs(_ path: String) -> [URL] { [URL(fileURLWithPath: path, isDirectory: true), URL(fileURLWithPath: path, isDirectory: false)] }
        var inputs: [URL] = []
        for rel in ["A", "B", "D", "E", "N", "U", "U/locked", "Ax", "A/sub", "A/P.app", "A/folder.jpg", "A/dirlink", "A/.hidden",
                    "A/flaggeddir", "A/\u{301}sub", "A/sub\u{301}", "NF", "CASE", "A/missingdir"] { inputs += dirs(p + "/" + rel) }
        inputs += dirs(p)
        for rel in ["A/IMG_1.jpg", "A/IMG_2.JPG", "A/link.jpg", "A/abslink.jpg", "A/dead.jpg", "A/loop1.jpg", "A/hard.jpg", "A/pipe.jpg",
                    "A/notes.txt", "A/..jpg", "A/a.jpg.", "A/IMG_11.png", "A/P.app/p.jpg", "A/.h.jpg", "A/flagged.jpg", "A/\u{301}lead.jpg",
                    "A/\u{301}sub/m.jpg", "B/b1.jpg", "B/hardB.jpg", "U/noread.jpg", "U/locked/x.jpg", "A/missing.jpg", "A/dirlink/b1.jpg",
                    "A/sub/deep/Y.HEIC", "NF/\u{E9}.jpg", "NF/e\u{301}.jpg", "NF/e\u{301}x.jpg", "NF/\u{E9}x.jpg", "CASE/CASE.JPG",
                    "A/IMG_12.mov"] {
            inputs.append(URL(fileURLWithPath: p + "/" + rel))
        }
        for path in ["/private" + p + "/A/IMG_1.jpg", p + "/A/./IMG_1.jpg", p + "/A/sub/../IMG_1.jpg", p + "//A//IMG_1.jpg",
                     p.replacingOccurrences(of: "/sel", with: "/SEL") + "/a/img_1.JPG", p + "/A/nothere/../IMG_2.JPG"] {
            inputs.append(URL(fileURLWithPath: path))
        }
        inputs += dirs("/private" + p + "/B") + dirs(p + "/A/sub/..") + dirs(p.replacingOccurrences(of: "/sel", with: "/SEL") + "/b")
        corpus.inputs = inputs
        corpus.movies = [root.appendingPathComponent("pair/IMG_0001.mov"), root.appendingPathComponent("pair/other.MOV"),
                         root.appendingPathComponent("duplicate/a.mov"), root.appendingPathComponent("missing-still/a.mov"),
                         root.appendingPathComponent("upper-and-mp4/IMG_0002.mp4"), root.appendingPathComponent("symlink/a.mov"),
                         root.appendingPathComponent("nothere/a.mov")]
        var outputs: [URL] = []
        for rel in ["A", "A/sub", "A/newout", "A/P.app", "B", "B/sub", "Ax", "A/\u{301}sub", "A/sub\u{301}", "A/dirlink", "E", "U/locked"] {
            outputs += dirs(p + "/" + rel)
        }
        outputs += dirs(p) + dirs("/private" + p + "/A") + dirs(p + "/A/../A") + dirs(p.replacingOccurrences(of: "/sel", with: "/SEL") + "/a")
        outputs += dirs("/") + dirs("/nonexistent/out") + dirs(root.path) + dirs(p + "/A/IMG_1.jpg")
        corpus.outputs = outputs
        corpus.names = names + ["IMG_1.jpg", "img_1.jpg", "IMG_01.jpg", "IMG_1.JPG", "IMG1.jpg", "IMG_1 .jpg", "IMG_1-.jpg", "IMG_1_.jpg",
                                "IMG_1(1).jpg", "IMG_1 (2).jpg", "IMG_1 (10).jpg", "Ab", "aB", "ab", "AB", "a b", "a-b", "a_b", "a.b",
                                "résumé", "resume", "Resume", "re\u{301}sume\u{301}", "１０", "10", "９", "9", "٣", "3", "三", "〇",
                                "a\u{0}b", "", " ", "\t", "Ⅻ", "12", "½", "0.5", "x²", "x2", "Ω", "ω", "Ω", "ǆ", "dž", "ﬀ", "ff"]
        return corpus
    }

    static func selectionText(_ text: String, _ corpus: SelectionCorpus) -> String {
        let p = corpus.root.path
        let parent = (p as NSString).deletingLastPathComponent
        return text.replacingOccurrences(of: "/private" + p, with: "<private-sel>").replacingOccurrences(of: p, with: "<sel>")
            .replacingOccurrences(of: "/private" + parent, with: "<private-root>").replacingOccurrences(of: parent, with: "<root>")
            .replacingOccurrences(of: p.replacingOccurrences(of: "/sel", with: "/SEL"), with: "<SEL>")
    }

    static func showURL(_ url: URL, _ corpus: SelectionCorpus) -> String {
        selectionText(url.path, corpus) + (url.hasDirectoryPath ? "/" : "")
    }

    static func inputSelection(root: URL) throws {
        let corpus = try selectionCorpus(root: root)
        defer {
            for url in corpus.locked { try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: url.path) }
        }
        var counts: [String: Int] = [:], kindMismatches: [String: Int] = [:]
        func check(_ kind: String, _ label: String, swift: String, core: String) {
            counts[kind, default: 0] += 1
            if swift != core {
                kindMismatches[kind, default: 0] += 1
                mismatch("input-selection", "\(kind) \(label): swift \(swift) core \(core)")
            }
        }
        // Foundation path normalization vs Rust normalized-paths
        let normalizedCandidates = corpus.inputs + corpus.outputs + corpus.movies +
            ["/private/var", "/private/tmp", "/tmp", "/var/automount/x", "/private/var/automount/x", "/private/etc/hosts", "/etc",
             "/private/nonexistent", "/Users/../private/var", "/", "/.."].flatMap { [URL(fileURLWithPath: $0, isDirectory: true), URL(fileURLWithPath: $0, isDirectory: false)] }
        let normalizedCore = (try? RustCore.engine(["mode":"normalized-paths","inputs":normalizedCandidates.map { CoreInputSelection.json($0) }]))?["paths"] as? [[String:Any]] ?? []
        for (index, url) in normalizedCandidates.enumerated() {
            let swift = NativeBatch.normalized(url)
            let core = index < normalizedCore.count ? normalizedCore[index] : [:]
            let coreText = selectionText(core["path"] as? String ?? "<missing>", corpus) + ((core["dir"] as? Bool ?? false) ? "/" : "")
            check("normalized", showURL(url, corpus), swift: showURL(swift, corpus), core: coreText)
        }
        // Foundation Finder ordering vs Rust standard-order & standard-compare
        let names = corpus.names
        let swiftOrder = names.sorted { $0.localizedStandardCompare($1) == .orderedAscending }
        let coreOrder = (try? RustCore.engine(["mode":"standard-order","names":names]))?["names"] as? [String] ?? []
        check("order", "\(names.count) names", swift: swiftOrder.joined(separator: "|"), core: coreOrder.joined(separator: "|"))
        var pairs: [[String]] = []
        for i in 0..<names.count { for j in 0..<names.count where i != j { pairs.append([names[i], names[j]]) } }
        let coreSigns = (try? RustCore.engine(["mode":"standard-compare","pairs":pairs]))?["order"] as? [Int] ?? []
        for (index, pair) in pairs.enumerated() {
            let swift = pair[0].localizedStandardCompare(pair[1]).rawValue
            check("compare", pair[0].debugDescription + " " + pair[1].debugDescription, swift: String(swift),
                  core: index < coreSigns.count ? String(coreSigns[index]) : "missing")
        }
        let total = counts.values.reduce(0, +)
        print("input-selection: \(total) live Foundation cases \(counts.sorted { $0.key < $1.key }.map { "\($0.key)=\($0.value)" }.joined(separator: " ")), " +
              "mismatches \(kindMismatches.sorted { $0.key < $1.key })")
    }

    // MARK: photo-time (real ImageIO fixtures + CryptoKit SHA-256)

    static func photoFixtures(root: URL) throws -> [URL] {
        let fm = FileManager.default
        let dir = root.appendingPathComponent("photo-time")
        try fm.createDirectory(at: dir.appendingPathComponent("sub"), withIntermediateDirectories: true)
        func image(_ name: String, type: String = "public.jpeg", count: Int = 1, exif: [String: Any]? = nil, tiff: [String: Any]? = nil,
                   iptc: [String: Any]? = nil, xmpDate: String? = nil) throws -> URL {
            let url = dir.appendingPathComponent(name)
            let context = CGContext(data: nil, width: 8, height: 6, bitsPerComponent: 8, bytesPerRow: 32,
                space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
            context.setFillColor(CGColor(red: 0.2, green: 0.6, blue: 0.8, alpha: 1)); context.fill(CGRect(x: 0, y: 0, width: 8, height: 6))
            guard let writer = CGImageDestinationCreateWithURL(url as CFURL, type as CFString, count, nil) else { throw Failure("fixture " + name) }
            var props: [String: Any] = [:]
            if let exif = exif { props[kCGImagePropertyExifDictionary as String] = exif }
            if let tiff = tiff { props[kCGImagePropertyTIFFDictionary as String] = tiff }
            if let iptc = iptc { props[kCGImagePropertyIPTCDictionary as String] = iptc }
            for _ in 0..<count {
                if let xmp = xmpDate {
                    let metadata = CGImageMetadataCreateMutable()
                    _ = CGImageMetadataSetValueMatchingImageProperty(metadata, kCGImagePropertyExifDictionary, kCGImagePropertyExifDateTimeOriginal, xmp as CFString)
                    CGImageDestinationAddImageAndMetadata(writer, context.makeImage()!, metadata, nil)
                } else { CGImageDestinationAddImage(writer, context.makeImage()!, props.isEmpty ? nil : props as CFDictionary) }
            }
            guard CGImageDestinationFinalize(writer) else { throw Failure("encode fixture " + name) }
            return url
        }
        let dto = kCGImagePropertyExifDateTimeOriginal as String, dtd = kCGImagePropertyExifDateTimeDigitized as String
        var files = [
            try image("plain.jpg"), try image("make.jpg", tiff: [kCGImagePropertyTIFFMake as String: "Parity"]),
            try image("dto.jpg", exif: [dto: "2001:01:01 01:01:01"]), try image("dtd.jpg", exif: [dtd: "2001:01:01 01:01:01"]),
            try image("tiffdate.jpg", tiff: [kCGImagePropertyTIFFDateTime as String: "2001:01:01 01:01:01"]),
            try image("blank.jpg", exif: [dto: "   "]), try image("iptc.jpg", iptc: ["DateCreated": "20200101"]),
            try image("xmp.jpg", xmpDate: "2020-01-01T10:00:00+08:00"), try image("plain.png", type: "public.png"),
            try image("plain.tiff", type: "public.tiff"), try image("multi.tiff", type: "public.tiff", count: 2),
            try image("anim.gif", type: "com.compuserve.gif"), try image("é1.jpg"), try image("e\u{301}2.jpg"), try image("Plain2.jpg"),
        ]
        if let heic = try? image("plain.heic", type: "public.heic") { files.append(heic) } else { print("photo-time: HEIC encoder unavailable, no HEIC fixture") }
        let broken = dir.appendingPathComponent("broken.jpg"); try Data("broken".utf8).write(to: broken)
        let empty = dir.appendingPathComponent("empty.jpg"); try Data().write(to: empty)
        let link = dir.appendingPathComponent("link.jpg"); try fm.createSymbolicLink(at: link, withDestinationURL: files[0])
        files += [broken, empty, link, dir.appendingPathComponent("missing.jpg")]
        return files
    }

    static func photoTimeDigest(root: URL) throws {
        let files = try photoFixtures(root: root)
        let shanghai = TimeZone(identifier: "Asia/Shanghai")!, now = Date(timeIntervalSinceReferenceDate: 7.3e8)
        // Natural filename order and fallback sequence with live SHA-256 verification.
        let orderedInputs: [PhotoTimeRepair.Input] = [
            .init(photo: files[0], originalFilename: "10.jpg"),
            .init(photo: files[12], originalFilename: "2.jpg"),
            .init(photo: files[14], originalFilename: "1.jpg"),
            .init(photo: files[8], originalFilename: "IMG_20240229_123456.jpg"),
        ]
        let ordered = PhotoTimeRepair.planSecondStep(inputs: orderedInputs, now: now, zone: shanghai)
        let fallback = ordered.plans.filter { $0.source == .filenameOrder }
        if ordered.plans.count != 4 || fallback.map(\.input.originalFilename) != ["1.jpg", "2.jpg", "10.jpg"]
            || fallback.map(\.date) != [now, now.addingTimeInterval(1), now.addingTimeInterval(2)] {
            mismatch("photo-time", "natural order and fallback sequence mismatch")
        }
        // Plan every generated fixture and verify every planned sourceDigest matches CryptoKit.SHA256.
        let allInputs = files.enumerated().map { PhotoTimeRepair.Input(photo: $0.element, originalFilename: "fixture_\($0.offset).jpg") }
        let planned = PhotoTimeRepair.planSecondStep(inputs: allInputs, now: now, zone: shanghai)
        var verified = 0
        for plan in ordered.plans + planned.plans {
            verified += 1
            if (try? Data(contentsOf: plan.input.photo)).map({ Data(SHA256.hash(data: $0)) }) != plan.sourceDigest {
                mismatch("photo-time", "plan digest is not the photo's SHA-256: \(plan.input.photo.lastPathComponent)")
            }
        }
        print("photo-time: \(verified) live CryptoKit SHA-256 plan digests verified (preserved=\(planned.preserved.count), rejected=\(planned.rejected.count))")
    }

    // MARK: core-messages (Rust catalog == Swift CoreMessages == CoreMessages.xcstrings)

    static func coreMessages(repository: URL, root: URL) throws {
        let area = "core-messages"
        var cases = 0
        func same(_ a: String, _ b: String) -> Bool { Array(a.utf8) == Array(b.utf8) }
        // 1. The catalog: core entries == Swift table == String Catalog.
        let entries = try RustCore.engine(["mode": "messages-catalog"])["entries"] as? [[String: Any]] ?? []
        if entries.count != CoreMessages.table.count { mismatch(area, "catalog has \(entries.count) entries, Swift table \(CoreMessages.table.count)") }
        for e in entries {
            cases += 1
            guard let code = e["code"] as? String, let zh = e["zh"] as? String, let en = e["en"] as? String else { mismatch(area, "bad entry \(e)"); continue }
            guard let row = CoreMessages.table[code] else { mismatch(area, "missing code \(code)"); continue }
            if !same(row.zh, zh) || !same(row.en, en) { mismatch(area, "entry \(code): Swift \(row) core \((en, zh))") }
        }
        let catalogURL = repository.appendingPathComponent("apple/shared/CoreMessages.xcstrings")
        let catalog = try JSONSerialization.jsonObject(with: Data(contentsOf: catalogURL)) as? [String: Any] ?? [:]
        let strings = catalog["strings"] as? [String: [String: Any]] ?? [:]
        if strings.count != CoreMessages.table.count { mismatch(area, "String Catalog has \(strings.count) keys") }
        for (key, value) in strings {
            cases += 1
            let code = String((value["comment"] as? String ?? "").dropFirst("core:".count))
            let zh = ((value["localizations"] as? [String: Any])?["zh-Hans"] as? [String: Any]).flatMap { ($0["stringUnit"] as? [String: Any])?["value"] as? String }
            guard let row = CoreMessages.table[code], let zh = zh, same(row.en, key), same(row.zh, zh) else { mismatch(area, "String Catalog key \(key)"); continue }
        }
        // 2. Spot-check template rendering on a compact generated corpus.
        let corpus = try RustCore.engine(["mode": "messages-corpus", "per_entry": 3, "chains": 200, "seed": 1])["cases"] as? [[String: Any]] ?? []
        for c in corpus {
            cases += 1
            guard let text = c["text"] as? String, let message = c["message"] as? [String: Any] else { mismatch(area, "bad case"); continue }
            let zh = CoreText.render(message, chinese: true)
            if zh.map({ !same($0, text) }) ?? true { mismatch(area, "render mismatch: \(zh ?? "nil") != \(text)") }
            if CoreText.render(message, chinese: false) == nil { mismatch(area, "no English for message") }
        }
        // 3. Real replies: scan rows and errors carry codes, registered and removed by RustCore.
        let bad = root.appendingPathComponent("messages", isDirectory: true)
        try FileManager.default.createDirectory(at: bad, withIntermediateDirectories: true)
        let samples: [(String, [UInt8])] = [("empty.jpg", []), ("text.jpg", Array("not a photo".utf8)), ("soi.jpg", [0xFF, 0xD8, 0xFF]),
            ("truncated.jpg", [0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x40, 0x45]), ("box.heic", [0, 0, 0, 8, 0x66, 0x74, 0x79, 0x70]), ("eoi.jpg", [0xFF, 0xD8, 0xFF, 0xD9])]
        var real = 0
        for (name, bytes) in samples {
            let url = bad.appendingPathComponent(name)
            try Data(bytes).write(to: url)
            for direction in ["to-apple", "to-android", "google-to-honor", "honor-to-google"] {
                let row = RustCore.scanFile(url, relative: name, direction: direction)
                for text in [row.detail, row.cover, row.manufacturer, row.manufacturerDetail, row.hdr] where text.unicodeScalars.contains(where: { (0x4e00...0x9fff).contains($0.value) }) {
                    cases += 1; real += 1
                    guard let message = CoreText.message(for: text) else { mismatch(area, "no code registered for \(text)"); continue }
                    if CoreText.render(message, chinese: true).map({ !same($0, text) }) ?? true { mismatch(area, "real \(text)") }
                }
            }
            do { _ = try RustCore.engine(["mode": "format", "input": url.path]) } catch {
                let text = error.localizedDescription
                if text.unicodeScalars.contains(where: { (0x4e00...0x9fff).contains($0.value) }) {
                    cases += 1; real += 1
                    if let message = CoreText.message(for: text) {
                        if CoreText.render(message, chinese: true).map({ !same($0, text) }) ?? true { mismatch(area, "error \(text)") }
                    } else { mismatch(area, "no code registered for error \(text)") }
                }
            }
        }
        let leaked = try RustCore.engine(["mode": "scan-file", "input": bad.appendingPathComponent("text.jpg").path, "relative": "text.jpg", "direction": "to-apple"])
        if leaked.keys.contains(where: { $0.hasSuffix("_message") }) { mismatch(area, "RustCore.engine left message codes in the reply") }
        print("\(area): \(cases) cases (catalog \(entries.count) + String Catalog \(strings.count), real replies \(real)), mismatches \(mismatches[area, default: 0])")
    }

    // MARK: track-info (AVFoundation live parity)

    static func trackParity(root: URL, repository: URL) throws -> (cases: Int, equal: Int) {
        var movies: [(String, URL)] = []
        for (name, request) in [("plain", [:]), ("variable", ["variable": true]), ("fractional", ["fractional": true]),
                                ("offset-2s", ["start_us": 2_000_000]), ("audio", ["audio": true])] as [(String, [String:Any])] {
            let folder = root.appendingPathComponent("track-" + name)
            var req = request; req["folder"] = folder.path
            let made = try fixture(req)
            let clip = folder.appendingPathComponent("clip.mp4")
            movies.append((name, clip))
            let mov = folder.appendingPathComponent("live.mov")
            do {
                _ = try RustCore.engine(["mode":"movie","input":clip.path,"identifier":"6F2D7C2A-0000-4000-8000-0000000000C0",
                                         "timestamp_us":made["cover_us"] as! Int64,"output":mov.path])
                movies.append((name + "-live-mov", mov))
            } catch { print("  track-info \(name): live mov not made: \(error.localizedDescription)") }
            let still = Array(try Data(contentsOf: folder.appendingPathComponent("still.jpg")))
            if let motion = try? fixtureMotion(still: still, video: Array(Data(contentsOf: clip)), options: AndroidOptions(),
                                               time: Int(made["cover_us"] as! Int64), frame: 12) {
                let photo = try PhotoFormat.parse(motion)
                let embedded = folder.appendingPathComponent("embedded.mp4")
                try Data(photo.video).write(to: embedded)
                movies.append((name + "-motion-photo", embedded))
            }
        }
        let sample = repository.appendingPathComponent("core/tests/fixtures-samples/real.mp4.b64")
        if let text = try? String(contentsOf: sample, encoding: .utf8),
           let data = Data(base64Encoded: text.components(separatedBy: .whitespacesAndNewlines).joined()) {
            let url = root.appendingPathComponent("real.mp4"); try data.write(to: url); movies.append(("real-sample", url))
        }
        var cases = 0, equal = 0
        for (name, url) in movies {
            let asset = AVURLAsset(url: url)
            let tracks = asset.tracks
            let core: [CoreTrackInfo]
            do { core = try coreTrackInfo(url) } catch {
                print("TRACK-INFO \(name): core error \(error.localizedDescription)"); cases += 1; continue
            }
            if tracks.count != core.count {
                print("TRACK-INFO \(name): AVFoundation \(tracks.count) tracks, core \(core.count)")
            }
            for (index, (track, rust)) in zip(tracks, core).enumerated() {
                cases += 1
                let label = "\(name)#\(index) \(track.mediaType.rawValue)/\(rust.handler)"
                guard let swift = try? trackInfo(asset, track) else {
                    print("TRACK-INFO \(label): AVAssetReader cannot read this track"); continue
                }
                let ts = rust.timescale
                func ticks(_ t: CMTime) -> Int64? {
                    guard t.isNumeric else { return nil }
                    let v = CMTimeConvertScale(t, timescale: ts, method: .default)
                    return CMTimeCompare(CMTime(value: v.value, timescale: ts), t) == 0 ? v.value : nil
                }
                let pts = swift.pts.map(ticks), durations = swift.durations.map(ticks)
                let n = swift.pts.count
                func agree<T: Equatable>(_ a: [T], _ b: [T]) -> Int { zip(a, b).filter { $0 == $1 }.count }
                let media = agree(pts, rust.mediaPTS.map { Optional($0) })
                let presentedByReader = agree(pts, rust.presentedPTS)
                let mapped: [Int64?] = swift.pts.map { point in
                    if track.segments.isEmpty { return ticks(point) }
                    let hits = track.segments.filter { !$0.isEmpty && CMTimeRangeContainsTime($0.timeMapping.source, time: point) }
                    guard hits.count == 1 else { return nil }
                    return ticks(CMTimeMapTimeFromRangeToRange(point, fromRange: hits[0].timeMapping.source, toRange: hits[0].timeMapping.target))
                }
                let presentedMapping = agree(mapped, rust.presentedPTS)
                let duration = agree(durations, rust.durations.map { Optional($0) })
                let sizes = agree(swift.sizes, rust.sizes)
                let same = n == rust.mediaPTS.count && media == n && presentedMapping == n && duration == n && sizes == n && swift.hash == rust.hash
                if same { equal += 1 }
                print("\(same ? "track-info" : "TRACK-INFO") \(label): samples swift=\(n) core=\(rust.mediaPTS.count) ts=\(ts) segments=\(track.segments.count) " +
                      "readerPTS==mediaPTS \(media)/\(n) readerPTS==presentedPTS \(presentedByReader)/\(n) segmentMapped==presentedPTS \(presentedMapping)/\(n) " +
                      "durations \(duration)/\(n) sizes \(sizes)/\(n) hash \(swift.hash == rust.hash ? "equal" : "differs")")
                if !same {
                    let shown = min(4, n)
                    print("    first reader PTS \(pts.prefix(shown)) core media \(rust.mediaPTS.prefix(shown)) core presented \(rust.presentedPTS.prefix(shown)) segment-mapped \(mapped.prefix(shown))")
                    var edits: [String] = []
                    for segment in track.segments {
                        let source = segment.timeMapping.source, target = segment.timeMapping.target
                        edits.append(String(format: "%.6f+%.6f->%.6f", seconds(source.start), seconds(source.duration),
                                            seconds(target.start)) + (segment.isEmpty ? " empty" : ""))
                    }
                    print("    first reader durations \(durations.prefix(shown)) core \(rust.durations.prefix(shown)); edits \(edits)")
                }
            }
        }
        print("track-info: \(equal)/\(cases) tracks identical between AVAssetReader+segments and core")
        return (cases, equal)
    }

    // MARK: main

    static func main() {
        setvbuf(stdout, nil, _IOLBF, 0)
        let repository = URL(fileURLWithPath: CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : FileManager.default.currentDirectoryPath)
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("MomentStays-core-parity-" + UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        do {
            try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
            try inputSelection(root: root)
            try photoTimeDigest(root: root)
            try coreMessages(repository: repository, root: root)
            let tracks = try trackParity(root: root, repository: repository)
            for line in examples { print("MISMATCH " + line) }
            let data = try JSONSerialization.data(withJSONObject: ["mismatches": mismatches,
                "track_info": ["tracks": tracks.cases, "identical": tracks.equal]], options: [.sortedKeys])
            print("SUMMARY " + String(decoding: data, as: UTF8.self))
            let failed = mismatches.filter { $0.value > 0 }
            if !failed.isEmpty { fputs("FAIL: core decision parity mismatches \(failed)\n", stderr); exit(1) }
            print("PASS core decision parity (input-selection, photo-time, core-messages, track-info)")
        } catch {
            fputs("FAIL: \(error.localizedDescription)\n", stderr); exit(1)
        }
    }
}

/// Per-track sample facts read from the MP4/MOV sample tables by the shared
/// Rust core (`track-info`, core/src/engine/decisions/track_info.rs).
struct CoreTrackInfo {
    let handler: String
    let timescale: Int32
    let mediaPTS: [Int64]
    let presentedPTS: [Int64?]
    let durations: [Int64]
    let sizes: [Int]
    let hash: String
}

func coreTrackInfo(_ url: URL) throws -> [CoreTrackInfo] {
    let v = try RustCore.engine(["mode":"track-info","input":url.path])
    guard let tracks = v["tracks"] as? [[String:Any]] else { throw Failure("Rust engine: invalid track info") }
    return try tracks.map { t in
        guard let handler = t["handler"] as? String, let timescale = (t["timescale"] as? NSNumber)?.int32Value,
              let media = t["media_pts"] as? [NSNumber], let presented = t["presented_pts"] as? [Any],
              let durations = t["durations"] as? [NSNumber], let sizes = t["sizes"] as? [NSNumber],
              let hash = t["sha256"] as? String else { throw Failure("Rust engine: invalid track info") }
        return CoreTrackInfo(handler:handler,timescale:timescale,mediaPTS:media.map(\.int64Value),
            presentedPTS:presented.map { ($0 as? NSNumber)?.int64Value },durations:durations.map(\.int64Value),
            sizes:sizes.map(\.intValue),hash:hash)
    }
}
