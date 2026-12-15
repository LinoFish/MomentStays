import Foundation
import AVFoundation
import CryptoKit
import ImageIO
import CoreGraphics

// Parity of the Swift decisions with the shared Rust core (core/src/engine/decisions):
// filename capture time, action blocking reason, queue state, Live Photo still
// selection, input selection / output validation, the conversion settings model,
// photo-time planning, the file-export record, the scan-inspection cache rules, batch scheduling
// (worker count, memory budget, reservations, admission) and per-track sample facts. Every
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
//   photo-time: legacy Swift digest from run 46163895377 (legacy == core on all 1,325,044 cases there,
//   0 mismatches); plan source digests are checked live against the photos' SHA-256.
//   file-export: legacy Swift digest from run 46170507475 (legacy == core on all 220,078 cases there,
//   0 mismatches).
//   inspection-cache: legacy Swift digest from run 46177654414 (legacy == core on all 167,587 cases there:
//   every fact combination, generated stamp lists, 36,000 simulated scans; 0 mismatches).
//   delivery-key: no legacy digest (the core's canonical key replaced the JSONSerialization hash on
//   purpose); `deliveryKeyDigest` is the canonical key over a fixed 36-item corpus, computed
//   independently (sorted-key compact JSON, SHA-256) and checked in one bulk `delivery-keys` call.
//   batch-outcome: legacy Swift digest from run 46269436280 (legacy == core on every case there: 40,000
//   generated report outcomes (categories, counts, summary, status, result files, candidate pairs) and
//   every job-settings target list up to four; 0 mismatches).
//   batch-scheduling: superseded the legacy Swift constants on purpose (pass-through remux
//   uses 4 workers and 4x item reservation; heavy pixel/HDR/cover work keeps 2 workers and
//   24x; serious/critical thermal keeps 1). Every limit, budget and cost case is verified
//   independently against the updated formula and pinned by `batchSchedulingDigest`.
@main
struct CoreDecisionParityTests {
    static let legacySwiftDigests = [
        "action-blocking-reason": "75e5b2de2635069980c680baf3df66ca33acb89355016ac0d460d15af7f9b0c7",
        "live-selection": "4859f98b15ef2ba1784bd0928c4f17d00e7fb5d7257c105b600c658d62dd7eea",
        "filename-time": "f74b464e2a909efa69bf714106935f1697adccfc6535120ee0380b1d98d7e21b",
        "queue-state": "d25639bae39519462904fcc61f63b0860333e96d891587d639518125e35b94aa",
        "input-selection": "36b159bdbfb1beb54a6f676af5c970d3d8d91be73d35e68b5b411891c8cd5685",
        "conversion-settings": "eea559277f112cef5fcca576282b369ed97b76a31521133ba20872a6cc1c0acd",
        "photo-time": "c53179d6e53e58c28d3af94687c59059a41c51b35811d212de73155f1c9e492f",
        "file-export": "f5b5f06869272ffc4870a1539806a361da8b986f31fffef6278bb013dc293ddb",
        "inspection-cache": "1367286b82efb25a15dd6cb949bd8c7e10df6a130d7cb2ecd52f3c236428bafb",
        "batch-outcome": "0d7dfe2edd2f1919e7662ce88e2a6f755fa336a57a1bb28d692b8a07b58a1c08",
    ]
    static let deliveryKeyDigest = "fa25b4a36d04743363c88ef86a1cf59382f0b2040a411a267235faa33bfc043b"
    static let batchSchedulingDigest = "5ac1a5062d1ea2c2bbbc9ad732aa550fc40d72023f6f3a2e8aca53f447937f7f"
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
        mutating func shuffled<T>(_ values: [T]) -> [T] {
            var v = values
            if v.count > 1 { for i in stride(from: v.count - 1, to: 0, by: -1) { v.swapAt(i, int(i + 1)) } }
            return v
        }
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

    static func bits(_ date: Date) -> String { String(date.timeIntervalSinceReferenceDate.bitPattern, radix: 16) }

    static func photoTimeZoneCorpus(_ digest: Digest) -> Int {
        let names = filenameCorpus()
        var cases = 0
        for zone in photoTimeZones {
            let list = names + zoneGrid(zone)
            let core = PhotoTimeRepair.inferredTimes(filenames: list, zone: zone)
            if core.count != list.count { mismatch("photo-time", "\(core.count) answers for \(list.count) names") }
            for (name, value) in zip(list, core) {
                digest.add("A|" + zone.identifier + "|" + name + "|" + describe(value))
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
    static func photoTimePlanning(_ digest: Digest, root: URL) throws -> Int {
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
            let planned = PhotoTimeRepair.planSecondStep(inputs: inputs, now: now, zone: zone)
            for plan in planned.plans where (try? Data(contentsOf: plan.input.photo)).map({ Data(SHA256.hash(data: $0)) }) != plan.sourceDigest {
                mismatch("photo-time", "plan #\(index): digest is not the photo's SHA-256: " + showInput(plan.input, root))
            }
            digest.add("B|\(index)|\(zone.identifier)|\(now.timeIntervalSinceReferenceDate)|" + planText(planned, root).text)
            cases += 1
        }
        // Known answers: natural filename order and the synthetic time sequence.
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

    static func photoTimeFallbacks(_ digest: Digest) throws -> Int {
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
            digest.add("C|\(index)|" + core); cases += 1
        }
        return cases
    }

    static func photoTimeOutputs(_ digest: Digest) throws -> Int {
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
                    digest.add("D|" + label + "|" + core); cases += 1
                } }
            } }
        }
        return cases
    }

    static func photoTime(root: URL) throws -> String {
        let digest = Digest()
        let a = photoTimeZoneCorpus(digest)
        let b = try photoTimePlanning(digest, root: root)
        let c = try photoTimeFallbacks(digest)
        let d = try photoTimeOutputs(digest)
        print("photo-time: \(a + b + c + d) cases (zone \(a), planning \(b), fallbacks \(c), output \(d)), digest \(digest.value)")
        golden("photo-time", digest.value)
        return digest.value
    }

    // MARK: file-export

    /// Paths with canonically equivalent spellings (NFC é / NFD e + U+0301, Kelvin sign / K),
    /// empty, slash-escaped and non-BMP ones: Swift `Set<String>` takes the equivalent ones as one.
    static let exportPaths = ["/p/a.jpg", "/p/b.heic", "/p/\u{E9}.jpg", "/p/e\u{301}.jpg", "/p/\u{212A}.jpg", "/p/K.jpg",
                              "", "/p/📷 1.jpg", "/p/c.jpg", "/q/a.jpg", "/p/a.jpg/", "relative.jpg", "/p/\u{1E9B}\u{323}.jpg",
                              "/p/\u{1E69}.jpg", "/p/s\u{323}\u{307}.jpg", "/p/s\u{307}\u{323}.jpg", "/p/中文.jpg", "/p/a\u{0}b.jpg"]
    static let exportStatuses: [Any?] = ["converted", "resumed", "copied", "failed", "skipped", "", "Converted", "resumed ",
                                         nil, 3, NSNull(), ["converted"], "convert\u{301}ed", "co\u{301}pied"]

    static func json(_ value: Any) -> String {
        guard JSONSerialization.isValidJSONObject(value), let data = try? JSONSerialization.data(withJSONObject: value, options: [.sortedKeys]) else { return "unserializable" }
        return String(decoding: data, as: UTF8.self)
    }
    /// A value as it would arrive from the engine: through JSON text and back.
    static func parsed(_ value: Any) -> Any {
        let data = try! JSONSerialization.data(withJSONObject: value, options: [.sortedKeys, .fragmentsAllowed])
        return try! JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed])
    }

    static func randomEntry(_ rng: inout Rng, statuses: [Any?], withOutputs: Bool) -> Any {
        if rng.int(40) == 0 { return rng.pick([3, "x", NSNull(), [1]] as [Any]) }
        var entry: [String: Any] = [:]
        if let status = rng.pick(statuses) { entry["status"] = status }
        switch rng.int(6) {
        case 0: break
        case 1: entry["source"] = rng.int(2)
        default: entry["source"] = rng.pick(exportPaths)
        }
        if rng.int(3) == 0 {
            var sources: [Any] = (0..<rng.int(4)).map { _ -> Any in rng.pick(exportPaths) }
            if rng.int(6) == 0 { sources.append(rng.pick([NSNull(), 1, ["x"]] as [Any])) }
            entry["sources"] = rng.int(8) == 0 ? "/p/a.jpg" as Any : sources as Any
        }
        if rng.int(4) == 0 {
            var members: [Any] = (0..<rng.int(4)).map { _ -> Any in
                rng.int(5) == 0 ? ["file": "x"] as [String: Any] : ["source": rng.pick(exportPaths), "index": rng.int(9), "representative": rng.int(2) == 0] as [String: Any]
            }
            if rng.int(8) == 0 { members.append("member") }
            entry["burst"] = rng.int(8) == 0 ? ["members": "none"] as [String: Any] : ["members": members, "group_id": "g", "uuid": NSNull()] as [String: Any]
        }
        if withOutputs, rng.int(5) != 0 { entry["output"] = rng.int(9) == 0 ? 7 as Any : ("/out" + rng.pick(exportPaths)) as Any }
        if rng.int(2) == 0 { entry["detail"] = rng.pick(["完整资源已原样复制并校验；未计为转换成功", "", "x/y \"q\"", "0.5"]) }
        if rng.int(6) == 0 { entry["photo_count"] = rng.pick([1, 3, 0.5] as [Any]) }
        return entry
    }

    static func randomEntries(_ rng: inout Rng, statuses: [Any?], withOutputs: Bool) -> Any {
        if rng.int(30) == 0 { return rng.pick(["files", 1, NSNull(), ["a": 1]] as [Any]) }
        return (0..<rng.int(7)).map { _ -> Any in randomEntry(&rng, statuses: statuses, withOutputs: withOutputs) } as [Any]
    }

    static func randomItems(_ rng: inout Rng) -> Any {
        if rng.int(30) == 0 { return rng.pick(["items", 2, NSNull()] as [Any]) }
        var items: [Any] = (0..<rng.int(8)).map { _ -> Any in
            var item: [String: Any] = ["source_kind": rng.pick(["local", "photos"]), "scan_row": ["source": rng.pick(exportPaths), "motion": rng.int(2) == 0,
                                       "version": ["inode": 1 << 40, "size": rng.int(100000), "modified_ns": "1700000000123456789"] as [String: Any]] as [String: Any]]
            switch rng.int(8) {
            case 0: break
            case 1: item["source"] = 5
            default: item["source"] = rng.pick(exportPaths)
            }
            return item
        }
        if rng.int(25) == 0 { items.append("item") }
        return items
    }

    static func fileExportRemaining(_ digest: Digest) throws -> Int {
        var rng = Rng(state: 0xf11e_e4_0001), cases = 0
        for index in 0..<40_000 {
            var request: Any = ["mode": "export-plan", "kind": "originals", "direction": rng.pick(["to-apple", "to-android"])] as [String: Any]
            if var r = request as? [String: Any] {
                let items = randomItems(&rng)
                if rng.int(40) != 0 { r["items"] = items }
                request = r
            }
            if index % 500 == 7 { request = [["source": "/p/a.jpg"]] }
            let data = try JSONSerialization.data(withJSONObject: request, options: [.sortedKeys])
            var report: [String: Any] = ["counts": ["converted": 1]]
            let files = randomEntries(&rng, statuses: exportStatuses, withOutputs: false)
            if rng.int(40) != 0 { report["files"] = files }
            let outcome = BatchOutcome(counts: [:], report: nil, reportData: parsed(report) as! [String: Any], cancelled: false)
            let record = FileExportRecord(kind: "originals", output: "/o", request: data)
            let core = String(decoding: try FileExportRequest.remainingOriginals(record, outcome: outcome).request, as: UTF8.self)
            cases += 1; digest.add("R|" + json(request) + "|" + json(report) + "|" + core)
        }
        return cases
    }

    static func fileExportResults(_ digest: Digest) throws -> Int {
        var rng = Rng(state: 0xf11e_e4_0002), cases = 0
        let verifications: [Data?] = [nil, Data(#"{"implementation":"gui-native-1.1.5","outputs":{"a":"00"}}"#.utf8), Data(#"[1,2]"#.utf8), Data(#"{"s":"/x\/y é"}"#.utf8)]
        for _ in 0..<20_000 {
            let results = (0..<rng.int(9)).map { _ -> DeliveredFile in
                DeliveredFile(source: rng.pick(exportPaths), folder: "/out" + rng.pick(exportPaths), files: [], key: "k", origin: nil, verification: rng.pick(verifications))
            }
            let label = results.map { $0.folder + "#" + ($0.verification.map { String(decoding: $0, as: UTF8.self) } ?? "nil") }.joined(separator: ",")
            cases += 1; digest.add("S|" + label + "|" + json(try FileExportRequest.results(results)))
        }
        return cases
    }

    static func recordLine(_ r: FileExportRecord) -> String {
        "counts=\(json(r.counts))|state=\(r.state)|report=\(r.report.map { String(decoding: $0, as: UTF8.self) } ?? "nil")"
    }

    static func randomCounts(_ rng: inout Rng) -> Any {
        switch rng.int(12) {
        case 0: return NSNull()
        case 1: return ["copied": "2"]
        case 2: return ["copied": 1, "nested": ["x": 1]] as [String: Any]
        case 3: return "counts"
        default:
            var counts: [String: Any] = [:]
            for key in ["copied", "resumed", "skipped", "failed", "converted"] where rng.int(3) != 0 { counts[key] = rng.int(4) == 0 ? rng.int(100000) : rng.int(3) }
            return counts
        }
    }

    static func fileExportStages(_ digest: Digest) throws -> Int {
        var rng = Rng(state: 0xf11e_e4_0003), cases = 0
        let kinds = ["originals", "results", "", "Originals", "re\u{301}sults"]
        let rejectedStatuses: [Any?] = ["failed", "skipped", "failed", "", nil, "Failed", 0, "fa\u{301}iled"]
        for _ in 0..<30_000 {
            let kind = rng.pick(kinds)
            let rejected = (parsed((0..<rng.int(5)).map { _ -> Any in randomEntry(&rng, statuses: rejectedStatuses, withOutputs: false) } as [Any]) as! [Any]).compactMap { $0 as? [String: Any] }
            var core = FileExportRecord(kind: kind, output: "/o", request: Data("{}".utf8))
            try FileExportRequest.planned(&core, rejected: rejected)
            let label = kind + "|" + json(rejected)
            cases += 1; digest.add("P|" + label + "|" + recordLine(core))
            // The gate after the planned record is saved.
            let cancelled = rng.int(5) == 0, plannedCancelled = rng.int(5) == 0, planCount = rng.pick([0, 0, 1, 3])
            var cg = core
            let next = try FileExportRequest.gate(&cg, cancelled: cancelled, plannedCancelled: plannedCancelled, planCount: planCount, rejected: rejected)
            let cgl = "\(next != nil)|" + recordLine(cg) + (next.map { "|\($0["existing_output"] as? String ?? "nil"),\($0["ask_existing_output"] as? Bool ?? false)" } ?? "")
            cases += 1; digest.add("G|\(cancelled),\(plannedCancelled),\(planCount)|" + label + "|" + cgl)
            // The export's result.
            var result: [String: Any] = [:]
            if rng.int(15) != 0 { result["counts"] = randomCounts(&rng) }
            if rng.int(4) != 0 { result["cancelled"] = rng.int(6) == 0 }
            switch rng.int(15) {
            case 0: break
            case 1: result["report_data"] = "report"
            default:
                var data: [String: Any] = ["export_kind": kind, "cancelled": false]
                if rng.int(10) != 0 { data["files"] = randomEntries(&rng, statuses: exportStatuses, withOutputs: true) }
                if rng.int(3) == 0 { data["counts"] = ["copied": 9] }
                result["report_data"] = data
            }
            if rng.int(5) == 0 { result["extra"] = 1 }
            let engineResult = parsed(result) as! [String: Any]
            if rng.int(6) == 0 { core.counts = ["failed": rng.int(4), "copied": 1] }
            let token = rng.int(6) == 0
            var cf = core
            try FileExportRequest.finished(&cf, rejected: rejected, result: engineResult, cancelled: token)
            let flabel = label + "|" + json(core.counts) + "|" + json(result) + "|\(token)"
            cases += 1; digest.add("F|" + flabel + "|" + recordLine(cf))
        }
        for deferred in [false, true] { for cancelled in [false, true] {
            cases += 1; digest.add("I|\(deferred),\(cancelled)|" + FileExportRequest.interruptedState(deferred: deferred, cancelled: cancelled))
        } }
        return cases
    }

    static func fileExportViews(_ digest: Digest) throws -> Int {
        var rng = Rng(state: 0xf11e_e4_0004), cases = 0
        let kinds = ["originals", "results", "", "Originals", "originals "]
        let states = ["待处理", "正在导出", "已结束", "部分失败", "", "x"]
        for _ in 0..<30_000 {
            var record = FileExportRecord(kind: rng.pick(kinds), output: "/o", request: Data())
            record.state = rng.pick(states)
            for key in ["copied", "resumed", "skipped", "failed", "other"] where rng.int(2) == 0 { record.counts[key] = rng.int(5) == 0 ? -rng.int(9) : rng.int(1000) }
            switch rng.int(12) {
            case 0: record.report = nil
            case 1: record.report = Data("not json".utf8)
            case 2: record.report = Data("[1,2]".utf8)
            case 3: record.report = Data(#"{"files":"x"}"#.utf8)
            default:
                var report: [String: Any] = ["export_kind": record.kind]
                if rng.int(10) != 0 { report["files"] = randomEntries(&rng, statuses: exportStatuses, withOutputs: true) }
                record.report = try JSONSerialization.data(withJSONObject: report, options: [.sortedKeys])
            }
            let label = record.kind + "|" + record.state + "|" + json(record.counts) + "|" + (record.report.map { String(decoding: $0, as: UTF8.self) } ?? "nil")
            cases += 1; digest.add("V|" + label + "|" + record.summary + "|" + json(record.outputs))
        }
        return cases
    }

    static func fileExportLibrary(_ digest: Digest) -> Int {
        var cases = 0
        func answer(_ body: () throws -> Bool) -> String { do { return "\(try body())" } catch { return "throw:" + error.localizedDescription } }
        let states = ["pending", "created", "done", "submitting", "", "Pending", "pending ", "pe\u{301}nding", "完成"]
        let assets: [String?] = [nil, "A1/L0/001", "", "e\u{301}"]
        var records: [LibraryImportRecord?] = [nil]
        for state in states { for asset in assets { records.append(LibraryImportRecord(key: "k", assetID: asset, state: state)) } }
        for record in records { for exists in [false, true] {
            let label = record.map { "\($0.state)|\($0.assetID ?? "nil")" } ?? "none"
            cases += 1; digest.add("L|\(label)|\(exists)|" + answer { try LibraryImportPolicy.shouldCreate(record, assetExists: exists) })
        } }
        // Burst recognition facts.
        var rng = Rng(state: 0xf11e_e4_0005)
        let ids = ["A/L0/001", "B/L0/001", "C/L0/001", "\u{E9}", "e\u{301}", "", "\u{212A}", "K"]
        let groups = ["g", "g", "g", "", "h", "g\u{E9}", "ge\u{301}"]
        for _ in 0..<40_000 {
            let expected = (0..<rng.int(5)).map { _ -> String in rng.pick(ids) }
            var actual = rng.shuffled(expected)
            if rng.int(4) == 0 { actual = (0..<rng.int(5)).map { _ -> String in rng.pick(ids) } }
            let shared = rng.pick(groups)
            var identifiers: [String?] = actual.map { _ in shared }
            if rng.int(3) == 0 { identifiers = identifiers.map { (v: String?) -> String? in rng.int(4) == 0 ? (rng.int(2) == 0 ? nil : rng.pick(groups)) : v } }
            if rng.int(8) == 0 { identifiers.append(shared) }
            var members = Set(expected)
            if rng.int(4) == 0, !expected.isEmpty { members.remove(expected[rng.int(expected.count)]) }
            if rng.int(4) == 0 { members.insert(rng.pick(ids)) }
            let facts = BurstLibraryFacts(expectedIDs: expected, actualIDs: actual, identifiers: identifiers,
                                          representativeCount: rng.pick([1, 1, 1, 0, 2]), groupMembers: members)
            let label = "\(expected)|\(actual)|\(identifiers.map { $0 ?? "nil" })|\(facts.representativeCount)|\(members.sorted())"
            cases += 1; digest.add("B|" + label + "|\(facts.recognized)")
        }
        return cases
    }

    static func fileExport() throws -> String {
        let digest = Digest()
        let a = try fileExportRemaining(digest)
        let b = try fileExportResults(digest)
        let c = try fileExportStages(digest)
        let d = try fileExportViews(digest)
        let e = fileExportLibrary(digest)
        print("file-export: \(a + b + c + d + e) cases (remaining \(a), results \(b), record stages \(c), views \(d), library \(e)), digest \(digest.value)")
        golden("file-export", digest.value)
        return digest.value
    }

    // MARK: inspection-cache

    /// Test-only client for `inspection-cache-tables` (the production cache now lives
    /// in Rust `core/src/engine/inspection_cache.rs` behind `ms_inspection_cache_*`).
    enum CoreInspectionCache {
        enum EntryAction: String { case missing, limited, inspect }
        struct EntryFacts: Hashable { let direction: ConversionDirection; let versionPresent, entryMatches, overLimit, burstCandidate: Bool }
        struct EntryPlan: Equatable { let action: EntryAction; let replace: Bool; let checkPair: Bool }
        enum Neutral: String { case none, error, snapshot }
        struct ProjectionFacts: Hashable { let direction: ConversionDirection; let checkPair, pairChanged, cached: Bool; let neutral: Neutral }
        enum Source: String { case cached, pairValidation = "pair-validation", read }
        enum NeutralUse: String { case parse, storedError = "stored-error", snapshotElseParse = "snapshot-else-parse" }
        enum RowFrom: String { case cached, pairValidation = "pair-validation", neutralRow = "neutral-row", transferValidation = "transfer-validation" }
        struct ProjectionPlan: Equatable { let resetPair: Bool; let source: Source; let neutral: NeutralUse?; let row: RowFrom }
        struct FinishFacts: Hashable { let timeChecked, honorPrivateHDR, hdrChecked: Bool }
        struct FinishPlan: Equatable { let checkTime, preflightHDR: Bool }
        enum Stamps: String { case inventory, listing, siblings }
        enum Extensions: String { case inventory, movieSource = "movie_source", pairSiblings = "pair_siblings", selectionSiblings = "selection_siblings" }
        struct Tables {
            let maxImage: Int64
            let entries: [EntryFacts:EntryPlan]
            let projections: [ProjectionFacts:ProjectionPlan]
            let finishes: [FinishFacts:FinishPlan]
            let evictCompleted: Bool, evictCancelled: Bool
            let requirePresent: [Stamps:Bool]
            let extensions: [Extensions:Set<String>]
        }
        static let tables: Tables = {
            let v: [String:Any]
            do { v = try RustCore.engine(["mode":"inspection-cache-tables"]) }
            catch { fatalError("Rust core inspection-cache-tables: \(error.localizedDescription)") }
            func rows(_ key: String) -> [[String:Any]] { v[key] as! [[String:Any]] }
            func flag(_ row: [String:Any], _ key: String) -> Bool { row[key] as! Bool }
            func direction(_ row: [String:Any]) -> ConversionDirection { CoreConversionSettings.choice(row["direction"]) }
            func raw<T: RawRepresentable>(_ value: Any?) -> T where T.RawValue == String {
                guard let raw = value as? String, let choice = T(rawValue: raw) else { fatalError("Rust core: unknown \(T.self) \(String(describing: value))") }
                return choice
            }
            var entries: [EntryFacts:EntryPlan] = [:], projections: [ProjectionFacts:ProjectionPlan] = [:], finishes: [FinishFacts:FinishPlan] = [:]
            for row in rows("entry") {
                let plan = row["plan"] as! [String:Any]
                entries[EntryFacts(direction: direction(row), versionPresent: flag(row, "version_present"), entryMatches: flag(row, "entry_matches"),
                                   overLimit: flag(row, "over_limit"), burstCandidate: flag(row, "burst_candidate"))] =
                    EntryPlan(action: raw(plan["action"]), replace: flag(plan, "replace"), checkPair: flag(plan, "check_pair"))
            }
            for row in rows("projection") {
                let plan = row["plan"] as! [String:Any]
                projections[ProjectionFacts(direction: direction(row), checkPair: flag(row, "check_pair"), pairChanged: flag(row, "pair_changed"),
                                            cached: flag(row, "cached"), neutral: raw(row["neutral"]))] =
                    ProjectionPlan(resetPair: flag(plan, "reset_pair"), source: raw(plan["source"]),
                                   neutral: plan["neutral"] is NSNull ? nil : raw(plan["neutral"]) as NeutralUse, row: raw(plan["row"]))
            }
            for row in rows("finish") {
                let plan = row["plan"] as! [String:Any]
                finishes[FinishFacts(timeChecked: flag(row, "time_checked"), honorPrivateHDR: flag(row, "honor_private_hdr"), hdrChecked: flag(row, "hdr_checked"))] =
                    FinishPlan(checkTime: flag(plan, "check_time"), preflightHDR: flag(plan, "preflight_hdr"))
            }
            let evict = v["evict_unselected"] as! [String:Bool]
            let stamps = (v["stamps"] as! [String:[String:Bool]]).reduce(into: [Stamps:Bool]()) { $0[raw($1.key)] = $1.value["require_present"]! }
            let extensions = (v["extensions"] as! [String:[String]]).reduce(into: [Extensions:Set<String>]()) { $0[raw($1.key)] = Set($1.value) }
            return Tables(maxImage: (v["max_image"] as! NSNumber).int64Value, entries: entries, projections: projections, finishes: finishes,
                          evictCompleted: evict["completed"]!, evictCancelled: evict["cancelled"]!, requirePresent: stamps, extensions: extensions)
        }()
        static func entry(_ facts: EntryFacts) -> EntryPlan { tables.entries[facts]! }
        static func projection(_ facts: ProjectionFacts) -> ProjectionPlan? { tables.projections[facts] }
        static func finish(_ facts: FinishFacts) -> FinishPlan { tables.finishes[facts]! }
        static func evictsUnselected(cancelled: Bool) -> Bool { cancelled ? tables.evictCancelled : tables.evictCompleted }
        static func matches(_ kind: Extensions, _ url: URL) -> Bool { tables.extensions[kind]!.contains(url.pathExtension.lowercased()) }
        static func stampsValid<T: Equatable>(_ kind: Stamps, recorded: [T]?, count: Int, present: (T) -> Bool, current: (Int) -> T) -> Bool {
            guard let recorded = recorded, recorded.count == count else { return false }
            let require = tables.requirePresent[kind]!
            for (index, stamp) in recorded.enumerated() {
                if require && !present(stamp) { return false }
                if current(index) != stamp { return false }
            }
            return true
        }
    }

    typealias ICache = CoreInspectionCache

    /// The rules a simulated scan follows (the core's tables).
    struct InspectionRules {
        let entry: (ICache.EntryFacts) -> ICache.EntryPlan
        let projection: (ICache.ProjectionFacts) -> ICache.ProjectionPlan?
        let finish: (ICache.FinishFacts) -> ICache.FinishPlan
        let evicts: (Bool) -> Bool
        let siblingsValid: ([Int?]?, [Int?]) -> Bool
        static let core = InspectionRules(entry: ICache.entry, projection: ICache.projection, finish: ICache.finish,
            evicts: { ICache.evictsUnselected(cancelled: $0) },
            siblingsValid: { recorded, current in ICache.stampsValid(.siblings, recorded: recorded, count: current.count, present: { $0 != nil }, current: { current[$0] }) })
    }

    /// `SourceInspectionCache.rows` over a model file system: file versions are integers, a parse
    /// succeeds or fails, a snapshot can disappear and a file can change during its inspection.
    final class InspectionModel {
        struct File { var version: Int?; var big = false; var burstName = false; var honor = false; var parses = true; var siblings: [Int?] = [] }
        final class Entry {
            let version: Int
            var payload = false, snapshotReadable = false, parseError = false, neutralReady = false
            var timeChecked = false, hdrChecked = false
            var projections: Set<ConversionDirection> = []
            var pairVersions: [Int?]?
            init(_ version: Int) { self.version = version }
            var neutral: ICache.Neutral { !neutralReady ? .none : parseError ? .error : .snapshot }
        }
        let rules: InspectionRules
        var files: [File]
        var entries: [Int: Entry] = [:]
        var parses = 0, pairs = 0, transfers = 0, reads = 0, hits = 0, times = 0, preflights = 0
        init(rules: InspectionRules, files: [File]) { self.rules = rules; self.files = files }

        func scan(_ selection: [Int], direction: ConversionDirection, cancelled: Bool, changing: Int?, stopAfter: Int?) -> [String] {
            var trace: [String] = []
            if rules.evicts(cancelled) { for key in entries.keys.sorted() where !selection.contains(key) { entries[key] = nil; trace.append("evict \(key)") } }
            if cancelled { return trace + ["cancelled"] }
            for (position, i) in selection.enumerated() {
                if let stop = stopAfter, position >= stop { trace.append("stop"); break }
                let file = files[i], current = file.version, previous = entries[i]
                let over = current != nil && file.big
                let plan = rules.entry(.init(direction: direction, versionPresent: current != nil, entryMatches: current != nil && previous?.version == current,
                                             overLimit: over, burstCandidate: over && file.burstName))
                var line = "\(i) \(plan.action.rawValue) r\(plan.replace) p\(plan.checkPair)"
                guard plan.action != .missing, let version = current else { entries[i] = nil; trace.append(line); continue }
                let entry: Entry
                if plan.replace || previous == nil { entry = Entry(version); entries[i] = entry } else { entry = previous! }
                if plan.action == .limited { entry.projections.insert(direction); trace.append(line); continue }
                var pairChanged = false
                if plan.checkPair { pairChanged = !rules.siblingsValid(entry.pairVersions, file.siblings) }
                guard let source = rules.projection(.init(direction: direction, checkPair: plan.checkPair, pairChanged: pairChanged,
                                                          cached: entry.projections.contains(direction), neutral: entry.neutral)) else {
                    trace.append(line + " unreachable"); return trace
                }
                line += " \(source.resetPair) \(source.source.rawValue) \(source.neutral?.rawValue ?? "-") \(source.row.rawValue)"
                if source.resetPair { entry.projections.remove(.toAndroid); entry.pairVersions = file.siblings }
                switch source.source {
                case .cached: hits += 1
                case .pairValidation: pairs += 1
                case .read:
                    reads += 1
                    var parse = source.neutral == .parse
                    if source.neutral == .snapshotElseParse && !(entry.payload && entry.snapshotReadable) { entry.neutralReady = false; parse = true }
                    if parse {
                        parses += 1
                        if changing == i { trace.append(line + " changed-in-parse"); return trace }
                        entry.projections.insert(.toApple)
                        if file.parses { entry.payload = true; entry.snapshotReadable = true } else { entry.parseError = true }
                        entry.neutralReady = true
                    }
                    if source.row == .transferValidation { transfers += 1 }
                    else if !entry.projections.contains(.toApple) { trace.append(line + " trap"); return trace }
                }
                let finish = rules.finish(.init(timeChecked: entry.timeChecked, honorPrivateHDR: file.honor, hdrChecked: entry.hdrChecked))
                if finish.checkTime { times += 1; entry.timeChecked = true }
                if finish.preflightHDR { preflights += 1; entry.hdrChecked = true }
                line += " t\(finish.checkTime) h\(finish.preflightHDR)"
                if changing == i { entries[i] = nil; trace.append(line + " changed"); return trace }
                entry.projections.insert(direction)
                trace.append(line)
            }
            return trace
        }
        var counters: String { "parses \(parses) pairs \(pairs) transfers \(transfers) reads \(reads) hits \(hits) times \(times) preflights \(preflights)" }
        var state: String {
            entries.keys.sorted().map { k in
                let e = entries[k]!
                return "\(k):\(e.version),\(e.neutral.rawValue),\(e.payload),\(e.snapshotReadable),\(e.timeChecked),\(e.hdrChecked),\(e.projections.map(\.rawValue).sorted()),\(e.pairVersions.map { "\($0)" } ?? "nil")"
            }.joined(separator: ";")
        }
    }

    static func inspectionTables(_ digest: Digest) -> Int {
        var cases = 0
        let bools = [false, true]
        for d in ConversionDirection.allCases { for present in bools { for matches in bools { for over in bools { for burst in bools {
            let f = ICache.EntryFacts(direction: d, versionPresent: present, entryMatches: matches, overLimit: over, burstCandidate: burst)
            cases += 1; digest.add("E|\(f)|\(ICache.entry(f))")
        } } } } }
        for d in ConversionDirection.allCases { for pairChanged in bools { for cached in bools { for neutral in [ICache.Neutral.none, .error, .snapshot] {
            let checkPair = d == .toAndroid
            if !checkPair && pairChanged { continue }
            let f = ICache.ProjectionFacts(direction: d, checkPair: checkPair, pairChanged: pairChanged, cached: cached, neutral: neutral)
            cases += 1; digest.add("P|\(f)|\(ICache.projection(f).map { "\($0)" } ?? "unreachable")")
        } } } }
        for time in bools { for honor in bools { for hdr in bools {
            let f = ICache.FinishFacts(timeChecked: time, honorPrivateHDR: honor, hdrChecked: hdr)
            cases += 1; digest.add("F|\(f)|\(ICache.finish(f))")
        } } }
        for cancelled in bools {
            cases += 1; digest.add("V|\(cancelled)|\(ICache.evictsUnselected(cancelled: cancelled))")
        }
        let names = ["a.jpg", "a.JPG", "a.jpeg", "a.Heic", "a.heif", "a.mov", "a.MP4", "a.png", "a", "a.jpg.mov", ".jpg", "a.mp4v", "a.hei", "a.HEIF", "a.Mov", "a.tif"]
        for name in names {
            let url = URL(fileURLWithPath: "/p/" + name)
            for kind in [ICache.Extensions.inventory, .movieSource, .pairSiblings, .selectionSiblings] {
                cases += 1; digest.add("X|\(kind.rawValue)|\(name)|\(ICache.matches(kind, url))")
            }
        }
        cases += 1; digest.add("M|\(ICache.tables.maxImage)")
        return cases
    }

    static func inspectionStamps(_ digest: Digest) -> Int {
        var rng = Rng(state: 0x1d5c_ac4e_0001), cases = 0
        func stamps(_ n: Int) -> [Int?] { (0..<n).map { _ in rng.int(6) == 0 ? nil : rng.int(4) } }
        for _ in 0..<60_000 {
            let n = rng.int(5)
            let recorded: [Int?]? = rng.int(10) == 0 ? nil : stamps(n)
            var current = recorded ?? stamps(n)
            switch rng.int(5) {
            case 0: current = stamps(rng.int(5))
            case 1: if !current.isEmpty { current[rng.int(current.count)] = rng.int(3) == 0 ? nil : rng.int(4) }
            case 2: if rng.int(2) == 0 { current.append(rng.int(4)) } else if !current.isEmpty { current.removeLast() }
            default: break
            }
            for kind in [ICache.Stamps.inventory, .listing, .siblings] {
                // Listings and inventories compare re-read stamps one for one; selections and pairs compare whole lists.
                if kind != .siblings, recorded == nil || current.count != recorded!.count { continue }
                let core = ICache.stampsValid(kind, recorded: recorded, count: current.count, present: { $0 != nil }, current: { current[$0] })
                let label = "\(kind.rawValue)|\(recorded.map { "\($0)" } ?? "nil")|\(current)"
                cases += 1; digest.add("S|" + label + "|\(core)")
            }
        }
        return cases
    }

    static func inspectionScans(_ digest: Digest) -> Int {
        var rng = Rng(state: 0x1d5c_ac4e_0002), cases = 0
        for world in 0..<1_500 {
            let count = 1 + rng.int(10)
            var files: [InspectionModel.File] = (0..<count).map { _ in
                InspectionModel.File(version: rng.int(12) == 0 ? nil : rng.int(3), big: rng.int(8) == 0, burstName: rng.int(2) == 0,
                                     honor: rng.int(6) == 0, parses: rng.int(5) != 0, siblings: (0..<rng.int(3)).map { _ in rng.int(5) == 0 ? nil : rng.int(3) })
            }
            let core = InspectionModel(rules: .core, files: files)
            for step in 0..<24 {
                // Change the world between scans.
                for _ in 0..<rng.int(3) {
                    let i = rng.int(count)
                    switch rng.int(7) {
                    case 0: files[i].version = rng.int(8) == 0 ? nil : (files[i].version ?? 0) + 1 + rng.int(2)
                    case 1: files[i].siblings = (0..<rng.int(3)).map { _ in rng.int(5) == 0 ? nil : rng.int(3) }
                    case 2: if let e = core.entries[i] { e.snapshotReadable = false }
                    case 3: files[i].big.toggle()
                    case 4: files[i].honor.toggle()
                    case 5: files[i].parses.toggle()
                    default: break
                    }
                }
                core.files = files
                var selection = Array(0..<count).filter { _ in rng.int(4) != 0 }
                if rng.int(3) == 0 { selection = rng.shuffled(selection) }
                let direction = rng.pick(ConversionDirection.allCases)
                let cancelled = rng.int(20) == 0
                let changing: Int? = rng.int(15) == 0 ? rng.pick(Array(0..<count)) : nil
                let stopAfter: Int? = rng.int(15) == 0 ? rng.int(count + 1) : nil
                let b = core.scan(selection, direction: direction, cancelled: cancelled, changing: changing, stopAfter: stopAfter)
                let label = "w\(world) s\(step) \(direction.rawValue) sel \(selection) c\(cancelled) ch\(changing.map(String.init) ?? "-") st\(stopAfter.map(String.init) ?? "-")"
                let right = b.joined(separator: " | ") + " || " + core.counters + " || " + core.state
                cases += 1; digest.add("W|" + label + "|" + right)
                if b.contains(where: { $0.hasSuffix("unreachable") || $0.hasSuffix("trap") }) { mismatch("inspection-cache", "scan \(label) reached an impossible state: \(right)") }
            }
        }
        return cases
    }

    static func inspectionCache() -> String {
        let digest = Digest()
        let a = inspectionTables(digest)
        let b = inspectionStamps(digest)
        let c = inspectionScans(digest)
        print("inspection-cache: \(a + b + c) cases (facts \(a), stamps \(b), scans \(c)), digest \(digest.value), mismatches \(mismatches["inspection-cache", default: 0])")
        golden("inspection-cache", digest.value)
        return digest.value
    }

    // MARK: batch-scheduling

    static let gib: UInt64 = 1 << 30
    static let thermalStates: [ProcessInfo.ThermalState] = [.nominal, .fair, .serious, .critical]
    static func memories() -> [UInt64] {
        var m: Set<UInt64> = [0, 1, 255 << 20, 256 << 20, 1 << 31, 3 << 30, 6 << 30, 12 << 30, 18 << 30, 24 << 30, 36 << 30,
                              48 << 30, 96 << 30, 128 << 30, 192 << 30, 1 << 40, 1 << 50, 1 << 56, UInt64.max, UInt64.max - 1]
        for k in UInt64(0)...40 { for d: Int64 in [-1, 0, 1] { let v = Int64(k * 2 * gib) + d; if v >= 0 { m.insert(UInt64(v)) } } }
        for k in UInt64(0)...24 { for d: Int64 in [-8, 8] { let v = Int64(k << 31) + d; if v >= 0 { m.insert(UInt64(v)) } } }
        return m.sorted()
    }
    /// One `batch-scheduling` call answering the list `key`.
    static func coreScheduling(_ key: String, _ items: [[String: Any]]) throws -> [Any] {
        let answers = try RustCore.engine(["mode": "batch-scheduling", key: items])[key] as? [Any] ?? []
        if answers.count != items.count { mismatch("batch-scheduling", "\(key): \(answers.count) answers for \(items.count) cases") }
        return answers
    }
    static func answer(_ answers: [Any], _ i: Int) -> String {
        guard i < answers.count else { return "missing" }
        if let b = answers[i] as? Bool, CFGetTypeID(answers[i] as CFTypeRef) == CFBooleanGetTypeID() { return "\(b)" }
        return (answers[i] as? NSNumber).map { "\($0.int64Value)" } ?? "invalid"
    }
    static func costRequest(_ size: Int64?, _ budget: Int64, _ heavy: Bool) -> [String: Any] {
        var r: [String: Any] = ["budget": budget, "heavy": heavy]
        if let size { r["size"] = size }
        return r
    }

    static func expectedSchedulingLimit(scanning: Bool, heavy: Bool, thermal: ProcessInfo.ThermalState, cpus: Int, memory: UInt64) -> Int64 {
        if thermal == .serious || thermal == .critical { return 1 }
        let cap: Int = scanning ? 4 : (heavy ? 2 : 4)
        let byCpu = min(cap, cpus / 2)
        let byMem = memory / (2 << 30)
        return Int64(max(1, min(UInt64(max(0, byCpu)), byMem)))
    }

    static func expectedSchedulingCost(_ size: Int64?, _ budget: Int64, _ heavy: Bool) -> Int64 {
        let factor: UInt64 = heavy ? 24 : 4
        let b = UInt64(budget)
        let s = min(size.map { UInt64($0) } ?? b, b)
        let (prod, overflow) = s.multipliedReportingOverflow(by: factor)
        let scaled = overflow ? UInt64.max : prod
        return Int64(min(max(scaled, 64 << 20), b))
    }

    static func schedulingLimits(_ digest: Digest) throws -> Int {
        var cpus = Array(0...130) + [255, 256, 1023, 1024, Int(Int32.max)]
        cpus.sort()
        var labels: [String] = [], requests: [[String: Any]] = [], expected: [Int64] = []
        let modes: [(scanning: Bool, heavy: Bool?)] = [(false, nil), (false, true), (true, nil)]
        for mode in modes { for thermal in thermalStates { for c in cpus { for m in memories() {
            let h = mode.heavy ?? false
            labels.append("L|\(mode.scanning)|\(h)|\(CoreScheduling.thermal(thermal))|\(c)|\(m)")
            var r: [String: Any] = ["scanning": mode.scanning, "host": ["cpus": c, "physical_memory": m, "thermal": CoreScheduling.thermal(thermal)]]
            if let heavy = mode.heavy { r["heavy"] = heavy }
            requests.append(r)
            expected.append(expectedSchedulingLimit(scanning: mode.scanning, heavy: h, thermal: thermal, cpus: c, memory: m))
        } } } }
        let core = try coreScheduling("limits", requests)
        for (i, label) in labels.enumerated() {
            let got = answer(core, i)
            if got != "\(expected[i])" { mismatch("batch-scheduling", "\(label): got \(got), expected \(expected[i])") }
            digest.add(label + "|" + got)
        }
        return labels.count
    }

    static func schedulingBudgets(_ digest: Digest) throws -> Int {
        let ms = memories()
        let core = try coreScheduling("budgets", ms.map { ["physical_memory": $0] })
        for (i, m) in ms.enumerated() { digest.add("B|\(m)|" + answer(core, i)) }
        return ms.count
    }

    /// Budgets of hosts with up to 2^56 bytes of memory (the removed Swift arithmetic
    /// trapped on larger ones).
    static func schedulingBudgetsInRange() throws -> [Int64] {
        let core = try coreScheduling("budgets", memories().filter { $0 <= 1 << 56 }.map { ["physical_memory": $0] })
        return Array(Set(core.map { ($0 as? NSNumber)?.int64Value ?? 0 })).sorted()
    }

    static func randomSize(_ rng: inout Rng, budget: Int64) -> Int64? {
        switch rng.int(8) {
        case 0: return nil
        case 1: return Int64(rng.int(8 << 20))
        case 2: return Int64(rng.int(64 << 20))
        case 3: return Int64(rng.next() % UInt64(max(1, budget / 6)))
        case 4: return budget / Int64(rng.pick([4, 24])) + Int64(rng.int(3)) - 1
        case 5: return budget + Int64(rng.int(1 << 20))
        case 6: return Int64(rng.next() % UInt64(1 << 40))
        default: return Int64(rng.int(400 << 20))
        }
    }

    static func schedulingCosts(_ digest: Digest) throws -> Int {
        var rng = Rng(state: 0xba7c_5c4e_0001)
        var labels: [String] = [], requests: [[String: Any]] = [], expected: [Int64] = []
        func add(_ size: Int64?, _ budget: Int64, _ heavy: Bool) {
            labels.append("C|\(size.map(String.init) ?? "nil")|\(budget)|\(heavy)")
            requests.append(costRequest(size, budget, heavy))
            expected.append(expectedSchedulingCost(size, budget, heavy))
        }
        let budgets = try schedulingBudgetsInRange()
        for budget in budgets { for heavy in [false, true] {
            let minimum: Int64 = 64 << 20, big: Int64 = 1 << 40
            var edges: [Int64?] = [nil, 0, 1, big]
            for base in [minimum / 24, minimum / 4, budget / 24, budget / 4, budget] { for d: Int64 in [-1, 0, 1] { edges.append(base + d) } }
            for size in edges { add(size.map { max(0, $0) }, budget, heavy) }
        } }
        for _ in 0..<60_000 {
            let budget = rng.pick(budgets)
            add(randomSize(&rng, budget: budget), budget, rng.int(2) == 0)
        }
        let core = try coreScheduling("costs", requests)
        for (i, label) in labels.enumerated() {
            let got = answer(core, i)
            if got != "\(expected[i])" { mismatch("batch-scheduling", "\(label): got \(got), expected \(expected[i])") }
            digest.add(label + "|" + got)
        }
        return labels.count
    }

    static func schedulingAdmission(_ digest: Digest) throws -> Int {
        var rng = Rng(state: 0xba7c_5c4e_0002)
        let budgets = try schedulingBudgetsInRange()
        // Reservations are always costs the scheduler decided, so never above the budget.
        var draws: [(budget: Int64, kind: Int, raw: UInt64)] = [], costRequests: [[String: Any]] = []
        for _ in 0..<80_000 {
            let budget = rng.pick(budgets)
            costRequests.append(costRequest(randomSize(&rng, budget: budget), budget, rng.int(2) == 0))
            let kind = rng.int(5)
            draws.append((budget, kind, kind == 1 ? UInt64(rng.int(3)) : kind >= 3 ? rng.next() : 0))
        }
        let costs = try coreScheduling("costs", costRequests).map { ($0 as? NSNumber)?.int64Value ?? 0 }
        var labels: [String] = [], admits: [[String: Any]] = []
        for (i, d) in draws.enumerated() {
            let cost = i < costs.count ? costs[i] : 0
            let used: Int64
            switch d.kind {
            case 0: used = 0
            case 1: used = d.budget - cost + Int64(d.raw) - 1
            case 2: used = d.budget
            default: used = Int64(d.raw % UInt64(d.budget + 1))
            }
            let u = max(0, min(d.budget, used))
            labels.append("A|\(u)|\(cost)|\(d.budget)")
            admits.append(["used": u, "cost": cost, "budget": d.budget])
        }
        let core = try coreScheduling("admits", admits)
        for (i, label) in labels.enumerated() { digest.add(label + "|" + answer(core, i)) }
        let pairs = (0...20).flatMap { l in (0...40).map { (l, $0) } }
        let workers = try coreScheduling("workers", pairs.map { ["limit": $0.0, "items": $0.1] })
        for (i, p) in pairs.enumerated() { digest.add("W|\(p.0)|\(p.1)|" + answer(workers, i)) }
        return labels.count + pairs.count
    }

    static func schedulingSimulations(_ digest: Digest) throws -> Int {
        var rng = Rng(state: 0xba7c_5c4e_0003)
        let budgets = try schedulingBudgetsInRange().filter { $0 <= 64 << 30 }
        var worlds: [(n: Int, budget: Int64, durations: [Int64], limit: Int, cancelAfter: Int?)] = [], costRequests: [[String: Any]] = []
        for _ in 0..<30_000 {
            let n = 1 + rng.int(rng.int(4) == 0 ? 60 : 12)
            let budget = rng.pick(budgets), heavy = rng.int(3) == 0
            for _ in 0..<n { costRequests.append(costRequest(randomSize(&rng, budget: budget), budget, heavy)) }
            let durations = (0..<n).map { _ in Int64(1 + rng.int(rng.int(2) == 0 ? 3 : 20)) }
            let limit = 1 + rng.int(6)
            let cancelAfter: Int? = rng.int(5) == 0 ? rng.int(n + 1) : nil
            worlds.append((n, budget, durations, limit, cancelAfter))
        }
        let allCosts = try coreScheduling("costs", costRequests).map { ($0 as? NSNumber)?.int64Value ?? 0 }
        var offset = 0, labels: [String] = [], requests: [[String: Any]] = []
        for (w, world) in worlds.enumerated() {
            let costs = Array(allCosts[min(offset, allCosts.count)..<min(offset + world.n, allCosts.count)]); offset += world.n
            labels.append("S|w\(w)|\(costs)|\(world.durations)|\(world.budget)|\(world.limit)|\(world.cancelAfter.map(String.init) ?? "nil")")
            var r: [String: Any] = ["costs": costs, "durations": world.durations, "budget": world.budget, "limit": world.limit]
            if let k = world.cancelAfter { r["cancel_after"] = k }
            requests.append(r)
        }
        let core = try coreScheduling("simulations", requests)
        for (i, label) in labels.enumerated() {
            guard i < core.count, let s = core[i] as? [String: Any] else { digest.add(label + "|missing"); continue }
            let starts = (s["starts"] as? [Any] ?? []).map { ($0 as? NSNumber).map { "\($0.int64Value)" } ?? "-" }.joined(separator: ",")
            digest.add(label + "|\(starts)|\((s["peak"] as? NSNumber)?.intValue ?? -1)|\((s["peak_bytes"] as? NSNumber)?.int64Value ?? -1)")
        }
        return worlds.count
    }

    static func batchScheduling() throws -> String {
        let digest = Digest()
        let a = try schedulingLimits(digest)
        let b = try schedulingBudgets(digest)
        let c = try schedulingCosts(digest)
        let d = try schedulingAdmission(digest)
        let e = try schedulingSimulations(digest)
        print("batch-scheduling: \(a + b + c + d + e) cases (worker limits \(a), budgets \(b), costs \(c), admission+workers \(d), simulated batches \(e)), digest \(digest.value), mismatches \(mismatches["batch-scheduling", default: 0])")
        if digest.value != batchSchedulingDigest {
            mismatch("batch-scheduling", "digest \(digest.value) differs from the pinned \(batchSchedulingDigest)")
        }
        return digest.value
    }


    // MARK: batch-outcome

    /// One batch outcome as the app shows it: counts, per-row category / source / output /
    /// detail, summary, status, and the result files and candidate pairs delivery uses.
    struct OutcomeView {
        var counts: [String: Int]
        var rows: [String]
        var summary: String
        var status: String
        var files: [String]
    }
    static func outcomeLine(_ i: Int, _ v: OutcomeView) -> String {
        "O|\(i)|counts=\(json(v.counts))|rows=\(v.rows.joined(separator: ";"))|summary=\(v.summary)|status=\(v.status)|files=\(v.files.joined(separator: ";"))"
    }
    static let outcomeSources = ["/in/a.jpg", "/in/IMG 1.HEIC", "/in/sub/a.b.jpeg", "/in/中文 照片.heic", "/in/📷.JPG", "/in/x.y.z.heif", "/in/DSC_0001.jpg"]
    static let outcomeRoles = ["original", "original_video", "candidate_0", "candidate_1", "candidate_10", "candidate_video_1", "candidate_video_10",
                               "candidate_video_0", "candidate_", "candidate_-1", "candidate_+2", "candidate_video_+2", "candidate_x", "candidate_-0",
                               "candidate_99999999999999999999", "still", "video", "auxiliary", "legacy_still", "candidate_01", "candidate_video_01", "static"]
    static func randomRow(_ rng: inout Rng) -> Any {
        if rng.int(60) == 0 { return rng.pick([3, "row", NSNull(), [1]] as [Any]) }
        var row: [String: Any] = [:]
        func maybe(_ key: String, _ values: [Any?]) { if let v = rng.pick(values) { row[key] = v } }
        maybe("status", ["converted", "converted", "resumed", "copied", "skipped", "skipped", "failed", "cancelled", "static", "ready", "", "Converted", 3, NSNull(), nil])
        maybe("classification", [nil, nil, "static", "motion", "static-hdr", "time-repair", "Static", NSNull(), 1])
        maybe("processing_kind", [nil, nil, nil, "original-copy", "conversion", "burst-marker-conversion", "future-kind", NSNull(), 2])
        maybe("burst", [nil, nil, nil, [String: Any](), ["independent": true], ["independent": false], ["independent": "true"],
                        ["uuid": NSNull(), "members": [[String: Any]()]] as [String: Any], ["uuid": "U", "members": [[String: Any]()]] as [String: Any], ["members": [Any]()],
                        ["members": [[String: Any](), [String: Any]()]], ["independent": NSNull(), "members": "x"] as [String: Any], ["independent": false, "members": [1]] as [String: Any],
                        "burst", NSNull()] as [Any?])
        maybe("detail", [nil, "转换完成", "", "静态照片，已跳过", 3, NSNull()])
        maybe("error", [nil, nil, "失败原因", 4])
        maybe("source", ([nil, "", 5] as [Any?]) + outcomeSources.map { $0 as Any? } + outcomeSources.map { $0 as Any? })
        maybe("output", [nil, "/out/a.livephoto", NSNull(), 7])
        switch rng.int(8) {
        case 0: row["output_files"] = ["still": "a.jpg", "video": "a.mov"]
        case 1, 2:
            var names: [String: Any] = [:]
            for role in outcomeRoles where rng.int(3) == 0 { names[role] = role + ".x" }
            if rng.int(10) == 0 { names[rng.pick(outcomeRoles)] = 3 }
            row["output_files"] = names
        case 3: row["output_files"] = rng.pick(["x", NSNull(), ["still": 3], [String: Any]()] as [Any])
        default: break
        }
        return row
    }
    static func randomOutcome(_ rng: inout Rng) -> (outcome: BatchOutcome, mode: String, covers: Set<String>) {
        var files: Any
        switch rng.int(40) {
        case 0: files = rng.pick(["files", NSNull(), 3] as [Any])
        default: files = (0..<rng.int(13)).map { _ in randomRow(&rng) }
        }
        var counts: [String: Int] = [:]
        for key in ["converted", "copied", "resumed", "skipped", "failed", "cancelled"] where rng.int(3) != 0 {
            counts[key] = rng.int(6) == 0 ? rng.int(1_000_000) : rng.int(6)
        }
        var data: [String: Any] = ["files": files]
        if rng.int(50) == 0 { data = [:] }
        let mode = rng.pick(["livephoto", "livephoto+auxiliary", "auxiliary-only", "livephoto+candidates"])
        let covers = Set(outcomeSources.filter { _ in rng.int(4) == 0 })
        return (BatchOutcome(counts: counts, report: nil, reportData: parsed(data) as! [String: Any], cancelled: rng.int(5) == 0), mode, covers)
    }
    static func coreOutcomeView(_ outcome: BatchOutcome, mode: String, covers: Set<String>) -> OutcomeView {
        let report = ConversionReport(outcome)
        let rows = report.entries.map { "\($0.state.rawValue)|\($0.source)|\($0.output ?? "nil")|\($0.detail)" }
        let entries = outcome.reportData["files"] as? [[String: Any]] ?? []
        let sources = entries.compactMap { $0["source"] as? String }.filter { covers.contains($0) }
        let items = CoreBatchOutcome.reply(outcome, outputMode: mode, coverSources: sources)["items"] as? [[String: Any]] ?? []
        var files: [String] = []
        for (index, entry) in entries.enumerated() {
            guard let source = entry["source"] as? String, outcomeSources.contains(source), index < items.count else { continue }
            let names = items[index]["files"] as? [String: String] ?? [:]
            let pairs = (items[index]["candidates"] as? [[String: Any]] ?? []).map { "\($0["role"] as? String ?? "?")>\($0["photo"] as? String ?? "?")+\($0["video"] as? String ?? "nil")" }
            files.append("\(index):\(json(names)):\(pairs.joined(separator: ","))")
        }
        if items.count != entries.count { files.append("count \(items.count) != \(entries.count)") }
        return OutcomeView(counts: report.counts, rows: rows, summary: report.summary, status: report.status, files: files)
    }
    static func jobLine(_ s: ConversionSettings) -> String {
        "export=\(s.exportMode.rawValue)|track=\(s.track.rawValue)|time=\(s.missingTime.rawValue)|covers=\(s.coverSelections.map { json($0) } ?? "nil")|manual=\(s.manualCovers.map { $0.keys.sorted().joined(separator: ",") } ?? "nil")"
    }
    static func batchOutcome() throws -> String {
        let area = "batch-outcome", digest = Digest()
        var rng = Rng(state: 0xb0_7c0e_0009), outcomes = 0, jobs = 0
        for i in 0..<40_000 {
            let (outcome, mode, covers) = randomOutcome(&rng)
            let core = coreOutcomeView(outcome, mode: mode, covers: covers)
            digest.add(outcomeLine(i, core)); outcomes += 1
        }
        // Job settings: every list of up to four targets over the eight fact combinations,
        // against base settings that differ in each overridden field.
        let facts = (0..<8).map { (motion: $0 & 1 != 0, burst: $0 & 2 != 0, manualMidpoint: $0 & 4 != 0) }
        var bases: [ConversionSettings] = []
        for mode in ExportMode.allCases { for track in VideoTrack.allCases { for time in MissingTimePolicy.allCases {
            var s = ConversionSettings(); s.exportMode = mode; s.track = track; s.missingTime = time
            if bases.count % 2 == 0 { s.coverSelections = ["/in/a.jpg": 2] }
            if bases.count % 3 == 0 { s.manualCovers = ["/in/a.jpg": ManualCoverChoice(source_sha256: "h", source_version: "v", track_index: 0, frame_index: 1)] }
            bases.append(s)
        } } }
        var lists: [[Int]] = [[]]
        var frontier: [[Int]] = [[]]
        for _ in 0..<4 { frontier = frontier.flatMap { l in (0..<8).map { l + [$0] } }; lists += frontier }
        for (i, list) in lists.enumerated() {
            let base = bases[i % bases.count]
            let targets = list.map { facts[$0] }
            let core = try CoreBatchOutcome.jobSettings(base, targets: targets)
            digest.add("J|\(list)|\(jobLine(base))|\(jobLine(core))"); jobs += 1
        }
        print("\(area): \(outcomes + jobs) cases (outcomes \(outcomes), job settings \(jobs)), digest \(digest.value), mismatches \(mismatches[area, default: 0])")
        golden(area, digest.value)
        return digest.value
    }

    // MARK: core-messages

    /// The texts the core returns (zh-Hans) against their message codes rendered by the
    /// Swift catalog (CoreMessages, generated from core/messages/catalog.json): the core's
    /// catalog and the Swift table agree entry by entry, the String Catalog
    /// (CoreMessages.xcstrings) holds the same pairs, every corpus text renders back to
    /// exactly the text the core wrote (UTF-8 bytes), and real engine replies carry codes
    /// that RustCore registers and removes.
    static func coreMessages(repository: URL, root: URL) throws -> String {
        let area = "core-messages", digest = Digest()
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
            digest.add("C|" + code + "|" + en + "|" + zh)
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
        // 2. The corpus: every entry with generated parameters, nested templates and joined chains.
        for seed in [1, 2, 3, 4] {
            let corpus = try RustCore.engine(["mode": "messages-corpus", "per_entry": 100, "chains": 25_000, "seed": seed])["cases"] as? [[String: Any]] ?? []
            for c in corpus {
                cases += 1
                guard let text = c["text"] as? String, let message = c["message"] as? [String: Any] else { mismatch(area, "bad case"); continue }
                let zh = CoreText.render(message, chinese: true)
                if zh.map({ !same($0, text) }) ?? true { mismatch(area, "\(json(message)): \(zh ?? "nil") != \(text)") }
                if CoreText.render(message, chinese: false) == nil { mismatch(area, "no English for \(json(message))") }
                digest.add("T|" + json(message) + "|" + (zh ?? "nil"))
            }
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
        print("\(area): \(cases) cases (catalog \(entries.count) + String Catalog \(strings.count), real replies \(real)), digest \(digest.value), mismatches \(mismatches[area, default: 0])")
        golden(area, digest.value)
        return digest.value
    }

    // MARK: delivery-key

    static func deliveryKey() throws -> String {
        let area = "delivery-key"
        let directions = ["to-apple", "to-android", "android-to-android", "honor-to-google"]
        let options: [[String:Any]] = [
            ["legacy_hdr":"auto","missing_time":"keep","export_data_files":true,"cover_candidate_index":2],
            ["direction":"to-android","android":["vendor":"google","container":"heic","hdr":true,"image_quality":90] as [String:Any],"time_domain":"local"],
            ["output_mode":"livephoto+candidates","manual_cover":["index":3,"timestamp_us":1500000,"time_source":"manual"] as [String:Any],"exif_file_times":true],
        ]
        let origins: [[String:Any]?] = [nil, ["asset_id":"A1B2C3/L0/001","version":"v1","edited":true], ["asset_id":"X","version":"2","edited":false]]
        var items: [[String:Any]] = []
        for direction in directions { for option in options { for (j, origin) in origins.enumerated() {
            var item: [String:Any] = ["direction":direction,"options":option]
            if let origin { item["origin"] = origin } else { item["source_sha256"] = sha(Data("\(direction)|\(j)".utf8)) }
            items.append(item)
        } } }
        guard let keys = try RustCore.engine(["mode":"delivery-keys","items":items])["keys"] as? [String], keys.count == items.count else {
            mismatch(area, "delivery-keys reply invalid"); return ""
        }
        let digest = Digest()
        for (i, key) in keys.enumerated() { digest.add("\(i)|\(key)") }
        // Within a direction every item differs; across directions only the revision is part of the
        // key (as before), so to-android / android-to-android / honor-to-google items with equal
        // options and origin share one.
        let perDirection = keys.count / directions.count
        for d in directions.indices where Set(keys[(d * perDirection)..<((d + 1) * perDirection)]).count != perDirection {
            mismatch(area, "distinct items of \(directions[d]) share a key")
        }
        if digest.value != deliveryKeyDigest { mismatch(area, "digest \(digest.value) differs from the canonical \(deliveryKeyDigest)") }
        print("\(area): \(keys.count) items in one call, digest \(digest.value)")
        return digest.value
    }

    // MARK: main

    static func main() {
        setvbuf(stdout, nil, _IOLBF, 0)  // each section's line reaches the CI log as it finishes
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
            digests["file-export"] = try fileExport()
            digests["inspection-cache"] = inspectionCache()
            digests["batch-scheduling"] = try batchScheduling()
            digests["delivery-key"] = try deliveryKey()
            digests["batch-outcome"] = try batchOutcome()
            digests["core-messages"] = try coreMessages(repository: repository, root: root)
            let tracks = try trackParity(root: root, repository: repository)
            for line in examples { print("MISMATCH " + line) }
            let data = try JSONSerialization.data(withJSONObject: ["digests": digests, "mismatches": mismatches,
                "track_info": ["tracks": tracks.cases, "identical": tracks.equal]], options: [.sortedKeys])
            print("SUMMARY " + String(decoding: data, as: UTF8.self))
            let failed = mismatches.filter { $0.value > 0 }
            if !failed.isEmpty { fputs("FAIL: core decision parity mismatches \(failed)\n", stderr); exit(1) }
            print("PASS core decision parity (filename-time, action-blocking-reason, live-selection, input-selection, queue-state, conversion-settings, photo-time, file-export, inspection-cache, batch-scheduling, delivery-key, batch-outcome, core-messages)")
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
