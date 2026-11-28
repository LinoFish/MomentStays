import Foundation
import AVFoundation
import CryptoKit
import ImageIO
import CoreGraphics

// Parity of the Swift decisions with the shared Rust core (core/src/engine/decisions):
// filename capture time, action blocking reason, queue state, Live Photo still
// selection, input selection / output validation, the conversion settings model,
// photo-time planning and per-track sample facts. Every
// corpus is deterministic, and each decision prints a SHA-256 digest of its results.
// A decision whose Swift implementation was removed is checked against the digest the
// removed Swift code produced on the same corpus (recorded by this test in CI before
// the switch).
//   action-blocking-reason, live-selection, filename-time: legacy Swift digests from
//   run 46057504970 (filename-time legacy == core per case in run 46059778452).
//   queue-state: legacy Swift digest from run 46066645615 (legacy == core on all
//   4,324,320 cases there, 0 mismatches).
//   input-selection: legacy Swift digest from run 46148748808 (legacy == core on every
//   case there, 0 mismatches); normalized paths and Finder ordering stay live checks
//   against Foundation.
//   conversion-settings: legacy Swift digest from run 46154463538 (legacy == core on all
//   123,897 cases there, 0 mismatches).
@main
struct CoreDecisionParityTests {
    static let legacySwiftDigests = [
        "action-blocking-reason": "75e5b2de2635069980c680baf3df66ca33acb89355016ac0d460d15af7f9b0c7",
        "live-selection": "4859f98b15ef2ba1784bd0928c4f17d00e7fb5d7257c105b600c658d62dd7eea",
        "filename-time": "f74b464e2a909efa69bf714106935f1697adccfc6535120ee0380b1d98d7e21b",
        "queue-state": "d25639bae39519462904fcc61f63b0860333e96d891587d639518125e35b94aa",
        "input-selection": "36b159bdbfb1beb54a6f676af5c970d3d8d91be73d35e68b5b411891c8cd5685",
        "conversion-settings": "eea559277f112cef5fcca576282b369ed97b76a31521133ba20872a6cc1c0acd",
    ]
    static func golden(_ area: String, _ digest: String) {
        guard let expected = legacySwiftDigests[area] else { return }
        if digest != expected { mismatch(area, "digest \(digest) differs from the removed Swift implementation's \(expected)") }
        else { print("\(area): identical to the removed Swift implementation on the whole corpus") }
    }
    static var mismatches: [String: Int] = [:]
    static var examples: [String] = []
    static func mismatch(_ area: String, _ text: String) {
        mismatches[area, default: 0] += 1
        if mismatches[area]! <= (area == "filename-time" ? 300 : area == "input-selection" ? 1500 : area == "photo-time" ? 400 : 25) { examples.append(area + ": " + text) }
    }

    struct Rng {
        var state: UInt64
        mutating func next() -> UInt64 {
            state = state &* 6364136223846793005 &+ 1442695040888963407
            return state >> 33
        }
        mutating func int(_ n: Int) -> Int { Int(next() % UInt64(n)) }
        mutating func pick<T>(_ values: [T]) -> T { values[int(values.count)] }
    }

    final class Digest {
        var hash = SHA256(), count = 0
        func add(_ text: String) { hash.update(data: Data((text + "\n").utf8)); count += 1 }
        var value: String { hex(hash.finalize()) }
    }

    // MARK: filename-time

    static func filenameCorpus() -> [String] {
        var names = [
            "IMG_20240229_123456.jpg", "20240229123456.heic", "2024-02-29_123456.jpg", "20240229_12-34-56.jpg",
            "2024-02-29 12-34-56.png", "2024_02_29_12_34_56.tif", "2024-02-29T12:34:56+08:00.jpg",
            "2024-02-29T04:34:56Z.jpg", "2024-02-29t04:34:56z.jpg", "20240229_123456.123.jpg",
            "2024-02-29T12:34:56-0530.jpg", "1.jpg", "2024-02-29.jpg", "2023-02-29_12-34-56.jpg",
            "2024-02-30_12-34-56.jpg", "2024-01-01_24-00-00.jpg", "2024-01-01T12:00:00+25:00.jpg",
            "12345678901234567890.jpg", "123456789012.jpg", "202402291234567.jpg", "1700000000_1800000000.jpg",
            "20240229_123456_1700000000.jpg", "20240229_123456_20240301_123456.jpg", "2024-03-10_02-30-00.jpg",
            "2024-11-03_01-30-00.jpg", "2024-04-07_01-45-00.jpg", "2024-10-06_02-15-00.jpg",
            "1709181296.jpg", "1709181296123.jpg", "1709181296123456.jpg", "1709181296123456789.jpg",
            "photo_1709181296.jpg", "1709181296.123.jpg", "PXL_20240229_123456789.jpg",
            "IMG_20240229_123456.", ".20240229_123456", "dir/IMG_20240229_123456.jpg", "IMG_20240229_123456.jpg/",
            "IMG_20240229_123456", "IMG_20240229_123456.tar.gz", "IMG_20240229_123456.j pg", "20240229_123456.1234567891.jpg",
            "20240229_123456.5+08:00.jpg", "2024-02-29T12:34:56+14:00.jpg", "2024-02-29T12:34:56+14:01.jpg",
            "2024-02-29T12:34:56-1400.jpg", "2024-02-29T12:34:56+0860.jpg", "2024-02-29T12:34:56+08.jpg",
            "照片 2024-02-29 12-34-56.jpg", "📷20240229_123456.jpg", "é20240229123456é.jpg", "0000-01-01_00-00-00.jpg",
            "9999-12-31_23-59-59.jpg", "1970-01-01T00:00:00Z.jpg", "20240229T123456Z.jpg", "20240229t1234.56.jpg",
            "", ".", "..", "/", "a.b.c", "IMG_1234.JPG"
        ]
        let prefixes = ["", "IMG_", "PXL_", "Screenshot ", "a1", "x-", "VID_", "9"]
        let years = ["2024", "2023", "0000", "9999", "1970", "2000", "1900"]
        let months = ["02", "13", "00", "12", "03", "11", "10", "04"]
        let days = ["29", "30", "31", "01", "10", "03", "06", "07"]
        let times = ["123456", "12-34-56", "12:34:56", "24-00-00", "23-59-60", "02-30-00", "01-30-00", "1234-56", "12_3456", "023000", "013000"]
        let dateSeps = ["-", "_", "", ":", "."]
        let tSeps = ["T", "t", " ", "_", "-", "", "x"]
        let suffixes = ["", ".123", ".1234567891", "Z", "z", "+08:00", "-0530", "+1400", "+1401", "+2500", ".5+08:00",
                        "1", "_1700000000", "+08", "-00:00", "Z1", ".", ".12x", "_20240301_101010", "000"]
        let exts = [".jpg", ".HEIC", "", ".tar.gz", ".", ".1", ".j pg"]
        var rng = Rng(state: 0x5eed_0001)
        for _ in 0..<40_000 {
            var parts: [String] = [rng.pick(prefixes), rng.pick(years), rng.pick(dateSeps), rng.pick(months)]
            parts += [rng.pick(dateSeps), rng.pick(days), rng.pick(tSeps), rng.pick(times)]
            parts += [rng.pick(suffixes), rng.pick(exts)]
            names.append(parts.joined())
        }
        let alphabet = Array("0123456789012345678901234567890123456789-_:.T tZz+abcé中/📷")
        for _ in 0..<20_000 {
            let length = 1 + rng.int(30)
            names.append(String((0..<length).map { _ in rng.pick(alphabet) }))
        }
        // Unix digit runs of every length near the accepted ones.
        for length in 8...21 { names.append(String(repeating: "1", count: length) + ".jpg") }
        return names
    }

    static func describe(_ value: PhotoTimeRepair.InferredTime?) -> String {
        guard let value = value else { return "nil" }
        return value.source.rawValue + "@" + String(value.date.timeIntervalSinceReferenceDate.bitPattern, radix: 16)
    }

    static func filenameTime() -> String {
        let names = filenameCorpus(), digest = Digest()
        let zones = ["Asia/Shanghai", "America/Los_Angeles", "UTC", "Australia/Lord_Howe"].map { TimeZone(identifier: $0)! }
        var found = 0
        for zone in zones {
            let core = PhotoTimeRepair.inferredTimes(filenames: names, zone: zone)
            if core.count != names.count { mismatch("filename-time", "\(core.count) answers for \(names.count) names") }
            for (index, (name, value)) in zip(names, core).enumerated() {
                let result = describe(value)
                // The single-name entry point answers like the batch one.
                if index % 50 == 0, describe(PhotoTimeRepair.inferredTime(filename: name, zone: zone)) != result {
                    mismatch("filename-time", "\(zone.identifier) \(name.debugDescription): single and batch answers differ")
                }
                if result != "nil" { found += 1 }
                digest.add(zone.identifier + "|" + name + "|" + result)
            }
        }
        print("filename-time: \(digest.count) name×zone cases (\(names.count) names, \(zones.count) zones, \(found) inferred), digest \(digest.value)")
        golden("filename-time", digest.value)
        return digest.value
    }

    // MARK: action-blocking-reason

    static func blockingReason() throws -> String {
        // core/src/engine/decisions/hdr_kind.rs TABLE: every label with its code, and without
        // one (rows built in Swift fall back to the label).
        var labels: [(String, String?)] = []
        for (label, code) in [("HEIC（原样保留）","heic_preserved"),("Ultra HDR","ultra_hdr"),("Ultra HDR · 保留","ultra_hdr_preserved"),
                              ("荣耀私有 HDR","honor_private"),("ISO HDR","iso_hdr"),("旧 Apple HDR","apple_legacy"),("HEIC HDR","heic_hdr"),
                              ("OPPO UHDR（实验）","oppo_uhdr"),("Apple HDR","apple_hdr"),("SDR / 其他","sdr"),("SDR","sdr"),
                              ("原始图像","sdr"),("原始 JPEG","sdr"),("—","none")] {
            labels.append((label, code)); labels.append((label, nil))
        }
        labels += [("某 HDR 变体", "other"), ("某 HDR 变体", nil), ("未知", "other"), ("", nil)]
        let burst = try JSONDecoder().decode(BurstFrame.self, from: Data(#"{"group_id":"g","source_group":"s","index":0,"source_cover":false,"source_sha256":null,"supported":true,"reason":""}"#.utf8))
        var items: [PhotoQueueItem] = [], coverPaths: [String] = []
        var serial = 0
        for (label, code) in labels { for motion in [false, true] { for hasBurst in [false, true] { for confirmed in [false, true] {
            for supported in [nil, false, true] as [Bool?] { for reason in [nil, "自定义原因"] as [String?] {
                for ext in ["jpg", "heic", "HEIF", "png"] { for cover in [false, true] {
                    serial += 1
                    let url = URL(fileURLWithPath: "/tmp/momentstays-parity/item-\(serial).\(ext)")
                    var row = ScanRow(source: url, relative: url.lastPathComponent, isMotion: motion, hdr: label, cover: "0.4 秒",
                                      detail: "parity", confirmedStatic: confirmed)
                    row.burst = hasBurst ? burst : nil
                    row.privateHDRSupported = supported; row.privateHDRReason = reason; row.hdrKind = code
                    items.append(PhotoQueueItem(row))
                    if cover { coverPaths.append(NativeBatch.normalized(url).path) }
                } }
            } }
        } } } }
        var settingsList: [(ConversionSettings, Bool)] = []
        for legacy in [false, true] { for direction in ConversionDirection.allCases { for container in [PhotoContainer.jpeg, .heic] {
            for burstConversion in [nil, false, true] as [Bool?] { for liveConversion in [nil, false, true] as [Bool?] {
                for mode in ExportMode.allCases { for track in [VideoTrack.primary, .secondary] { for available in [false, true] {
                    var s = ConversionSettings()
                    s.legacyHDR = legacy; s.direction = direction; s.container = container
                    s.burstConversion = burstConversion; s.liveConversion = liveConversion
                    s.exportMode = mode; s.track = track
                    s.coverSelections = Dictionary(uniqueKeysWithValues: coverPaths.map { ($0, 1) })
                    settingsList.append((s, available))
                } } }
            } }
        } } }
        var rng = Rng(state: 0x5eed_0002)
        let digest = Digest()
        var blocked = 0, compared = 0
        for (index, entry) in settingsList.enumerated() {
            let (settings, available) = entry
            // Every item under a sweep of settings; a seeded sample under the rest.
            let chosen = index % 97 == 0 ? items : (0..<400).map { _ in items[rng.int(items.count)] }
            let core = WorkspaceModel.coreActionBlockingReasons(chosen, settings: settings, availableLive: available)
            if core.count != chosen.count { mismatch("action-blocking-reason", "settings#\(index): \(core.count) answers for \(chosen.count) items") }
            for (item, coreValue) in zip(chosen, core) {
                compared += 1
                if coreValue != nil { blocked += 1 }
                digest.add("\(index)|\(item.name)|\(coreValue ?? "nil")")
            }
        }
        print("action-blocking-reason: \(compared) item×settings cases (\(items.count) items, \(settingsList.count) settings, \(blocked) blocked), digest \(digest.value)")
        golden("action-blocking-reason", digest.value)
        return digest.value
    }

    // MARK: queue-state

    /// Every scan-row fact the queue state reads (`initialState`, `isConvertible`,
    /// `ScanRow.isStaticHDR`), each under every result state and cover label, plus a
    /// cross of cover choices; all of it under every direction, missing-time policy and
    /// export mode.
    static func queueCorpus() throws -> (entries: [(row: ScanRow, allowsStaticHDR: Bool, resultState: PhotoState?)],
                                         settings: [ConversionSettings]) {
        var labels: [(String, String?)] = []
        for (label, code) in [("HEIC（原样保留）","heic_preserved"),("Ultra HDR","ultra_hdr"),("Ultra HDR · 保留","ultra_hdr_preserved"),
                              ("荣耀私有 HDR","honor_private"),("ISO HDR","iso_hdr"),("旧 Apple HDR","apple_legacy"),("HEIC HDR","heic_hdr"),
                              ("OPPO UHDR（实验）","oppo_uhdr"),("Apple HDR","apple_hdr"),("SDR / 其他","sdr"),("SDR","sdr"),
                              ("原始图像","sdr"),("原始 JPEG","sdr"),("—","none")] {
            labels.append((label, code)); labels.append((label, nil))
        }
        // Codes the table does not know, codes that disagree with the label, near-miss labels.
        labels += [("某 HDR 变体", "other"), ("某 HDR 变体", nil), ("未知", "other"), ("", nil), ("Ultra HDR", "other"),
                   ("Ultra HDR", "bogus"), ("SDR", "ultra_hdr"), ("荣耀私有 HDR", "ULTRA_HDR"), ("ultra hdr", nil), ("Ultra HDR ", nil)]
        let decoder = JSONDecoder()
        func frame(_ supported: Bool) throws -> BurstFrame {
            try decoder.decode(BurstFrame.self, from: Data(#"{"group_id":"g","source_group":"s","index":0,"source_cover":false,"source_sha256":null,"supported":\#(supported),"reason":""}"#.utf8))
        }
        let bursts: [BurstFrame?] = [nil, try frame(true), try frame(false)]
        let results: [PhotoState?] = [nil] + PhotoState.allCases
        var entries: [(row: ScanRow, allowsStaticHDR: Bool, resultState: PhotoState?)] = []
        var manualCovers: [String:ManualCoverChoice] = [:], midpoints: [String:Bool] = [:], coverPaths: [String] = []
        var serial = 0
        func add(_ label: (String, String?), motion: Bool, burst: BurstFrame?, confirmed: Bool, allows: Bool, cover: String,
                 result: PhotoState?, manual: Bool, midpoint: Bool?, selected: Bool) {
            serial += 1
            let url = URL(fileURLWithPath: "/tmp/momentstays-queue-parity/item-\(serial).jpg")
            var row = ScanRow(source: url, relative: url.lastPathComponent, isMotion: motion, hdr: label.0, cover: cover,
                              detail: "parity", confirmedStatic: confirmed)
            row.burst = burst; row.hdrKind = label.1
            entries.append((row, allows, result))
            if manual { manualCovers[url.path] = ManualCoverChoice(source_sha256: "s", source_version: "v", track_index: 0, frame_index: 1) }
            if let midpoint = midpoint { midpoints[url.path] = midpoint }
            if selected { coverPaths.append(NativeBatch.normalized(url).path) }
        }
        // Part 1: every row fact × result state × the cover labels the category tests.
        for label in labels { for motion in [false, true] { for burst in bursts { for confirmed in [false, true] { for allows in [false, true] {
            for cover in ["0.4 秒", "未确定（需选帧）", "未记录"] { for result in results {
                add(label, motion: motion, burst: burst, confirmed: confirmed, allows: allows, cover: cover, result: result,
                    manual: false, midpoint: nil, selected: false)
            } }
        } } } } }
        // Part 2: representative rows × more cover labels × every cover choice.
        let some: [(String, String?)] = [("Ultra HDR","ultra_hdr"),("Ultra HDR",nil),("SDR","sdr"),("—",nil),("Ultra HDR","bogus"),("OPPO UHDR（实验）","oppo_uhdr")]
        for label in some { for motion in [false, true] { for burst in bursts { for confirmed in [false, true] { for allows in [false, true] {
            for cover in ["0.4 秒", "未确定（需选帧）", "未记录", "", "—", "未记录 "] { for result in results {
                for manual in [false, true] { for midpoint in [nil, false, true] as [Bool?] { for selected in [false, true] {
                    add(label, motion: motion, burst: burst, confirmed: confirmed, allows: allows, cover: cover, result: result,
                        manual: manual, midpoint: midpoint, selected: selected)
                } } }
            } }
        } } } } }
        var settingsList: [ConversionSettings] = []
        for direction in ConversionDirection.allCases { for missing in MissingTimePolicy.allCases { for mode in ExportMode.allCases {
            var s = ConversionSettings()
            s.direction = direction; s.missingTime = missing; s.exportMode = mode
            s.manualCovers = manualCovers; s.manualMidpoints = midpoints
            s.coverSelections = Dictionary(uniqueKeysWithValues: coverPaths.map { ($0, 1) })
            settingsList.append(s)
        } } }
        // And without any cover choice recorded.
        var plain = ConversionSettings(); plain.direction = .toApple
        settingsList.append(plain)
        return (entries, settingsList)
    }

    static func queueLine(_ index: Int, _ name: String, _ v: CoreQueueState) -> String {
        "\(index)|\(name)|\(v.isStaticHDR)|\(v.isConvertible)|\(v.initialState.rawValue)|\(v.category.rawValue)"
    }

    static func queueState() throws -> String {
        let (entries, settingsList) = try queueCorpus()
        var items = PhotoQueueItem.make(entries.map { (row: $0.row, allowsStaticHDR: $0.allowsStaticHDR) })
        for index in items.indices { items[index].resultState = entries[index].resultState }
        if items.count != entries.count { mismatch("queue-state", "\(items.count) items for \(entries.count) rows") }
        // The single-row initializer answers like the batch one.
        for index in stride(from: 0, to: items.count, by: 97) {
            let one = PhotoQueueItem(entries[index].row, allowsStaticHDR: entries[index].allowsStaticHDR)
            if (one.initialState, one.isConvertible, one.isStaticHDR) != (items[index].initialState, items[index].isConvertible, items[index].isStaticHDR) {
                mismatch("queue-state", "\(items[index].name): single and batch initializers differ")
            }
        }
        let digest = Digest()
        for (index, settings) in settingsList.enumerated() {
            let categories = PhotoQueueItem.categories(items, settings: settings)
            if categories.count != items.count { mismatch("queue-state", "settings#\(index): \(categories.count) answers for \(items.count) items"); continue }
            for (offset, (item, category)) in zip(items, categories).enumerated() {
                digest.add(queueLine(index, item.name, CoreQueueState(isStaticHDR: item.isStaticHDR, isConvertible: item.isConvertible,
                                                                      initialState: item.initialState, category: category)))
                // The single-item call answers like the batch one.
                if offset % 997 == 0, item.category(settings: settings) != category {
                    mismatch("queue-state", "settings#\(index) \(item.name): single and batch answers differ")
                }
            }
        }
        print("queue-state: \(digest.count) item×settings cases (\(items.count) items, \(settingsList.count) settings), digest \(digest.value)")
        golden("queue-state", digest.value)
        return digest.value
    }

    // MARK: live-selection

    static func liveSelection(root: URL) throws -> String {
        let fm = FileManager.default
        let clipFolder = root.appendingPathComponent("clip")
        let made = try fixture(["folder": clipFolder.path])
        let cover = made["cover_us"] as! Int64
        let still = Array(try Data(contentsOf: clipFolder.appendingPathComponent("still.jpg")))
        func movie(_ id: String, _ url: URL) throws {
            _ = try RustCore.engine(["mode":"movie","input":clipFolder.appendingPathComponent("clip.mp4").path,
                                     "identifier":id,"timestamp_us":cover,"output":url.path])
        }
        func photo(_ id: String?, _ url: URL) throws {
            let bytes: [UInt8]
            if let id = id { bytes = try fixtureStill(still, uuid: id) } else { bytes = still }
            try Data(bytes).write(to: url)
        }
        let x = "6F2D7C2A-0000-4000-8000-00000000000A", y = "6F2D7C2A-0000-4000-8000-00000000000B"
        var cases: [(String, URL)] = []
        func folder(_ name: String) throws -> URL {
            let url = root.appendingPathComponent(name); try fm.createDirectory(at: url, withIntermediateDirectories: true); return url
        }
        var d = try folder("pair")
        try photo(x, d.appendingPathComponent("IMG_0001.jpg")); try movie(x, d.appendingPathComponent("IMG_0001.mov"))
        try photo(nil, d.appendingPathComponent("plain.jpg")); try photo(y, d.appendingPathComponent("other.jpeg"))
        try Data("notes".utf8).write(to: d.appendingPathComponent("notes.txt"))
        try fm.createDirectory(at: d.appendingPathComponent("folder.jpg"), withIntermediateDirectories: true)
        try movie(y, d.appendingPathComponent("other.MOV"))
        cases += [("pair", d.appendingPathComponent("IMG_0001.mov")), ("pair-other", d.appendingPathComponent("other.MOV"))]
        d = try folder("duplicate")
        try photo(x, d.appendingPathComponent("a.jpg")); try photo(x, d.appendingPathComponent("b.JPG")); try movie(x, d.appendingPathComponent("a.mov"))
        cases.append(("duplicate", d.appendingPathComponent("a.mov")))
        d = try folder("missing-still")
        try photo(y, d.appendingPathComponent("a.jpg")); try movie(x, d.appendingPathComponent("a.mov"))
        cases.append(("missing-still", d.appendingPathComponent("a.mov")))
        d = try folder("no-identifier")
        try photo(x, d.appendingPathComponent("a.jpg"))
        try fm.copyItem(at: clipFolder.appendingPathComponent("clip.mp4"), to: d.appendingPathComponent("a.mov"))
        cases.append(("no-identifier", d.appendingPathComponent("a.mov")))
        d = try folder("upper-and-mp4")
        try photo(x, d.appendingPathComponent("IMG_0002.JPEG")); try movie(x, d.appendingPathComponent("IMG_0002.mp4"))
        cases.append(("upper-and-mp4", d.appendingPathComponent("IMG_0002.mp4")))
        d = try folder("truncated-sibling")
        try photo(x, d.appendingPathComponent("a.jpg")); try movie(x, d.appendingPathComponent("a.mov"))
        let full = try fixtureStill(still, uuid: x)
        try Data(full.prefix(full.count * 2 / 3)).write(to: d.appendingPathComponent("cut.jpg"))
        cases.append(("truncated-sibling", d.appendingPathComponent("a.mov")))
        d = try folder("hidden-and-symlink")
        try photo(x, d.appendingPathComponent(".hidden.jpg")); try movie(x, d.appendingPathComponent("a.mov"))
        cases.append(("hidden", d.appendingPathComponent("a.mov")))
        d = try folder("symlink")
        try photo(x, root.appendingPathComponent("outside.jpg"))
        try fm.createSymbolicLink(at: d.appendingPathComponent("link.jpg"), withDestinationURL: root.appendingPathComponent("outside.jpg"))
        try movie(x, d.appendingPathComponent("a.mov"))
        cases.append(("symlink", d.appendingPathComponent("a.mov")))
        let digest = Digest()
        func result(_ work: () throws -> [URL]) -> String {
            do { return "ok:" + (try work()).map { $0.path.replacingOccurrences(of: NativeBatch.normalized(root).path, with: "<root>") }.joined(separator: ",") }
            catch { return "error:" + error.localizedDescription }
        }
        for (name, url) in cases {
            let core = result { try CoreInputSelection.selection([url], android: true).entries }
            print("  live-selection \(name): \(core)")
            digest.add(name + "|" + core)
        }
        print("live-selection: \(digest.count) cases, digest \(digest.value)")
        golden("live-selection", digest.value)
        return digest.value
    }

    // MARK: input-selection

    /// The file system the input selection reads, under the parity root (a
    /// temporary folder reached through the /var → /private/var firmlink):
    /// nested folders; every photo extension spelling and its near misses;
    /// hidden entries (dot names and the hidden flag, files and folders);
    /// packages (by extension, upper-case extension, Finder bundle bit) and a
    /// folder named like a photo; symlinks to a file, a folder, nowhere, and a
    /// loop; hard links; a FIFO; an unreadable folder and an unreadable photo;
    /// names that differ only in case or Unicode normalization (one file on
    /// APFS); names starting with a combining mark; CJK, fullwidth, emoji,
    /// bidi-mark and ligature names; empty and photo-less folders.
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

    static func selectionOutcome(_ corpus: SelectionCorpus, _ work: () throws -> (base: URL, entries: [URL])) -> String {
        do {
            let r = try work()
            return "ok base=" + showURL(r.base, corpus) + " entries=" + r.entries.map { showURL($0, corpus) }.joined(separator: ",")
        } catch { return "error:" + selectionText(error.localizedDescription, corpus) }
    }

    static func inputSelection(root: URL) throws -> String {
        let corpus = try selectionCorpus(root: root)
        defer {
            for url in corpus.locked { try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: url.path) }
        }
        let digest = Digest()
        var counts: [String: Int] = [:], kindMismatches: [String: Int] = [:]
        func record(_ kind: String, _ label: String, _ core: String) {
            counts[kind, default: 0] += 1
            digest.add(kind + "|" + label + "|" + core)
        }
        func check(_ kind: String, _ label: String, legacy: String, core: String) {
            record(kind, label, core)
            if legacy != core {
                kindMismatches[kind, default: 0] += 1
                mismatch("input-selection", "\(kind) \(label): swift \(legacy) core \(core)")
            }
        }
        let inputs = corpus.inputs
        func label(_ urls: [URL]) -> String { urls.map { showURL($0, corpus) }.joined(separator: " + ") }
        // normalized (the core's own copy of NativeBatch.normalized, which the decisions use)
        let normalizedCandidates = inputs + corpus.outputs + corpus.movies +
            ["/private/var", "/private/tmp", "/tmp", "/var/automount/x", "/private/var/automount/x", "/private/etc/hosts", "/etc",
             "/private/nonexistent", "/Users/../private/var", "/", "/.."].flatMap { [URL(fileURLWithPath: $0, isDirectory: true), URL(fileURLWithPath: $0, isDirectory: false)] }
        let normalizedCore = (try? RustCore.engine(["mode":"normalized-paths","inputs":normalizedCandidates.map { CoreInputSelection.json($0) }]))?["paths"] as? [[String:Any]] ?? []
        for (index, url) in normalizedCandidates.enumerated() {
            let legacy = NativeBatch.normalized(url)
            let core = index < normalizedCore.count ? normalizedCore[index] : [:]
            let coreText = selectionText(core["path"] as? String ?? "<missing>", corpus) + ((core["dir"] as? Bool ?? false) ? "/" : "")
            check("normalized", label([url]), legacy: showURL(legacy, corpus), core: coreText)
        }
        // Finder ordering
        let names = corpus.names
        let legacyOrder = names.sorted { $0.localizedStandardCompare($1) == .orderedAscending }
        let coreOrder = (try? RustCore.engine(["mode":"standard-order","names":names]))?["names"] as? [String] ?? []
        check("order", "\(names.count) names", legacy: legacyOrder.joined(separator: "|"), core: coreOrder.joined(separator: "|"))
        // The comparator itself, pair by pair in the same argument order. (On
        // canonically equivalent names, NFC vs NFD, Finder ordering is not
        // antisymmetric; such names are one file on APFS, so a listing never holds both.)
        var pairs: [[String]] = []
        for i in 0..<names.count { for j in 0..<names.count where i != j { pairs.append([names[i], names[j]]) } }
        let coreSigns = (try? RustCore.engine(["mode":"standard-compare","pairs":pairs]))?["order"] as? [Int] ?? []
        for (index, pair) in pairs.enumerated() {
            let legacy = pair[0].localizedStandardCompare(pair[1]).rawValue
            check("compare", pair[0].debugDescription + " " + pair[1].debugDescription, legacy: String(legacy),
                  core: index < coreSigns.count ? String(coreSigns[index]) : "missing")
        }
        // files
        for url in inputs {
            func run(_ work: () throws -> [URL]) -> String {
                do { return "ok " + (try work()).map { showURL($0, corpus) }.joined(separator: ",") }
                catch { return "error:" + selectionText(error.localizedDescription, corpus) }
            }
            record("files", label([url]), run { try CoreInputSelection.files(url) })
        }
        // selection: every input, every ordered pair, and random triples
        var sets: [[URL]] = [[]] + inputs.map { [$0] }
        for a in inputs { for b in inputs { sets.append([a, b]) } }
        var rng = Rng(state: 0x5e1e_c710)
        for _ in 0..<1500 { sets.append([rng.pick(inputs), rng.pick(inputs), rng.pick(inputs)]) }
        for set in sets {
            record("selection", label(set), selectionOutcome(corpus) { try CoreInputSelection.selection(set) })
        }
        // Android export selection: movies stand for their stills
        let androidPool = corpus.movies + [root.appendingPathComponent("pair"), root.appendingPathComponent("pair/IMG_0001.jpg"),
                                           root.appendingPathComponent("pair/notes.txt")] + Array(inputs.prefix(12)) + Array(inputs.suffix(8))
        var androidSets: [[URL]] = [[]] + androidPool.map { [$0] }
        for a in androidPool { for b in androidPool { androidSets.append([a, b]) } }
        for _ in 0..<300 { androidSets.append([rng.pick(androidPool), rng.pick(androidPool), rng.pick(androidPool)]) }
        for set in androidSets {
            record("android-selection", label(set), selectionOutcome(corpus) { try CoreInputSelection.selection(set, android: true) })
        }
        // output validation: every input and 300 random pairs, against every output
        var sourceSets: [[URL]] = [[]] + inputs.map { [$0] }
        for _ in 0..<300 { sourceSets.append([rng.pick(inputs), rng.pick(inputs)]) }
        for sources in sourceSets { for output in corpus.outputs {
            func run(_ work: () throws -> Void) -> String {
                do { try work(); return "ok" } catch { return "error:" + selectionText(error.localizedDescription, corpus) }
            }
            record("validate-output", label(sources) + " -> " + showURL(output, corpus),
                   run { try CoreInputSelection.validateOutput(sources: sources, output: output) })
        } }
        let total = counts.values.reduce(0, +)
        print("input-selection: \(total) cases \(counts.sorted { $0.key < $1.key }.map { "\($0.key)=\($0.value)" }.joined(separator: " ")), " +
              "digest \(digest.value), live-check mismatches \(kindMismatches.sorted { $0.key < $1.key })")
        let value = digest.value
        golden("input-selection", value)
        return value
    }

    // MARK: track-info (reported; parity decides whether the preview may switch)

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
                guard let swift = try? CoreDecisionParityTests.readerInfo(asset, track) else {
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
                // Swift MotionPreview maps reader timestamps through track.segments.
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

    static func readerInfo(_ asset: AVAsset, _ track: AVAssetTrack) throws -> TrackInfo { try trackInfo(asset, track) }

    // MARK: conversion-settings

    /// One settings value as the app sees it: normalized fields, engine options (their JSON as sent to the
    /// engine and stored in manifests, plus the fields that stay in Swift), the private HDR experiment,
    /// the offered destinations, the action title and the current target preset.
    static func settingsLine(normalized n: ConversionSettings, options o: ConversionOptions,
                             hdr: (Bool, Bool), destinations: [OutputDestination], action: String, preset: MigrationTargetPreset) -> String {
        // JSONSerialization raises (it does not throw) on NaN and infinity, so check first.
        func text(_ value: Any?) -> String {
            guard let value = value else { return "nil" }
            guard JSONSerialization.isValidJSONObject(value), let data = try? JSONSerialization.data(withJSONObject: value, options: [.sortedKeys]) else { return "unserializable" }
            return String(decoding: data, as: UTF8.self)
        }
        let json = text(o.json), photoTime = text(o.photoTime), android = text(o.android.json)
        return ["n:\(n.destination.rawValue),\(n.track.rawValue),\(n.albumTitle.debugDescription),\(n.container.rawValue),\(n.imageQuality),\(n.gainQuality)",
                "o:\(o.direction),\(o.legacyHDR),\(o.missingTime),\(o.timeDomain),\(o.videoTrack),\(o.outputMode),\(o.repairAuxiliaryDuration),\(o.exportDataFiles),\(o.exifFileTimes),\(o.candidateDelivery)",
                "android:\(android)", "photo_time:\(photoTime)",
                "maps:\(o.coverSelections.sorted { $0.key < $1.key }.map { "\($0.key)=\($0.value)" }),\(o.manualCovers.keys.sorted()),\(o.burstChoices.keys.sorted())",
                "json:\(json)", "hdr:\(hdr.0),\(hdr.1)", "dest:\(destinations.map(\.rawValue))", "action:\(action)", "preset:\(preset.rawValue)"].joined(separator: "|")
    }

    static func settingsCorpus() -> [ConversionSettings] {
        var rng = Rng(state: 0xc0_5e77_1265)
        let qualities: [Double] = [0.95, 0, -0.0, -1, 0.01, 0.009, 0.0100000001, 1, 1.0000001, 2, 0.5, 0.123456789, 0.1, 0.3,
                                   1e-300, 5e-324, 1e300, .nan, .infinity, -.infinity, 0.9500000000000001, 0.7777777777777777]
        let albums = ["MomentStays", "", " ", "\n\t", "\u{3000}", "\u{200B}", "\u{85}", "\u{A0}", "\u{FEFF}", "相册", " a ", "\u{2028}",
                      "\u{1680}", "\u{180E}", "\u{2029}\u{202F}\u{205F}", "\u{B}\u{C}\r", "\u{1C}", "e\u{301}", " \u{301}", "📷", "\u{0}"]
        let zones: [String?] = [nil, "UTC", "Asia/Shanghai", "America/New_York", ""]
        let references: [Double?] = [nil, 0, 1.7e9, 1700000000.123, -1, 1e15]
        let bools: [Bool?] = [nil, false, true]
        let deliveries: [CandidateDelivery?] = [nil, .staticPhotos, .livePhotos]
        let covers: [[String:Int]?] = [nil, [:], ["/a/IMG_1.jpg": 2, "/b/c.jpg": 0]]
        let manual = ManualCoverChoice(source_sha256: "ab", source_version: "v1", track_index: 0, frame_index: 3)
        let manuals: [[String:ManualCoverChoice]?] = [nil, [:], ["/a/IMG_1.jpg": manual]]
        let bursts: [[String:BurstChoice]?] = [nil, [:], ["g1": BurstChoice(signature: "s", representative: "r", independent: true)]]
        func randomize(_ s: inout ConversionSettings) {
            s.albumTitle = rng.pick(albums); s.imageQuality = rng.int(3) == 0 ? Double(rng.int(1_000_001)) / 1_000_000 : rng.pick(qualities)
            s.gainQuality = rng.int(3) == 0 ? Double(rng.int(2_000_001)) / 1_000_000 - 0.5 : rng.pick(qualities)
            s.preserveJPEG = rng.int(2) == 0; s.exportDataFiles = rng.int(2) == 0; s.repairAuxiliaryDuration = rng.int(2) == 0
            s.missingTime = rng.pick(MissingTimePolicy.allCases); s.timeDomain = rng.pick(CoverTimeDomain.allCases)
            s.exifFileTimes = rng.pick(bools); s.photoTimeRepair = rng.pick(bools); s.photoTimeSynthetic = rng.pick(bools)
            s.photoTimeZone = rng.pick(zones); s.photoTimeReference = rng.pick(references)
            s.manualCovers = rng.pick(manuals); s.burstChoices = rng.pick(bursts)
            s.outputConfirmed = rng.pick(bools); s.liveConversion = rng.pick(bools); s.burstConversion = rng.pick(bools)
            s.timeOptionsEnabled = rng.pick(bools); s.libraryVersion = rng.pick(LibraryVersion.allCases)
        }
        var list: [ConversionSettings] = [ConversionSettings()]
        // Every combination of the choices the rules branch on; the other fields at random.
        for direction in ConversionDirection.allCases { for destination in OutputDestination.allCases { for mode in ExportMode.allCases {
        for vendor in AndroidVendor.allCases { for container in PhotoContainer.allCases { for track in VideoTrack.allCases {
        for cover in covers { for hdr in [false, true] { for delivery in deliveries {
            var s = ConversionSettings()
            s.direction = direction; s.destination = destination; s.exportMode = mode; s.vendor = vendor; s.container = container
            s.track = track; s.coverSelections = cover; s.legacyHDR = hdr; s.candidateDelivery = delivery
            randomize(&s)
            list.append(s)
        } } } } } } } } }
        // Fully random values.
        for _ in 0..<60_000 {
            var s = ConversionSettings()
            s.direction = rng.pick(ConversionDirection.allCases); s.destination = rng.pick(OutputDestination.allCases)
            s.exportMode = rng.pick(ExportMode.allCases); s.vendor = rng.pick(AndroidVendor.allCases)
            s.container = rng.pick(PhotoContainer.allCases); s.track = rng.pick(VideoTrack.allCases)
            s.coverSelections = rng.pick(covers); s.legacyHDR = rng.int(2) == 0; s.candidateDelivery = rng.pick(deliveries)
            randomize(&s)
            list.append(s)
        }
        // Normalizing twice changes nothing more: feed normalized values back in.
        for index in stride(from: 1, to: list.count, by: 7) { var s = list[index]; s.normalize(); list.append(s) }
        return list
    }

    static func describe(_ s: ConversionSettings) -> String {
        "\(s.direction.rawValue) \(s.destination.rawValue) \(s.exportMode.rawValue) \(s.vendor.rawValue) \(s.container.rawValue) \(s.track.rawValue) " +
        "cover=\(s.coverSelections.map { "\($0.count)" } ?? "nil") hdr=\(s.legacyHDR) delivery=\(s.candidateDelivery?.rawValue ?? "nil") " +
        "album=\(s.albumTitle.debugDescription) q=\(s.imageQuality),\(s.gainQuality) jpeg=\(s.preserveJPEG) data=\(s.exportDataFiles) " +
        "repair=\(s.repairAuxiliaryDuration) missing=\(s.missingTime.rawValue) domain=\(s.timeDomain.rawValue) exif=\(String(describing: s.exifFileTimes)) " +
        "pt=\(String(describing: s.photoTimeRepair)),\(String(describing: s.photoTimeSynthetic)),\(String(describing: s.photoTimeZone)),\(String(describing: s.photoTimeReference)) " +
        "manual=\(s.manualCovers.map { "\($0.count)" } ?? "nil") burst=\(s.burstChoices.map { "\($0.count)" } ?? "nil")"
    }

    static func conversionSettings() -> String {
        // A settings value without its own photo-time zone takes the device's; pin it so the
        // digest does not depend on the machine (CI runners are UTC).
        setenv("TZ", "UTC", 1); NSTimeZone.resetSystemTimeZone()
        let digest = Digest()
        var cases = 0
        func record(_ label: String, _ value: String) { cases += 1; digest.add(label + "|" + value) }
        // Defaults of a new value.
        let d = ConversionSettings()
        record("defaults", "direction=\(d.direction.rawValue) destination=\(d.destination.rawValue) album=\(d.albumTitle) vendor=\(d.vendor.rawValue) container=\(d.container.rawValue) image=\(d.imageQuality) gain=\(d.gainQuality) preserve=\(d.preserveJPEG) hdr=\(d.legacyHDR) data=\(d.exportDataFiles) track=\(d.track.rawValue) mode=\(d.exportMode.rawValue) missing=\(d.missingTime.rawValue) domain=\(d.timeDomain.rawValue) repair=\(d.repairAuxiliaryDuration)")
        // Fixed facts of each choice.
        for v in ConversionDirection.allCases { record("direction " + v.rawValue, "\(v.exportsAndroid)") }
        for v in AndroidVendor.allCases { record("vendor " + v.rawValue, "\(v.supportsHEIC)") }
        for v in OutputDestination.allCases { record("destination " + v.rawValue, "\(v.usesCache),\(v.importsPhotos),\(v.shares)") }
        for v in MigrationTargetPreset.allCases { record("preset " + v.rawValue, "\(v.direction.rawValue),\(v.vendor.rawValue)") }
        let corpus = settingsCorpus()
        for s in corpus {
            var cn = s; cn.normalize()
            record(describe(s), settingsLine(normalized: cn, options: s.options, hdr: (s.privateHDRExperimentAvailable, s.privateHDRExperimentEnabled),
                destinations: s.destinations, action: s.actionTitle, preset: MigrationTargetPreset.current(s)))
        }
        print("conversion-settings: \(cases) cases (\(corpus.count) settings values), digest \(digest.value)")
        golden("conversion-settings", digest.value)
        return digest.value
    }

    // MARK: photo-time

    static let photoTimeZones: [TimeZone] = ["Asia/Shanghai", "America/Los_Angeles", "UTC", "Australia/Lord_Howe", "Europe/London",
        "Europe/Dublin", "America/Sao_Paulo", "Pacific/Apia", "Asia/Kolkata", "America/St_Johns", "Pacific/Chatham", "Asia/Kathmandu",
        "America/Havana", "Antarctica/Troll", "Pacific/Kiritimati", "America/New_York", "GMT"].map { TimeZone(identifier: $0)! }
        + [TimeZone(secondsFromGMT: 5 * 3600 + 1800)!, TimeZone(secondsFromGMT: -36000)!]

    static func wallName(_ local: Date) -> String {
        PhotoTimeRepair.formatter(zone: TimeZone(secondsFromGMT: 0)!, format: "yyyy-MM-dd_HH-mm-ss").string(from: local) + ".jpg"
    }

    /// Wall-clock names around every DST transition 1850-2060 (both sides' clocks, 15-minute
    /// steps, so gaps and overlaps), plus a calendar grid from year 1 to 9999 (Julian dates,
    /// the 1582 cutover, LMT years, far-future rules, year ends).
    static func zoneGrid(_ zone: TimeZone) -> [String] {
        var names: [String] = []
        var at = Date(timeIntervalSince1970: -3_786_825_600) // 1850
        let end = Date(timeIntervalSince1970: 2_871_763_200) // 2061
        var count = 0
        while let next = zone.nextDaylightSavingTimeTransition(after: at), next < end, count < 400 {
            count += 1
            let before = zone.secondsFromGMT(for: next.addingTimeInterval(-1)), after = zone.secondsFromGMT(for: next)
            for k in -8...8 {
                let instant = next.addingTimeInterval(Double(k * 900))
                names.append(wallName(instant.addingTimeInterval(Double(before))))
                if after != before { names.append(wallName(instant.addingTimeInterval(Double(after)))) }
            }
            at = next
        }
        for year in [1, 4, 100, 1000, 1200, 1500, 1582, 1583, 1700, 1752, 1800, 1850, 1883, 1900, 1901, 1918, 1940, 1970, 1999,
                     2000, 2011, 2024, 2037, 2038, 2050, 2100, 2500, 9999] {
            let y = String(format: "%04d", year)
            for month in 1...12 {
                for day in [1, 15, 29] { for time in ["00-00-00", "12-00-00", "23-59-59", "02-30-00"] {
                    names.append("\(y)-\(String(format: "%02d", month))-\(String(format: "%02d", day))_\(time).jpg")
                } }
            }
            names.append("\(y)-12-31_23-59-59.jpg"); names.append("\(y)-01-01_00-00-00.jpg")
        }
        for day in 1...20 { names.append("1582-10-\(String(format: "%02d", day))_12-00-00.jpg") }
        return names
    }

    static func photoTimeDescribe(_ value: PhotoTimeRepair.InferredTime?) -> String { describe(value) }
    static func photoTimeDescribe(_ value: LegacyPhotoTimeRules.InferredTime?) -> String {
        guard let value = value else { return "nil" }
        return value.source.rawValue + "@" + String(value.date.timeIntervalSinceReferenceDate.bitPattern, radix: 16)
    }
    static func bits(_ date: Date) -> String { String(date.timeIntervalSinceReferenceDate.bitPattern, radix: 16) }

    static func photoTimeZoneCorpus(_ digest: Digest, legacy: Bool) -> Int {
        let names = filenameCorpus()
        var cases = 0
        for zone in photoTimeZones {
            let list = names + zoneGrid(zone)
            let core = PhotoTimeRepair.inferredTimes(filenames: list, zone: zone)
            let old = legacy ? LegacyPhotoTimeRules.inferredTimes(filenames: list, zone: zone) : []
            for (index, name) in list.enumerated() {
                let result = photoTimeDescribe(core[index])
                if legacy {
                    let expected = photoTimeDescribe(old[index])
                    if expected != result { mismatch("photo-time", "zone \(zone.identifier) \(name.debugDescription): legacy \(expected) core \(result)") }
                    digest.add("A|" + zone.identifier + "|" + name + "|" + expected)
                } else { digest.add("A|" + zone.identifier + "|" + name + "|" + result) }
                cases += 1
            }
        }
        return cases
    }

    struct PhotoFixtures { let root: URL; let files: [URL] }
    static func photoFixtures(root: URL) throws -> PhotoFixtures {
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
            try image("blank.jpg", exif: [dto: "   "]), try image("tab.jpg", exif: [dto: "\t\n"]),
            try image("garbage.jpg", exif: [dto: "not a date"]), try image("iptc.jpg", iptc: ["DateCreated": "20200101"]),
            try image("xmp.jpg", xmpDate: "2020-01-01T10:00:00+08:00"), try image("plain.png", type: "public.png"),
            try image("dto.png", type: "public.png", exif: [dto: "2001:01:01 01:01:01"]), try image("plain.tiff", type: "public.tiff"),
            try image("multi.tiff", type: "public.tiff", count: 2), try image("anim.gif", type: "com.compuserve.gif"),
            try image("é1.jpg"), try image("e\u{301}2.jpg"), try image("Plain2.jpg"),
        ]
        if let heic = try? image("plain.heic", type: "public.heic") { files.append(heic) } else { print("photo-time: HEIC encoder unavailable, no HEIC fixture") }
        let broken = dir.appendingPathComponent("broken.jpg"); try Data("broken".utf8).write(to: broken)
        let empty = dir.appendingPathComponent("empty.jpg"); try Data().write(to: empty)
        let folder = dir.appendingPathComponent("folder.jpg"); try fm.createDirectory(at: folder, withIntermediateDirectories: true)
        let link = dir.appendingPathComponent("link.jpg"); try fm.createSymbolicLink(at: link, withDestinationURL: files[0])
        files += [broken, empty, folder, link, dir.appendingPathComponent("missing.jpg"),
                  URL(fileURLWithPath: dir.path + "/./plain.jpg"), URL(fileURLWithPath: dir.path + "/sub/../plain.jpg"),
                  URL(fileURLWithPath: dir.path + "/sub/../dto.jpg")]
        return PhotoFixtures(root: root, files: files)
    }

    static let photoTimeNames: [String] = {
        var names = ["1.jpg", "2.jpg", "10.jpg", "IMG_2.jpg", "img_2.JPG", "IMG_10.jpg", "a.jpg", "A.jpg", "é.jpg", "e\u{301}.jpg", "", "x",
            "IMG_20240229_123456.jpg", "2024-03-10_02-30-00.jpg", "2024-11-03_01-30-00.jpg", "1709181296123.jpg",
            "2024-02-29T12:34:56+08:00.jpg", "9999-12-31_23-59-59.jpg", "0001-01-01_00-00-00.jpg", "1582-10-10_12-00-00.jpg",
            "1582-10-04_12-00-00.jpg", "20240229_123456.123.jpg", "photo 1.jpg", "photo 01.jpg", "photo1.jpg", "ａ.jpg", "ß.jpg",
            "SS.jpg", "İ.jpg", "照片10.jpg", "照片9.jpg", "2024-04-07_02-30-00.jpg", "dir/7.jpg", "007.jpg", "7.jpg", "-1.jpg"]
        var rng = CoreDecisionParityTests.Rng(state: 0x5eed_0004)
        let corpus = CoreDecisionParityTests.filenameCorpus()
        for _ in 0..<40 { names.append(rng.pick(corpus)) }
        return names
    }()
    static let photoTimeEnd = 252_423_993_600.0 // 10000-01-01T00:00:00Z as timeIntervalSinceReferenceDate
    static let photoTimeNows: [Double] = {
        let end = CoreDecisionParityTests.photoTimeEnd
        return [0, 1, 7.3e8, 7.3e8 + 0.25, 7.5e8 + 0.1, -1e9, end - 2, end - 28800 - 2,
        end + 28800 - 2, end - 50400 - 1, end + 36000 - 3, end - 19800 - 1, 1e12, -6.4e10,
        .infinity, -.infinity, .nan]
    }()

    static func showInput(_ input: PhotoTimeRepair.Input, _ root: URL) -> String {
        input.photo.path.replacingOccurrences(of: root.path, with: "<root>") + "|" + input.originalFilename
    }
    static func planText(_ r: PhotoTimeRepair.PlanningResult, _ root: URL) -> (text: String, digests: [String]) {
        let lines = r.plans.map { "P " + showInput($0.input, root) + "@" + bits($0.date) + " " + $0.source.rawValue + " " + $0.zone.identifier }
            + r.preserved.map { "K " + showInput($0, root) }
            + r.rejected.map { "R " + showInput($0.input, root) + " " + $0.reason.replacingOccurrences(of: root.path, with: "<root>") }
        return (lines.joined(separator: ";"), r.plans.map { $0.sourceDigest.base64EncodedString() })
    }
    static func planText(_ r: LegacyPhotoTimeRules.PlanningResult, _ root: URL) -> (text: String, digests: [String]) {
        let lines = r.plans.map { "P " + showInput($0.input, root) + "@" + bits($0.date) + " " + $0.source.rawValue + " " + $0.zone.identifier }
            + r.preserved.map { "K " + showInput($0, root) }
            + r.rejected.map { "R " + showInput($0.input, root) + " " + $0.reason.replacingOccurrences(of: root.path, with: "<root>") }
        return (lines.joined(separator: ";"), r.plans.map { $0.sourceDigest.base64EncodedString() })
    }

    static func photoTimePlanning(_ digest: Digest, root: URL, legacy: Bool) throws -> Int {
        let fixtures = try photoFixtures(root: root)
        let zones = ["Asia/Shanghai", "America/Los_Angeles", "UTC", "Australia/Lord_Howe", "Pacific/Kiritimati", "Pacific/Apia",
                     "Europe/Dublin"].map { TimeZone(identifier: $0)! } + [TimeZone(secondsFromGMT: 19800)!]
        var rng = Rng(state: 0x5eed_0005)
        var cases = 0
        for index in 0..<12_000 {
            let zone = rng.pick(zones), now = Date(timeIntervalSinceReferenceDate: rng.pick(photoTimeNows))
            var inputs: [PhotoTimeRepair.Input] = []
            for _ in 0..<rng.int(9) {
                if !inputs.isEmpty && rng.int(8) == 0 { inputs.append(rng.pick(inputs)); continue }
                inputs.append(.init(photo: rng.pick(fixtures.files), originalFilename: rng.pick(photoTimeNames)))
            }
            let core = planText(PhotoTimeRepair.planSecondStep(inputs: inputs, now: now, zone: zone), root)
            var line = core.text
            if legacy {
                let old = planText(LegacyPhotoTimeRules.planSecondStep(inputs: inputs, now: now, zone: zone), root)
                if old.text != core.text || old.digests != core.digests {
                    mismatch("photo-time", "plan #\(index) \(zone.identifier) now=\(now.timeIntervalSinceReferenceDate)\n  legacy \(old.text)\n  core   \(core.text)")
                }
                line = old.text
            }
            digest.add("B|\(index)|\(zone.identifier)|\(now.timeIntervalSinceReferenceDate)|" + line)
            cases += 1
        }
        // Known answers of the decision itself (the same in legacy and core).
        let names = ["10.jpg", "2.jpg", "1.jpg", "IMG_20240229_123456.jpg"]
        let inputs = names.enumerated().map { PhotoTimeRepair.Input(photo: fixtures.files[[0, 15, 17, 10][$0.offset]], originalFilename: $0.element) }
        let shanghai = TimeZone(identifier: "Asia/Shanghai")!, now = Date(timeIntervalSinceReferenceDate: 7.3e8)
        let r = PhotoTimeRepair.planSecondStep(inputs: inputs, now: now, zone: shanghai)
        let order = r.plans.filter { $0.source == .filenameOrder }
        if r.plans.count != 4 || order.map(\.input.originalFilename) != ["1.jpg", "2.jpg", "10.jpg"]
            || order.map(\.date) != [now, now.addingTimeInterval(1), now.addingTimeInterval(2)] {
            mismatch("photo-time", "known answer: natural order and fallback sequence \(planText(r, root).text)")
        }
        for plan in r.plans where (try? Data(contentsOf: plan.input.photo)).map({ Data(SHA256.hash(data: $0)) }) != plan.sourceDigest {
            mismatch("photo-time", "plan digest is not the photo's SHA-256: " + showInput(plan.input, root))
        }
        return cases
    }

    static func photoTimeFallbacks(_ digest: Digest, legacy: Bool) throws -> Int {
        let paths = ["/v/a.jpg", "/v/./a.jpg", "/v/b/../a.jpg", "/v/B.jpg", "/v/é.jpg", "/v/e\u{301}.jpg", "/v/c.jpg", "/v/d.heic", "/w/a.jpg", "/v/z"]
        let zones = ["Asia/Shanghai", "America/Los_Angeles", "UTC", "Australia/Lord_Howe"].map { TimeZone(identifier: $0)! }
        var rng = Rng(state: 0x5eed_0006)
        var cases = 0
        func show(_ d: [String: Date]) -> String { d.keys.sorted().map { $0 + "=" + bits(d[$0]!) }.joined(separator: ",") }
        for index in 0..<20_000 {
            let zone = rng.pick(zones), base = Date(timeIntervalSinceReferenceDate: rng.pick(photoTimeNows.filter { $0.isFinite }))
            var files: [URL] = [], names: [String: String] = [:], missing: [String: Bool] = [:]
            for _ in 0..<rng.int(11) {
                let url = URL(fileURLWithPath: rng.pick(paths)); files.append(url)
                let key = url.standardizedFileURL.path
                if names[key] == nil, rng.int(5) != 0 { names[key] = rng.pick(photoTimeNames) }
                if missing[key] == nil { switch rng.int(3) { case 0: missing[key] = true; case 1: missing[key] = false; default: break } }
            }
            let name: (URL) -> String = { names[$0.standardizedFileURL.path] ?? $0.lastPathComponent }
            let isMissing: (URL) -> Bool? = { missing[$0.standardizedFileURL.path] }
            let core = show(try PhotoTimeRepair.fallbackTimes(files: files, originalName: name, missing: isMissing, zone: zone, base: base))
            var line = core
            if legacy {
                let old = show(LegacyPhotoTimeRules.fallbacks(files: files, originalName: name, missing: isMissing, zone: zone, base: base))
                if old != core { mismatch("photo-time", "fallbacks #\(index): legacy \(old) core \(core)") }
                line = old
            }
            digest.add("C|\(index)|" + line); cases += 1
        }
        return cases
    }

    static func photoTimeOutputs(_ digest: Digest, legacy: Bool) throws -> Int {
        var cases = 0
        let sources: [PhotoTimeRepair.TimeSource?] = [.filenameDateTime, .unixTimestamp, .filenameOrder]
        for kind in ["rejected", "preserved", "plan", "none"] {
            for source in (kind == "plan" ? sources : [nil]) { for missing in [nil, true, false] as [Bool?] {
                for synthetic in [false, true] { for role in ["still", "motionphoto", "cover"] {
                    let label = "\(kind) \(source?.rawValue ?? "-") \(String(describing: missing)) \(synthetic) \(role)"
                    let core: String
                    switch try PhotoTimeRepair.outputAction(kind: kind == "none" ? nil : kind, source: source, sourceMissing: missing, synthetic: synthetic, role: role) {
                    case .rejected: core = "throw:REJECTED"
                    case .preserved: core = "preserved"
                    case .unrecognized: core = "unrecognized"
                    case .write: core = "write"
                    case .fail(let reason): core = "throw:" + reason
                    }
                    var line = core
                    if legacy {
                        let old = LegacyPhotoTimeRules.outputRule(rejected: kind == "rejected" ? "REJECTED" : nil, preserved: kind == "preserved",
                            planSource: source, sourceMissing: missing, synthetic: synthetic, role: role)
                        if old != core { mismatch("photo-time", "output \(label): legacy \(old) core \(core)") }
                        line = old
                    }
                    digest.add("D|" + label + "|" + line); cases += 1
                } }
            } }
        }
        return cases
    }

    static func photoTime(root: URL) throws -> String {
        let digest = Digest()
        let legacy = true
        let a = photoTimeZoneCorpus(digest, legacy: legacy)
        let b = try photoTimePlanning(digest, root: root, legacy: legacy)
        let c = try photoTimeFallbacks(digest, legacy: legacy)
        let d = try photoTimeOutputs(digest, legacy: legacy)
        print("photo-time: \(a + b + c + d) cases (zone \(a), planning \(b), fallbacks \(c), output \(d)), digest \(digest.value)")
        golden("photo-time", digest.value)
        return digest.value
    }

    // MARK: main

    static func main() {
        let repository = URL(fileURLWithPath: CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : FileManager.default.currentDirectoryPath)
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("MomentStays-core-parity-" + UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        do {
            try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
            var digests: [String: String] = [:]
            digests["filename-time"] = filenameTime()
            digests["action-blocking-reason"] = try blockingReason()
            digests["live-selection"] = try liveSelection(root: root)
            digests["input-selection"] = try inputSelection(root: root)
            digests["queue-state"] = try queueState()
            digests["conversion-settings"] = conversionSettings()
            digests["photo-time"] = try photoTime(root: root)
            let tracks = try trackParity(root: root, repository: repository)
            for line in examples { print("MISMATCH " + line) }
            let data = try JSONSerialization.data(withJSONObject: ["digests": digests, "mismatches": mismatches,
                "track_info": ["tracks": tracks.cases, "identical": tracks.equal]], options: [.sortedKeys])
            print("SUMMARY " + String(decoding: data, as: UTF8.self))
            let failed = mismatches.filter { $0.value > 0 }
            if !failed.isEmpty { fputs("FAIL: core decision parity mismatches \(failed)\n", stderr); exit(1) }
            print("PASS core decision parity (filename-time, action-blocking-reason, live-selection, input-selection, queue-state, conversion-settings, photo-time)")
        } catch {
            fputs("FAIL: \(error.localizedDescription)\n", stderr); exit(1)
        }
    }
}

/// Per-track sample facts read from the MP4/MOV sample tables by the shared
/// Rust core (`track-info`, core/src/engine/decisions/track_info.rs). Test-only:
/// the app keeps AVAssetReader (MotionLive.swift `trackInfo`) until the
/// timelines agree on audio and timed-metadata tracks too.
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

// LEGACY-PHOTO-TIME-BEGIN
// The Swift photo-time rules the shared Rust core replaced, verbatim (PhotoTimeRepair.swift
// planSecondStep / inferredTimes / resolve, ConversionService.swift PhotoTimeOutputProcessor
// ordering, fallback and record rules), kept only until their digest is recorded.
enum LegacyPhotoTimeRules {
    typealias Input = PhotoTimeRepair.Input
    typealias TimeSource = PhotoTimeRepair.TimeSource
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

    static func planSecondStep(inputs: [Input], now: Date = Date(), zone: TimeZone = .current) -> PlanningResult {
        var result = PlanningResult()
        var seen = Set<URL>()
        var fallback = 0
        let ordered = inputs.sorted {
            let order = $0.originalFilename.compare($1.originalFilename,
                options: [.numeric, .caseInsensitive], locale: Locale(identifier: "en_US_POSIX"))
            return order == .orderedSame ? $0.photo.path < $1.photo.path : order == .orderedAscending
        }
        for input in ordered {
            let url = input.photo.standardizedFileURL
            guard seen.insert(url).inserted else { continue }
            do {
                let info = try url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
                guard info.isRegularFile == true, info.isSymbolicLink != true else {
                    throw TimeRepairError("仅支持普通照片文件。")
                }
                let data = try Data(contentsOf: url)
                guard let image = CGImageSourceCreateWithData(data as CFData, nil),
                      CGImageSourceGetCount(image) == 1,
                      let properties = CGImageSourceCopyPropertiesAtIndex(image, 0, nil) as? [String: Any],
                      (properties[kCGImagePropertyPixelWidth as String] as? Int ?? 0) > 0,
                      (properties[kCGImagePropertyPixelHeight as String] as? Int ?? 0) > 0,
                      let type = CGImageSourceGetType(image),
                      ["public.jpeg", "public.heic", "public.heif", "public.png", "public.tiff"].contains(type as String)
                else { throw TimeRepairError("不支持的格式、损坏或多帧照片。") }
                let exif = properties[kCGImagePropertyExifDictionary as String] as? [String: Any] ?? [:]
                let tiff = properties[kCGImagePropertyTIFFDictionary as String] as? [String: Any] ?? [:]
                let iptc = properties[kCGImagePropertyIPTCDictionary as String] as? [String:Any] ?? [:]
                let times = [iptc["DateCreated"] as? String,iptc["DigitalCreationDate"] as? String,
                             exif[kCGImagePropertyExifDateTimeOriginal as String] as? String,
                             exif[kCGImagePropertyExifDateTimeDigitized as String] as? String,
                             tiff[kCGImagePropertyTIFFDateTime as String] as? String, PhotoTimeRepair.xmpDate(image)]
                if times.compactMap({ $0 }).contains(where: { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }) {
                    result.preserved.append(input); continue
                }
                let inferred = inferredTime(filename: input.originalFilename, zone: zone)
                let date = inferred?.date ?? now.addingTimeInterval(Double(fallback))
                guard date.timeIntervalSince1970.isFinite else { throw TimeRepairError("时间无效。") }
                var calendar = Calendar(identifier: .gregorian); calendar.timeZone = zone
                guard (1...9999).contains(calendar.component(.year, from: date)) else {
                    throw TimeRepairError("时间超出 EXIF 日期范围。")
                }
                if inferred == nil { fallback += 1 }
                result.plans.append(Plan(input: input, date: date, source: inferred?.source ?? .filenameOrder,
                                         zone: zone, sourceDigest: Data(SHA256.hash(data: data))))
            } catch { result.rejected.append(Rejection(input: input, reason: error.localizedDescription)) }
        }
        return result
    }

    struct InferredTime {
        let date: Date
        let source: TimeSource
    }
    static func inferredTimes(filenames: [String], zone: TimeZone) -> [InferredTime?] {
        guard !filenames.isEmpty else { return [] }
        let stems = filenames.map { (($0 as NSString).lastPathComponent as NSString).deletingPathExtension }
        guard let reply = try? RustCore.engine(["mode":"filename-time","filenames":stems,"stems":true]),
              let list = reply["inferred"] as? [Any], list.count == filenames.count else {
            return filenames.map { _ in nil }
        }
        return list.map { resolve($0 as? [String:Any], zone: zone) }
    }
    static func inferredTime(filename: String, zone: TimeZone) -> InferredTime? {
        inferredTimes(filenames: [filename], zone: zone)[0]
    }
    private static func resolve(_ value: [String:Any]?, zone: TimeZone) -> InferredTime? {
        guard let value = value, let source = (value["source"] as? String).flatMap(TimeSource.init(rawValue:)) else { return nil }
        let digits = value["digits"] as? String
        if source == .unixTimestamp {
            guard let token = digits, let number = Double(token) else { return nil }
            return InferredTime(date: Date(timeIntervalSince1970: number / pow(10, Double(token.count - 10))), source: .unixTimestamp)
        }
        guard source == .filenameDateTime, let local = value["local"] as? [Int], local.count == 6 else { return nil }
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = zone
        if let offset = value["offset_seconds"] as? Int {
            guard let explicitZone = TimeZone(secondsFromGMT: offset) else { return nil }
            calendar.timeZone = explicitZone
        }
        let parts = DateComponents(year: local[0], month: local[1], day: local[2],
                                   hour: local[3], minute: local[4], second: local[5])
        guard let date = calendar.date(from: parts),
              calendar.dateComponents([.year,.month,.day,.hour,.minute,.second], from: date) == parts else { return nil }
        let fraction = digits.map { Double("0." + $0) ?? 0 } ?? 0
        return InferredTime(date: date.addingTimeInterval(fraction), source: .filenameDateTime)
    }

    /// PhotoTimeOutputProcessor.make: order and synthetic times (missing(at:) injected).
    static func fallbacks(files sources: [URL], originalName: (URL) -> String, missing: (URL) -> Bool?,
                          zone: TimeZone, base: Date) -> [String: Date] {
        let files = sources.sorted {
            let order = originalName($0).compare(originalName($1),options:[.numeric,.caseInsensitive],locale:Locale(identifier:"en_US_POSIX"))
            return order == .orderedSame ? $0.path < $1.path : order == .orderedAscending
        }
        var fallback: [String:Date] = [:]
        var sourceMissing: [String:Bool] = [:]
        for file in files {
            let key = file.standardizedFileURL.path
            if let missing = missing(file) {
                sourceMissing[key] = missing
                if missing && inferredTime(filename:originalName(file),zone:zone) == nil {
                    fallback[key] = base.addingTimeInterval(Double(fallback.count))
                }
            }
        }
        return fallback
    }

    /// PhotoTimeOutputProcessor's per-output record rules ("throw:" + the failure text).
    static func outputRule(rejected: String?, preserved: Bool, planSource: TimeSource?, sourceMissing: Bool?,
                           synthetic: Bool, role: String) -> String {
        if let rejected = rejected { return "throw:" + rejected }
        if preserved { return "preserved" }
        guard let source = planSource else { return "throw:无法生成照片时间计划" }
        if sourceMissing == false {
            return "throw:原片已有非空时间，但当前输出未完整传递；未使用文件名或合成时间覆盖，请检查此处理组合"
        }
        if source == .filenameOrder && !synthetic { return "unrecognized" }
        guard role != "motionphoto" else { return "throw:当前目标动态容器的时间重封装尚未支持；未拆成静态照片或发布不完整结果" }
        return "write"
    }
}
// LEGACY-PHOTO-TIME-END
